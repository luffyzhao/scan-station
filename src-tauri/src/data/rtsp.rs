//! 网络流信号源：用 ffmpeg-next 拉流、解码并转成 RGB24，直接输出到采集管线。
//! 支持 RTSP(S)、RTMP 全家与 HTTP(S)（涵盖 HLS 与 HTTP-FLV）；RTSP 可选 TCP/UDP/UDP 组播传输。
//! 解码优先尝试硬件解码（cuvid → qsv → amf）：GPU 厂商能力进程内探测一次，
//! 运行时证实不可用的解码器进进程级黑名单；候选打不开、运行出错或疑似卡死都自动回退软件解码。
//!
//! 与本机设备源的区别：解码发生在读取线程里，worker 拿到的是已经就绪的 RGB24，
//! 因此 `run_worker` 的预览、监听、录制三条下游路径不需要区分信号源。

use super::camera_types::{RtspTransport, mask_credentials};
use super::frame::{RgbFrame, SourceFrame};
use crossbeam_channel::{Sender, bounded};
use ffmpeg::software::scaling::{context::Context as ScalingContext, flag::Flags as ScalingFlags};
use ffmpeg::{Dictionary, Error, codec, format, frame, media};
use ffmpeg_next as ffmpeg;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

/// 首帧超时：连不上、没有视频轨或解不出画面，都要在这段时间内反馈给打开调用。
const FIRST_FRAME_TIMEOUT: Duration = Duration::from_secs(15);
/// 每次断线后的最大自动重连次数；重新出流会重置计数。
pub(crate) const MAX_RECONNECT_ATTEMPTS: u32 = 5;
/// 断线重连的初始退避与上限。
const RECONNECT_DELAY: Duration = Duration::from_secs(3);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(30);
/// 网络选项：给 socket 读写设上限，避免设备掉线后 `av_read_frame` 永久阻塞。
/// rtsp 用 `timeout`，rtmp/http 用 `rw_timeout`。
const READ_TIMEOUT_US: &str = "5000000";
const MAX_DELAY_US: &str = "500000";
const BUFFER_SIZE: &str = "1048576";
/// 退避等待时的检查粒度，保证关闭能在 100ms 内响应。
const SLEEP_SLICE: Duration = Duration::from_millis(100);
/// 解码 Stall 判定：视频包持续到达却始终解不出帧，典型是硬解（qsv/amf）吃不下这条流。
/// 阈值要明显小于首帧超时，给降级软解的重连留出窗口。
const DECODE_STALL_TIMEOUT: Duration = Duration::from_secs(8);
/// Stall 判定的最小包数：包太少说明流本身没来货，不能算解码器卡死。
const DECODE_STALL_MIN_PACKETS: u64 = 25;

struct StreamInfo {
    width: u32,
    height: u32,
}

