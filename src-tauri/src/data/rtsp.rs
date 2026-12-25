//! 网络流信号源：用 ffmpeg-next 拉流、解码并转成 RGB24，直接输出到采集管线。
//! 支持 RTSP(S)、RTMP 全家与 HTTP(S)（涵盖 HLS 与 HTTP-FLV）；RTSP 可选 TCP/UDP/UDP 组播传输。
//! 解码优先尝试硬件解码（cuvid → qsv → amf），候选打不开或运行出错都自动回退软件解码。
//!
//! 与本机设备源的区别：解码发生在读取线程里，worker 拿到的是已经就绪的 RGB24，
//! 因此 `run_worker` 的预览、监听、录制三条下游路径不需要区分信号源。

use super::camera_types::{RtspTransport, mask_credentials};
use super::frame::{RgbFrame, SourceFrame};
use crossbeam_channel::{Sender, bounded};
use ffmpeg::software::scaling::{context::Context as ScalingContext, flag::Flags as ScalingFlags};
use ffmpeg::{Dictionary, Error, codec, format, frame, media};
use ffmpeg_next as ffmpeg;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 首帧超时：连不上、没有视频轨或解不出画面，都要在这段时间内反馈给打开调用。
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(15);
/// 断线重连的初始退避与上限。
const RECONNECT_DELAY: Duration = Duration::from_secs(1);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(8);
/// 网络选项：给 socket 读写设上限，避免设备掉线后 `av_read_frame` 永久阻塞。
/// rtsp 用 `timeout`，rtmp/http 用 `rw_timeout`。
const READ_TIMEOUT_US: &str = "5000000";
const MAX_DELAY_US: &str = "500000";
const BUFFER_SIZE: &str = "1048576";
/// 退避等待时的检查粒度，保证关闭能在 100ms 内响应。
const SLEEP_SLICE: Duration = Duration::from_millis(100);

struct StreamInfo {
    width: u32,
    height: u32,
}

/// 网络协议族：决定 avformat 选项集与界面标签，HTTP 覆盖 HLS 与 HTTP-FLV。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StreamProtocol {
    Rtsp,
    Rtmp,
    Http,
}

impl StreamProtocol {
    fn of(url: &str) -> Self {
        let Some(end) = url.find("://") else {
            return Self::Http;
        };
        match url[..end].to_ascii_lowercase().as_str() {
            "rtsp" | "rtsps" => Self::Rtsp,
            "http" | "https" => Self::Http,
            _ => Self::Rtmp,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Rtsp => "RTSP",
            Self::Rtmp => "RTMP",
            Self::Http => "HTTP",
        }
    }
}

/// rtsps 是 TLS over TCP，没有 UDP 形态；前端之外的调用方也可能传错，这里统一兜底。
fn effective_transport(url: &str, transport: RtspTransport) -> RtspTransport {
    if url.to_ascii_lowercase().starts_with("rtsps://") {
        RtspTransport::Tcp
    } else {
        transport
    }
}

/// 按协议生成 avformat 输入选项；返回 Vec 便于单测，调用方灌入 Dictionary。
/// 只放各协议真实存在的选项：不认识的选项可能直接导致 avformat_open_input 失败。
fn input_options(url: &str, transport: RtspTransport) -> Vec<(&'static str, String)> {
    match StreamProtocol::of(url) {
        StreamProtocol::Rtsp => {
            let transport = effective_transport(url, transport);
            let mut options = vec![
                ("rtsp_transport", transport.as_ffmpeg_value().to_string()),
                ("timeout", READ_TIMEOUT_US.to_string()),
                ("max_delay", MAX_DELAY_US.to_string()),
                ("buffer_size", BUFFER_SIZE.to_string()),
                ("reorder_queue_size", "0".to_string()),
            ];
            // prefer_tcp 只有 TCP 传输下才有意义，UDP/组播下不起作用且容易误导。
            if transport == RtspTransport::Tcp {
                options.push(("rtsp_flags", "prefer_tcp".to_string()));
            }
            options
        }
        // rtmp 族：rw_timeout 防止对端掉线后 av_read_frame 永久阻塞。
        StreamProtocol::Rtmp => vec![("rw_timeout", READ_TIMEOUT_US.to_string())],
        // http(s)：HLS 分段下载与 HTTP-FLV 长连接都允许断流重连。
        StreamProtocol::Http => vec![
            ("rw_timeout", READ_TIMEOUT_US.to_string()),
            ("reconnect", "1".to_string()),
            ("reconnect_streamed", "1".to_string()),
            ("reconnect_delay_max", "5".to_string()),
        ],
    }
}

