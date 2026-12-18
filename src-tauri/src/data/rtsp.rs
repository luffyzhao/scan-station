//! RTSP 信号源：用 ffmpeg-next 拉流、解码并转成 RGB24，直接输出到采集管线。
//!
//! 与本机设备源的区别：解码发生在读取线程里，worker 拿到的是已经就绪的 RGB24，
//! 因此 `run_worker` 的预览、监听、录制三条下游路径不需要区分信号源。

use super::camera_types::mask_credentials;
use super::frame::{RgbFrame, SourceFrame};
use crossbeam_channel::{Sender, bounded};
use ffmpeg::software::scaling::{context::Context as ScalingContext, flag::Flags as ScalingFlags};
use ffmpeg::{Dictionary, codec, format, frame, media};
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
/// 网络选项：强制 TCP（不少 IP 摄像头只接受 interleaved 传输），并给 socket 读写设上限，
/// 避免设备掉线后 `av_read_frame` 永久阻塞。
const READ_TIMEOUT_US: &str = "5000000";
const MAX_DELAY_US: &str = "500000";
const BUFFER_SIZE: &str = "1048576";
/// 退避等待时的检查粒度，保证关闭能在 100ms 内响应。
const SLEEP_SLICE: Duration = Duration::from_millis(100);

struct StreamInfo {
    width: u32,
    height: u32,
}

/// 一条已建立并出流的 RTSP 会话。读取线程常驻，断线自动重连，`shutdown` 立即退出。
pub struct RtspSession {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    width: u32,
    height: u32,
    label: String,
}

impl RtspSession {
    /// 打开 RTSP 并阻塞到首帧解出，返回真实分辨率。
    pub fn open(
        url: &str,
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
            .spawn(move || reader_loop(reader_url, frame_tx, dropped, reader_stop, info_tx))
            .map_err(|error| format!("启动 RTSP 读取线程失败：{error}"))?;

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
                    "RTSP 首帧超时：{} 秒内没有解出画面",
                    FIRST_FRAME_TIMEOUT.as_secs()
                ));
            }
        };

        Ok(Self {
            stop,
            thread: Some(thread),
            width: info.width,
            height: info.height,
            label: format!("RTSP {}", mask_credentials(&url)),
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
            tracing::warn!("RTSP 读取线程异常退出");
        }
    }
}

impl Drop for RtspSession {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// 读取线程主体：连接 → 出流 → 中断后按退避重连。
fn reader_loop(
    url: String,
    frame_tx: Sender<SourceFrame>,
    dropped: Arc<AtomicU64>,
    stop: Arc<AtomicBool>,
    info_tx: Sender<Result<StreamInfo, String>>,
) {
    let mut pending_info = Some(info_tx);
    let mut delay = RECONNECT_DELAY;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }

        match run_stream(&url, &frame_tx, &dropped, &stop, &mut pending_info) {
            Ok(()) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                tracing::warn!("RTSP 流结束，{delay:?} 后重连");
            }
            Err(message) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                // 首帧之前的失败要立刻反馈给 open()，否则界面会一直等到超时。
                if let Some(tx) = pending_info.take() {
                    let _ = tx.send(Err(message.clone()));
                }
                tracing::warn!("RTSP 中断：{message}，{delay:?} 后重连");
            }
        }

        if !sleep_unless_stopped(delay, &stop) {
            return;
        }
        delay = (delay * 2).min(MAX_RECONNECT_DELAY);
    }
}

/// 单次连接的生命周期。返回 `Ok(())` 表示流正常结束，`Err` 表示需要重连。
fn run_stream(
    url: &str,
    frame_tx: &Sender<SourceFrame>,
    dropped: &Arc<AtomicU64>,
    stop: &Arc<AtomicBool>,
    info_tx: &mut Option<Sender<Result<StreamInfo, String>>>,
) -> Result<(), String> {
    let interrupt = Arc::clone(stop);
    let mut options = Dictionary::new();
    options.set("rtsp_transport", "tcp");
    options.set("rtsp_flags", "prefer_tcp");
    options.set("timeout", READ_TIMEOUT_US);
    options.set("max_delay", MAX_DELAY_US);
    options.set("buffer_size", BUFFER_SIZE);
    options.set("reorder_queue_size", "0");

    let mut input = format::input_with_interrupt_and_dictionary(
        url,
        move || interrupt.load(Ordering::Relaxed),
        options,
    )
    .map_err(|error| format!("连接 {url} 失败：{error}"))?;

    let stream = input
        .streams()
        .best(media::Type::Video)
        .ok_or_else(|| "RTSP 流里没有视频轨".to_string())?;
    let video_index = stream.index();
    let decoder_context = codec::context::Context::from_parameters(stream.parameters())
        .map_err(|error| format!("创建解码上下文失败：{error}"))?;
    let mut decoder = decoder_context
        .decoder()
        .video()
        .map_err(|error| format!("打开视频解码器失败：{error}"))?;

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
        if let Err(error) = decoder.send_packet(&packet) {
            return Err(format!("送入解码器失败：{error}"));
        }

        while decoder.receive_frame(&mut decoded).is_ok() {
            if scaler.is_none() {
                // yuv420p 要求偶数尺寸，奇数分辨率在这里裁掉 1 像素。
                size = (even(decoded.width()), even(decoded.height()));
                if size.0 == 0 || size.1 == 0 {
                    return Err(format!(
                        "视频轨尺寸无效：{}x{}",
                        decoded.width(),
                        decoded.height()
                    ));
                }
                scaler = Some(
                    ScalingContext::get(
                        decoded.format(),
                        decoded.width(),
                        decoded.height(),
                        format::Pixel::RGB24,
                        size.0,
                        size.1,
                        ScalingFlags::BILINEAR,
                    )
                    .map_err(|error| format!("创建 RGB24 缩放器失败：{error}"))?,
                );
                tracing::info!("RTSP 出流：{}x{}", size.0, size.1);
            }
            let Some(active_scaler) = scaler.as_mut() else {
                return Err("缩放器未初始化".into());
            };
            active_scaler
                .run(&decoded, &mut rgb_frame)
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
        assert_eq!(packed.len(), width as usize * 3 * height as usize);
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
}