/// 单次连接的失败分两类。
/// `Report` 立刻报给 open() 让界面尽早反馈；`Downgraded` 是硬解降级引发的故障，
/// 首帧窗口内静默重连换软解——很大概率救得回来，不必先拿错误打扰调用方。
enum StreamFailure {
    Report(String),
    Downgraded(String),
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

/// 一条已建立并出流的网络流会话。读取线程常驻，断线最多自动重连五次，`shutdown` 立即退出。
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
        disconnect_tx: Sender<()>,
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
                    disconnect_tx,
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
    disconnect_tx: Sender<()>,
    stop: Arc<AtomicBool>,
    info_tx: Sender<Result<StreamInfo, String>>,
) {
    let mut pending_info = Some(info_tx);
    let mut delay = RECONNECT_DELAY;
    let mut reconnect_attempts = 0u32;

    loop {
        if stop.load(Ordering::Relaxed) {
            return;
        }

        // 只有已经成功出过首帧的会话才上报断连，避免把打开阶段的静默重试
        // 留成过期事件，在 open 返回后误伤正常画面。
        let established = pending_info.is_none();
        let notify_disconnect = || {
            if established {
                let _ = disconnect_tx.try_send(());
            }
        };
        if established && reconnect_attempts > 0 {
            tracing::info!(
                "实际开始第 {reconnect_attempts}/{MAX_RECONNECT_ATTEMPTS} 次网络流自动重连"
            );
        }
        match run_stream(
            &url,
            transport,
            &frame_tx,
            &dropped,
            &stop,
            &mut pending_info,
            &mut delay,
            &mut reconnect_attempts,
            FIRST_FRAME_TIMEOUT,
        ) {
            Ok(()) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                notify_disconnect();
                let attempt = if established {
                    let Some(attempt) = next_reconnect_attempt(&mut reconnect_attempts) else {
                        tracing::error!(
                            "网络流连续 {MAX_RECONNECT_ATTEMPTS} 次自动重连失败，停止读取；请手动重新连接"
                        );
                        return;
                    };
                    attempt
                } else {
                    0
                };
                if established {
                    tracing::warn!(
                        "网络流结束，{delay:?} 后进行第 {attempt}/{MAX_RECONNECT_ATTEMPTS} 次自动重连"
                    );
                } else {
                    tracing::warn!("网络流结束，{delay:?} 后重试打开");
                }
            }
            Err(failure) => {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                notify_disconnect();
                let attempt = if established {
                    let Some(attempt) = next_reconnect_attempt(&mut reconnect_attempts) else {
                        tracing::error!(
                            "网络流连续 {MAX_RECONNECT_ATTEMPTS} 次自动重连失败，停止读取；请手动重新连接"
                        );
                        return;
                    };
                    attempt
                } else {
                    0
                };
                match failure {
                    StreamFailure::Report(message) => {
                        // 首帧之前的失败要立刻反馈给 open()，否则界面会一直等到超时。
                        if let Some(tx) = pending_info.take() {
                            let _ = tx.send(Err(message.clone()));
                        }
                        if established {
                            tracing::warn!(
                                "网络流中断：{message}，{delay:?} 后进行第 {attempt}/{MAX_RECONNECT_ATTEMPTS} 次自动重连"
                            );
                        } else {
                            tracing::warn!("网络流打开失败：{message}，{delay:?} 后重试");
                        }
                    }
                    StreamFailure::Downgraded(message) => {
                        // 硬解已置否，下一条连接走软解；首帧窗口内不向 open() 报错。
                        if established {
                            tracing::warn!(
                                "{message}，{delay:?} 后进行第 {attempt}/{MAX_RECONNECT_ATTEMPTS} 次软件解码重连"
                            );
                        } else {
                            tracing::warn!("{message}，{delay:?} 后改用软件解码重试打开");
                        }
                    }
                }
            }
        }

        if !sleep_unless_stopped(delay, &stop) {
            return;
        }
        delay = next_reconnect_delay(delay);
    }
}

fn next_reconnect_delay(current: Duration) -> Duration {
    (current * 2).min(MAX_RECONNECT_DELAY)
}

/// 返回即将执行的自动重连序号；达到配置上限后不再分配下一次。
fn next_reconnect_attempt(attempts: &mut u32) -> Option<u32> {
    if *attempts >= MAX_RECONNECT_ATTEMPTS {
        return None;
    }
    *attempts += 1;
    Some(*attempts)
}