/// 一条已建立并出流的网络流会话。读取线程常驻，断线自动重连，`shutdown` 立即退出。
pub struct RtspSession {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    width: u32,
    height: u32,
    label: String,
}

impl RtspSession {
    /// 打开网络流并阻塞到首帧解出，返回真实分辨率。
    pub fn open(
        url: &str,
        transport: RtspTransport,
        frame_tx: Sender<SourceFrame>,
        dropped: Arc<AtomicU64>,
    ) -> Result<Self, String> {
        ffmpeg::init().map_err(|error| format!("初始化 FFmpeg 失败：{error}"))?;

        let url = url.trim().to_string();
        let stop = Arc::new(AtomicBool::new(false));
        let (info_tx, info_rx) = bounded(1);

        let reader_url = url.clone();
        let reader_stop = Arc::clone(&stop);
        let thread = thread::Builder::new()
            .name("rtsp-reader".into())
            .spawn(move || {
                reader_loop(
                    reader_url,
                    transport,
                    frame_tx,
                    dropped,
                    reader_stop,
                    info_tx,
                )
            })
            .map_err(|error| format!("启动网络流读取线程失败：{error}"))?;

        let info = match info_rx.recv_timeout(FIRST_FRAME_TIMEOUT) {
            Ok(Ok(info)) => info,
            Ok(Err(error)) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                return Err(error);
            }
            Err(_) => {
                stop.store(true, Ordering::Relaxed);
                let _ = thread.join();
                return Err(format!(
                    "网络流首帧超时：{} 秒内没有解出画面",
                    FIRST_FRAME_TIMEOUT.as_secs()
                ));
            }
        };

        Ok(Self {
            stop,
            thread: Some(thread),
            width: info.width,
            height: info.height,
            label: format!(
                "{} {}",
                StreamProtocol::of(&url).label(),
                mask_credentials(&url)
            ),
        })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    /// 置位中断标记并等待读取线程退出。`blocked` 的 `av_read_frame` 会被
    /// interrupt callback 立刻打断，正常在毫秒级返回。
    pub fn shutdown(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take()
            && thread.join().is_err()
        {
            tracing::warn!("网络流读取线程异常退出");
        }
    }
}

impl Drop for RtspSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 读取线程主体：连接 → 出流 → 中断后按退避重连。
#[allow(clippy::too_many_arguments)]
fn reader_loop(
    url: String,
    transport: RtspTransport,
    frame_tx: Sender<SourceFrame>,
    dropped: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    info_tx: Sender<Result<StreamInfo, String>>,
) {
    let mut pending_info = Some(info_tx);
    let mut delay = RECONNECT_DELAY;
    // 硬解偏好：候选全部打不开或运行出错就置否，本会话内不再尝试。
    let mut hw_allowed = true;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }

        match run_stream(
            &url,
            transport,
            &frame_tx,
            &dropped,
            &stop,
            &mut pending_info,
            &mut hw_allowed,
        ) {
            Ok(()) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                tracing::warn!("网络流结束，{delay:?} 后重连");
            }
            Err(message) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // 首帧之前的失败要立刻反馈给 open()，否则界面会一直等到超时。
                if let Some(tx) = pending_info.take() {
                    let _ = tx.send(Err(message.clone()));
                }
                tracing::warn!("网络流中断：{message}，{delay:?} 后重连");
            }
        }

        if !sleep_unless_stopped(delay, &stop) {
            return;
        }
        delay = (delay * 2).min(MAX_RECONNECT_DELAY);
    }
}

/// 各编码格式的硬解候选，按 NVIDIA → Intel → AMD 顺序探测。
fn hw_candidates(id: codec::Id) -> &'static [&'static str] {
    match id {
        codec::Id::H264 => &["h264_cuvid", "h264_qsv", "h264_amf"],
        codec::Id::HEVC => &["hevc_cuvid", "hevc_qsv", "hevc_amf"],
        codec::Id::MPEG2VIDEO => &["mpeg2_cuvid", "mpeg2_qsv"],
        codec::Id::MPEG4 => &["mpeg4_cuvid", "mpeg4_qsv"],
        codec::Id::MJPEG => &["mjpeg_cuvid", "mjpeg_qsv"],
        codec::Id::VP8 => &["vp8_cuvid", "vp8_qsv"],
        codec::Id::VP9 => &["vp9_cuvid", "vp9_qsv", "vp9_amf"],
        codec::Id::AV1 => &["av1_cuvid", "av1_qsv", "av1_amf"],
        _ => &[],
    }
}

struct StreamDecoder {
    video: codec::decoder::Video,
    /// `Some` 表示当前是硬解实例；运行出错时按名字记录并降级。
    hw_name: Option<&'static str>,
}

/// 打开解码器：先按顺序尝试硬解候选，全部失败回退软解。
/// 返回的布尔位为 true 表示硬解候选试过且全军覆没，本会话不必再试。
fn open_decoder(
    parameters: &codec::Parameters,
    hw_allowed: bool,
) -> Result<(StreamDecoder, bool), String> {
    let candidates = hw_candidates(
        codec::context::Context::from_parameters(parameters.clone())
            .map_err(|error| format!("创建解码上下文失败：{error}"))?
            .id(),
    );
    if hw_allowed && !candidates.is_empty() {
        for &name in candidates {
            match open_hw_decoder(parameters, name) {
                Ok(video) => {
                    tracing::info!("启用硬件解码：{name}");
                    return Ok((
                        StreamDecoder {
                            video,
                            hw_name: Some(name),
                        },
                        false,
                    ));
                }
                Err(error) => tracing::warn!("硬解 {name} 不可用：{error}"),
            }
        }
        tracing::info!("硬件解码候选全部不可用，回退软件解码");
        return Ok((open_sw_decoder(parameters)?, true));
    }
    Ok((open_sw_decoder(parameters)?, false))
}

fn open_sw_decoder(parameters: &codec::Parameters) -> Result<StreamDecoder, String> {
    let video = codec::context::Context::from_parameters(parameters.clone())
        .map_err(|error| format!("创建解码上下文失败：{error}"))?
        .decoder()
        .video()
        .map_err(|error| format!("打开视频解码器失败：{error}"))?;
    Ok(StreamDecoder {
        video,
        hw_name: None,
    })
}

fn open_hw_decoder(
    parameters: &codec::Parameters,
    name: &'static str,
) -> Result<codec::decoder::Video, String> {
    let hw_codec = codec::decoder::find_by_name(name).ok_or("当前 FFmpeg 构建未包含该解码器")?;
    codec::context::Context::from_parameters(parameters.clone())
        .map_err(|error| format!("创建解码上下文失败：{error}"))?
        .decoder()
        .open_as(hw_codec)
        .and_then(|opened| opened.video())
        .map_err(|error| format!("打开解码器失败：{error}"))
}

/// 硬解输出的帧驻留显存，`hw_frames_ctx` 非空即需要下载到系统内存。
fn is_hw_frame(frame: &frame::Video) -> bool {
    unsafe { !(*frame.as_ptr()).hw_frames_ctx.is_null() }
}