/// FFmpeg 在 open、find_stream_info 和 read 中轮询此条件。
/// 首帧之前必须有统一硬 deadline；首帧之后由 socket 超时和 Stall 检测接管，
/// 不能把健康长连接误断为 15 秒一次。
fn should_interrupt_attempt(
    stop: &AtomicBool,
    first_frame_decoded: &AtomicBool,
    started: Instant,
    timeout: Duration,
) -> bool {
    stop.load(Ordering::Relaxed)
        || (!first_frame_decoded.load(Ordering::Relaxed) && started.elapsed() >= timeout)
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

/// 机器级硬解能力：GPU 厂商只跟硬件和驱动有关，整个进程探测一次，
/// 之后所有通道、所有重连共享，不为每条连接重付 DLL 加载失败的成本。
pub(crate) struct HwSupport {
    cuda: bool,
    qsv: bool,
    amf: bool,
}

impl HwSupport {
    /// 可供界面展示的硬解厂商摘要；全无时明确说明网络流走软解。
    pub(crate) fn summary(&self) -> String {
        let mut vendors = Vec::new();
        if self.cuda {
            vendors.push("CUDA");
        }
        if self.qsv {
            vendors.push("QSV");
        }
        if self.amf {
            vendors.push("AMF");
        }
        if vendors.is_empty() {
            "无可用硬件解码，网络流使用软件解码".to_string()
        } else {
            format!("硬件解码可用：{}，网络流优先硬解", vendors.join(" / "))
        }
    }
}

static HW_SUPPORT: OnceLock<HwSupport> = OnceLock::new();

/// 进程内只探测一次；启动阶段（bootstrap）预热后，这里只是读缓存。
pub(crate) fn hw_support() -> &'static HwSupport {
    HW_SUPPORT.get_or_init(|| {
        use ffmpeg_sys_next::AVHWDeviceType as Device;
        let support = HwSupport {
            cuda: probe_hw_device(Device::AV_HWDEVICE_TYPE_CUDA),
            qsv: probe_hw_device(Device::AV_HWDEVICE_TYPE_QSV),
            amf: probe_hw_device(Device::AV_HWDEVICE_TYPE_AMF),
        };
        tracing::info!(
            "硬解能力探测：CUDA={} QSV={} AMF={}",
            support.cuda,
            support.qsv,
            support.amf
        );
        support
    })
}

/// 建一个对应类型的硬件设备上下文，成功即说明该厂商的驱动与运行时可用。
fn probe_hw_device(kind: ffmpeg_sys_next::AVHWDeviceType) -> bool {
    unsafe {
        let mut device = std::ptr::null_mut();
        let ok = ffmpeg_sys_next::av_hwdevice_ctx_create(
            &mut device,
            kind,
            std::ptr::null(),
            std::ptr::null_mut(),
            0,
        ) == 0;
        if ok {
            ffmpeg_sys_next::av_buffer_unref(&mut device);
        }
        ok
    }
}

/// 运行时被证实不可用的解码器（按名字记，名字本身已含编码格式），
/// 进程内所有通道、所有重连共享，不为同一个卡死的解码器重付 Stall 判定时间。
static HW_BLACKLIST: OnceLock<Mutex<HashSet<&'static str>>> = OnceLock::new();

fn blacklist_hw(name: &'static str) {
    let blacklist = HW_BLACKLIST.get_or_init(|| Mutex::new(HashSet::new()));
    if blacklist.lock().unwrap().insert(name) {
        tracing::warn!("硬解 {name} 进入进程级黑名单，本进程不再尝试");
    }
}

fn hw_blacklisted(name: &str) -> bool {
    HW_BLACKLIST
        .get()
        .is_some_and(|blacklist| blacklist.lock().unwrap().contains(name))
}

/// 厂商级门控：能力探测没过的解码器（如没有 N 卡时的 cuvid）直接跳过试开。
fn vendor_supported(name: &str, support: &HwSupport) -> bool {
    if name.ends_with("_cuvid") {
        support.cuda
    } else if name.ends_with("_qsv") {
        support.qsv
    } else if name.ends_with("_amf") {
        support.amf
    } else {
        true
    }
}

struct StreamDecoder {
    video: codec::decoder::Video,
    /// `Some` 表示当前是硬解实例；运行出错时按名字记录并降级。
    hw_name: Option<&'static str>,
}