/// 单次连接的生命周期。返回 `Ok(())` 表示流正常结束，`Err` 表示需要重连。
#[allow(clippy::too_many_arguments)]
fn run_stream(
    url: &str,
    transport: RtspTransport,
    frame_tx: &Sender<SourceFrame>,
    dropped: &Arc<AtomicU64>,
    stop: &Arc<AtomicBool>,
    info_tx: &mut Option<Sender<Result<StreamInfo, String>>>,
    hw_allowed: &mut bool,
) -> Result<(), String> {
    let interrupt = Arc::clone(stop);
    let mut options = Dictionary::new();
    for (key, value) in input_options(url, transport) {
        options.set(key, &value);
    }

    let mut input = format::input_with_interrupt_and_dictionary(
        url,
        move || interrupt.load(Ordering::Relaxed),
        options,
    )
    .map_err(|error| format!("连接 {} 失败：{error}", mask_credentials(url)))?;

    let (video_index, parameters) = {
        let stream = input
            .streams()
            .best(media::Type::Video)
            .ok_or_else(|| "网络流里没有视频轨".to_string())?;
        (stream.index(), stream.parameters())
    };
    let (mut decoder, hw_broken) = open_decoder(&parameters, *hw_allowed)?;
    if hw_broken {
        *hw_allowed = false;
    }

    let mut decoded = frame::Video::empty();
    let mut rgb_frame = frame::Video::empty();
    let mut scaler: Option<ScalingContext> = None;
    let mut size = (0u32, 0u32);

    for (stream, packet) in input.packets() {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if stream.index() != video_index {
            continue;
        }
        if let Err(error) = decoder.video.send_packet(&packet) {
            // 硬解运行期失败：标记后走重连，下一条连接用软解。
            if let Some(name) = decoder.hw_name {
                tracing::warn!("硬解 {name} 运行失败，重连后改用软件解码");
                *hw_allowed = false;
            }
            return Err(format!("送入解码器失败：{error}"));
        }

        while decoder.video.receive_frame(&mut decoded).is_ok() {
            // 硬解帧驻留显存，先下载到系统内存再交给 swscale。
            let mut downloaded = frame::Video::empty();
            let frame_ref = if is_hw_frame(&decoded) {
                let rc = unsafe {
                    ffmpeg_sys_next::av_hwframe_transfer_data(
                        downloaded.as_mut_ptr(),
                        decoded.as_ptr(),
                        0,
                    )
                };
                if rc < 0 {
                    if let Some(name) = decoder.hw_name {
                        tracing::warn!("硬解 {name} 帧下载失败，重连后改用软件解码");
                        *hw_allowed = false;
                    }
                    return Err(format!("硬件帧下载失败：{}", Error::from(rc)));
                }
                &downloaded
            } else {
                &decoded
            };

            if scaler.is_none() {
                // yuv420p 要求偶数尺寸，奇数分辨率在这里裁掉 1 像素。
                size = (even(frame_ref.width()), even(frame_ref.height()));
                if size.0 == 0 || size.1 == 0 {
                    return Err(format!(
                        "视频轨尺寸无效：{}x{}",
                        frame_ref.width(),
                        frame_ref.height()
                    ));
                }
                scaler = Some(
                    ScalingContext::get(
                        frame_ref.format(),
                        frame_ref.width(),
                        frame_ref.height(),
                        format::Pixel::RGB24,
                        size.0,
                        size.1,
                        ScalingFlags::BILINEAR,
                    )
                    .map_err(|error| format!("创建 RGB24 缩放器失败：{error}"))?,
                );
                tracing::info!("网络流出流：{}x{}", size.0, size.1);
            }
            let Some(active_scaler) = scaler.as_mut() else {
                return Err("缩放器未初始化".into());
            };
            active_scaler
                .run(frame_ref, &mut rgb_frame)
                .map_err(|error| format!("转换为 RGB24 失败：{error}"))?;
            let Some(data) = pack_rgb(&rgb_frame, size.0, size.1) else {
                return Err("RGB24 帧数据长度异常".into());
            };

            if let Some(tx) = info_tx.take() {
                let _ = tx.send(Ok(StreamInfo {
                    width: size.0,
                    height: size.1,
                }));
            }

            if frame_tx
                .try_send(SourceFrame::Network(RgbFrame {
                    width: size.0,
                    height: size.1,
                    // Vec 零拷贝转为共享切片，与监听管线使用同一帧类型。
                    data: data.into(),
                }))
                .is_err()
            {
                dropped.fetch_add(1, Ordering::Relaxed);
            }
        }
    }

    Ok(())
}

/// 把 swscale 输出的 RGB24 帧按 stride 逐行压成紧凑 buffer。
fn pack_rgb(frame: &frame::Video, width: u32, height: u32) -> Option<Vec<u8>> {
    let row_bytes = width as usize * 3;
    let stride = frame.stride(0);
    let data = frame.data(0);
    if stride < row_bytes || data.len() < stride.saturating_mul(height as usize) {
        return None;
    }
    let mut packed = Vec::with_capacity(row_bytes * height as usize);
    for row in 0..height as usize {
        let start = row * stride;
        packed.extend_from_slice(&data[start..start + row_bytes]);
    }
    Some(packed)
}

const fn even(value: u32) -> u32 {
    value & !1
}