/// 打开解码器：按顺序尝试厂商探测通过、且不在进程级黑名单里的硬解候选，全部失败回退软解。
fn open_decoder(parameters: &codec::Parameters) -> Result<StreamDecoder, String> {
    let id = codec::context::Context::from_parameters(parameters.clone())
        .map_err(|error| format!("创建解码上下文失败：{error}"))?
        .id();
    let support = hw_support();
    for &name in hw_candidates(id)
        .iter()
        .filter(|name| vendor_supported(name, support) && !hw_blacklisted(name))
    {
        match open_hw_decoder(parameters, name) {
            Ok(video) => {
                tracing::info!("启用硬件解码：{name}");
                return Ok(StreamDecoder {
                    video,
                    hw_name: Some(name),
                });
            }
            Err(error) => tracing::warn!("硬解 {name} 不可用：{error}"),
        }
    }
    open_sw_decoder(parameters)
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

/// 建连失败的界面文案：UDP/组播下服务端拒绝 SETUP 时 FFmpeg 只报
/// InvalidData，对用户翻译成可操作的结论；原始错误另行进日志备查。
fn connect_error_message(url: &str, transport: RtspTransport, error: Error) -> String {
    let raw = format!("连接 {} 失败：{error}", mask_credentials(url));
    let udp = matches!(
        effective_transport(url, transport),
        RtspTransport::Udp | RtspTransport::UdpMulticast
    );
    if udp && error == Error::InvalidData {
        tracing::warn!("{raw}");
        "服务端不支持UDP！".to_string()
    } else {
        raw
    }
}

/// 单次连接的生命周期。返回 `Ok(())` 表示流正常结束，`Err` 表示需要重连。
fn run_stream(
    url: &str,
    transport: RtspTransport,
    frame_tx: &Sender<SourceFrame>,
    dropped: &Arc<AtomicU64>,
    stop: &Arc<AtomicBool>,
    info_tx: &mut Option<Sender<Result<StreamInfo, String>>>,
    reconnect_delay: &mut Duration,
    reconnect_attempts: &mut u32,
    first_frame_timeout: Duration,
) -> Result<(), StreamFailure> {
    let interrupt = Arc::clone(stop);
    let first_frame_decoded = Arc::new(AtomicBool::new(false));
    let interrupt_first_frame = Arc::clone(&first_frame_decoded);
    let attempt_started = Instant::now();
    let mut options = Dictionary::new();
    for (key, value) in input_options(url, transport) {
        options.set(key, &value);
    }

    let mut input = format::input_with_interrupt_and_dictionary(
        url,
        move || {
            should_interrupt_attempt(
                &interrupt,
                &interrupt_first_frame,
                attempt_started,
                first_frame_timeout,
            )
        },
        options,
    )
    .map_err(|error| StreamFailure::Report(connect_error_message(url, transport, error)))?;

    let (video_index, parameters) = {
        let stream = input
            .streams()
            .best(media::Type::Video)
            .ok_or_else(|| StreamFailure::Report("网络流里没有视频轨".to_string()))?;
        (stream.index(), stream.parameters())
    };
    let mut decoder = open_decoder(&parameters).map_err(StreamFailure::Report)?;

    let mut decoded = frame::Video::empty();
    let mut rgb_frame = frame::Video::empty();
    let mut scaler: Option<ScalingContext> = None;
    let mut size = (0u32, 0u32);
    // Stall 判定状态：首帧解出前，包在来、帧不出且超时就判定解码器卡死。
    let connected_at = Instant::now();
    let mut video_packets = 0u64;
    let mut decoded_any = false;

    for (stream, packet) in input.packets() {
        if stop.load(Ordering::Relaxed) {
            return Ok(());
        }
        if stream.index() != video_index {
            continue;
        }
        video_packets += 1;

        if !decoded_any
            && video_packets >= DECODE_STALL_MIN_PACKETS
            && connected_at.elapsed() >= DECODE_STALL_TIMEOUT
        {
            // 硬解卡死降级重连换软解；软解也卡死就如实上报，别再空等首帧超时。
            return Err(match decoder.hw_name {
                Some(name) => {
                    blacklist_hw(name);
                    StreamFailure::Downgraded(format!(
                        "硬解 {name} 疑似卡死：{video_packets} 个视频包无一帧产出"
                    ))
                }
                None => StreamFailure::Report(format!(
                    "解码器疑似卡死：{video_packets} 个视频包无一帧产出"
                )),
            });
        }

        if let Err(error) = decoder.video.send_packet(&packet) {
            // 硬解运行期失败：标记后走重连，下一条连接用软解。
            if let Some(name) = decoder.hw_name {
                blacklist_hw(name);
                return Err(StreamFailure::Downgraded(format!(
                    "硬解 {name} 运行失败：{error}"
                )));
            }
            return Err(StreamFailure::Report(format!("送入解码器失败：{error}")));
        }

        while decoder.video.receive_frame(&mut decoded).is_ok() {
            if !decoded_any {
                // 每次重新出流都证明连接已恢复，下次断连重新使用初始退避。
                *reconnect_delay = RECONNECT_DELAY;
                *reconnect_attempts = 0;
                first_frame_decoded.store(true, Ordering::Relaxed);
            }
            decoded_any = true;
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
                        blacklist_hw(name);
                        return Err(StreamFailure::Downgraded(format!(
                            "硬解 {name} 帧下载失败：{}",
                            Error::from(rc)
                        )));
                    }
                    return Err(StreamFailure::Report(format!(
                        "硬件帧下载失败：{}",
                        Error::from(rc)
                    )));
                }
                &downloaded
            } else {
                &decoded
            };

            if scaler.is_none() {
                // yuv420p 要求偶数尺寸，奇数分辨率在这里裁掉 1 像素。
                size = (even(frame_ref.width()), even(frame_ref.height()));
                if size.0 == 0 || size.1 == 0 {
                    return Err(StreamFailure::Report(format!(
                        "视频轨尺寸无效：{}x{}",
                        frame_ref.width(),
                        frame_ref.height()
                    )));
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
                    .map_err(|error| {
                        StreamFailure::Report(format!("创建 RGB24 缩放器失败：{error}"))
                    })?,
                );
                tracing::info!("网络流出流：{}x{}", size.0, size.1);
            }
            let Some(active_scaler) = scaler.as_mut() else {
                return Err(StreamFailure::Report("缩放器未初始化".into()));
            };
            active_scaler
                .run(frame_ref, &mut rgb_frame)
                .map_err(|error| StreamFailure::Report(format!("转换为 RGB24 失败：{error}")))?;
            let Some(data) = pack_rgb(&rgb_frame, size.0, size.1) else {
                return Err(StreamFailure::Report("RGB24 帧数据长度异常".into()));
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
    fn udp_invalid_data_is_translated_for_ui() {
        // UDP/组播下 SETUP 被拒：界面看到可操作结论。
        assert_eq!(
            connect_error_message("rtsp://h/live", RtspTransport::Udp, Error::InvalidData),
            "服务端不支持UDP！"
        );
        assert_eq!(
            connect_error_message(
                "rtsp://h/live",
                RtspTransport::UdpMulticast,
                Error::InvalidData
            ),
            "服务端不支持UDP！"
        );
        // TCP 下同样的错误码保持原文（含地址脱敏）；UDP 下其他错误也不翻译。
        assert!(
            connect_error_message(
                "rtsp://admin:secret@h/live",
                RtspTransport::Tcp,
                Error::InvalidData
            )
            .starts_with("连接 rtsp://admin:***@h/live 失败：")
        );
        assert!(
            connect_error_message("rtsp://h/live", RtspTransport::Udp, Error::Exit)
                .starts_with("连接 rtsp://h/live 失败：")
        );
        // rtsps 强制 TCP，不翻译。
        assert!(
            connect_error_message("rtsps://h/live", RtspTransport::Udp, Error::InvalidData)
                .starts_with("连接 rtsps://h/live 失败：")
        );
    }

    #[test]
    fn vendor_gate_filters_unsupported_backends() {
        let intel_only = HwSupport {
            cuda: false,
            qsv: true,
            amf: false,
        };
        assert!(!vendor_supported("hevc_cuvid", &intel_only));
        assert!(vendor_supported("hevc_qsv", &intel_only));
        assert!(!vendor_supported("hevc_amf", &intel_only));
    }

    #[test]
    fn stalled_reconnect_attempts_are_interrupted() {
        use std::io::Read;
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            // 每次接受请求却故意不返回 HTTP 头，直到 FFmpeg 中断并关闭连接。
            for stream in listener.incoming().take(MAX_RECONNECT_ATTEMPTS as usize) {
                let Ok(mut stream) = stream else {
                    return;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buffer = [0u8; 1024];
                loop {
                    match stream.read(&mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
            }
        });

        ffmpeg::init().unwrap();
        let url = format!("http://{address}/stalled");
        let (frame_tx, _frame_rx) = bounded::<SourceFrame>(4);
        let dropped = Arc::new(AtomicU64::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let (info_tx, _info_rx) = bounded(1);
        let mut pending_info = Some(info_tx);
        let mut reconnect_delay = MAX_RECONNECT_DELAY;
        let mut reconnect_attempts = 0;
        let started = Instant::now();

        for _ in 0..MAX_RECONNECT_ATTEMPTS {
            let result = run_stream(
                &url,
                RtspTransport::Tcp,
                &frame_tx,
                &dropped,
                &stop,
                &mut pending_info,
                &mut reconnect_delay,
                &mut reconnect_attempts,
                Duration::from_millis(100),
            );
            assert!(result.is_err());
        }
        assert!(started.elapsed() < Duration::from_secs(5));
        server.join().unwrap();
    }

    #[test]
    fn attempt_watchdog_only_applies_before_first_frame() {
        let stop = AtomicBool::new(false);
        let first_frame = AtomicBool::new(false);
        let started = Instant::now() - FIRST_FRAME_TIMEOUT;
        assert!(should_interrupt_attempt(
            &stop,
            &first_frame,
            started,
            FIRST_FRAME_TIMEOUT
        ));

        // 健康长连接出帧后，不会因为同一个 deadline 被周期性打断。
        first_frame.store(true, Ordering::Relaxed);
        assert!(!should_interrupt_attempt(
            &stop,
            &first_frame,
            started,
            FIRST_FRAME_TIMEOUT
        ));

        stop.store(true, Ordering::Relaxed);
        assert!(should_interrupt_attempt(
            &stop,
            &first_frame,
            Instant::now(),
            FIRST_FRAME_TIMEOUT
        ));
    }

    #[test]
    fn automatic_reconnect_stops_at_configured_limit_and_resets_after_recovery() {
        let mut attempts = 0;
        for expected in 1..=MAX_RECONNECT_ATTEMPTS {
            assert_eq!(next_reconnect_attempt(&mut attempts), Some(expected));
        }
        assert_eq!(next_reconnect_attempt(&mut attempts), None);
        assert_eq!(next_reconnect_attempt(&mut attempts), None);

        // run_stream 出首帧时会把 attempts 清零，之后的断线重新拥有完整重连额度。
        attempts = 0;
        assert_eq!(next_reconnect_attempt(&mut attempts), Some(1));
    }

    #[test]
    fn reconnect_backoff_uses_configured_delays() {
        let mut delay = RECONNECT_DELAY;
        let mut delays = Vec::new();
        for _ in 0..=MAX_RECONNECT_ATTEMPTS {
            delays.push(delay);
            delay = next_reconnect_delay(delay);
        }
        assert_eq!(
            delays,
            vec![3, 6, 12, 24, 30, 30]
                .into_iter()
                .map(Duration::from_secs)
                .collect::<Vec<_>>()
        );

        // 与 run_stream 恢复首帧的处理一致：下次断连重新从 3 秒起步。
        delay = RECONNECT_DELAY;
        assert_eq!(next_reconnect_delay(delay), Duration::from_secs(6));
    }

    #[test]
    fn stall_timeout_leaves_room_for_software_retry() {
        // Stall 判定若不比首帧超时更早触发，降级软解的重连就没有意义。
        assert!(DECODE_STALL_TIMEOUT < FIRST_FRAME_TIMEOUT);
    }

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