/// 等待指定时长，期间一旦收到停止信号立即返回 false。
fn sleep_unless_stopped(total: Duration, stop: &AtomicBool) -> bool {
    let deadline = Instant::now() + total;
    loop {
        if stop.load(Ordering::Relaxed) {
            return false;
        }
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return true;
        }
        thread::sleep(SLEEP_SLICE.min(remaining));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounds_down_to_even_dimensions() {
        assert_eq!(even(1280), 1280);
        assert_eq!(even(721), 720);
        assert_eq!(even(0), 0);
    }

    #[test]
    fn packs_rgb_rows_and_skips_stride_padding() {
        let (width, height) = (4u32, 2u32);
        let mut frame = frame::Video::new(format::Pixel::RGB24, width, height);
        let stride = frame.stride(0);
        assert!(stride >= width as usize * 3);
        {
            let data = frame.data_mut(0);
            for (row, byte) in data.iter_mut().enumerate() {
                *byte = (row % 251) as u8;
            }
        }
        let packed = pack_rgb(&frame, width, height).expect("packed frame");
        assert!(packed.len() == width as usize * 3 * height as usize);
        let data = frame.data(0);
        for row in 0..height as usize {
            let source = &data[row * stride..row * stride + width as usize * 3];
            let target = &packed[row * width as usize * 3..(row + 1) * width as usize * 3];
            assert_eq!(source, target);
        }
    }

    #[test]
    fn rejects_frame_smaller_than_requested_size() {
        let frame = frame::Video::new(format::Pixel::RGB24, 4, 2);
        assert!(pack_rgb(&frame, 64, 64).is_none());
    }

    #[test]
    fn masks_password_in_label() {
        assert_eq!(
            mask_credentials("rtsp://admin:secret@10.0.0.2:554/live"),
            "rtsp://admin:***@10.0.0.2:554/live"
        );
        assert_eq!(
            mask_credentials("rtsp://10.0.0.2:554/live"),
            "rtsp://10.0.0.2:554/live"
        );
    }

    #[test]
    fn masks_query_values_and_password_together() {
        assert_eq!(
            mask_credentials("https://host/live/index.m3u8?token=abc123&sign=deadbeef"),
            "https://host/live/index.m3u8?token=***&sign=***"
        );
        assert_eq!(
            mask_credentials("http://host/live.flv?token=abc123"),
            "http://host/live.flv?token=***"
        );
        // userinfo 密码与查询串取值同时遮蔽，路径与参数名保留。
        assert_eq!(
            mask_credentials("https://user:pass@host/live?token=abc123"),
            "https://user:***@host/live?token=***"
        );
        // 无取值的查询参数原样保留。
        assert_eq!(
            mask_credentials("https://host/live?preview"),
            "https://host/live?preview"
        );
    }

    #[test]
    fn detects_protocol_from_scheme_case_insensitively() {
        assert_eq!(StreamProtocol::of("rtsp://h/live"), StreamProtocol::Rtsp);
        assert_eq!(StreamProtocol::of("RTSPS://h/live"), StreamProtocol::Rtsp);
        assert_eq!(StreamProtocol::of("rtmp://h/app/s"), StreamProtocol::Rtmp);
        assert_eq!(StreamProtocol::of("rtmps://h/app/s"), StreamProtocol::Rtmp);
        assert_eq!(
            StreamProtocol::of("https://h/index.m3u8"),
            StreamProtocol::Http
        );
        assert_eq!(
            StreamProtocol::of("http://h/live.flv"),
            StreamProtocol::Http
        );
        assert_eq!(StreamProtocol::of("h/live"), StreamProtocol::Http);
    }

    #[test]
    fn rtsp_options_follow_transport_choice() {
        let tcp = input_options("rtsp://h/live", RtspTransport::Tcp);
        assert!(tcp.contains(&("rtsp_transport", "tcp".to_string())));
        assert!(tcp.contains(&("rtsp_flags", "prefer_tcp".to_string())));

        let udp = input_options("rtsp://h/live", RtspTransport::Udp);
        assert!(udp.contains(&("rtsp_transport", "udp".to_string())));
        assert!(!udp.iter().any(|(key, _)| *key == "rtsp_flags"));

        let multicast = input_options("rtsp://h/live", RtspTransport::UdpMulticast);
        assert!(multicast.contains(&("rtsp_transport", "udp_multicast".to_string())));
    }

    #[test]
    fn rtsps_always_falls_back_to_tcp() {
        let udp = input_options("rtsps://h/live", RtspTransport::Udp);
        assert!(udp.contains(&("rtsp_transport", "tcp".to_string())));
        assert!(udp.contains(&("rtsp_flags", "prefer_tcp".to_string())));

        let upper = input_options("RTSPS://h/live", RtspTransport::UdpMulticast);
        assert!(upper.contains(&("rtsp_transport", "tcp".to_string())));
    }

    #[test]
    fn non_rtsp_protocols_use_their_own_timeout_options() {
        let rtmp = input_options("rtmp://h/app/s", RtspTransport::default());
        assert!(rtmp.contains(&("rw_timeout", READ_TIMEOUT_US.to_string())));
        assert!(!rtmp.iter().any(|(key, _)| *key == "rtsp_transport"));

        let http = input_options("https://h/index.m3u8", RtspTransport::default());
        assert!(http.contains(&("reconnect", "1".to_string())));
        assert!(http.contains(&("rw_timeout", READ_TIMEOUT_US.to_string())));
    }

    #[test]
    fn hw_candidates_cover_mainstream_codecs() {
        assert!(hw_candidates(codec::Id::H264).contains(&"h264_cuvid"));
        assert!(hw_candidates(codec::Id::HEVC).contains(&"hevc_qsv"));
        assert!(hw_candidates(codec::Id::MJPEG).contains(&"mjpeg_qsv"));
        assert!(hw_candidates(codec::Id::AAC).is_empty());
    }
}
