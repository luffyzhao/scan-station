use super::device;
use super::network::RtspSession;
use super::types::{
    CameraSource, CameraState, CameraStatus, OpenCameraRequest, PreviewEvent, RecordingResult,
    SourceFrame,
};
use crate::monitor::{
    BarcodeDetection, MonitorRequest, MonitorStatus, MonitorWorker, SharedMonitorStatus,
    SharedYoloModel,
};
use crate::video::{EncoderConfig, FfmpegEncoder, VideoEncoder, warm_encoder_cache};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded, select};
use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame;
use ffmpeg_next::software::scaling::{
    context::Context as ScalingContext, flag::Flags as ScalingFlags,
};
use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use imageproc::drawing::{draw_hollow_polygon_mut, draw_hollow_rect_mut};
use imageproc::point::Point;
use imageproc::rect::Rect;
use nokhwa::CallbackCamera;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::CameraIndex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

const FRAME_QUEUE_SIZE: usize = 4;
// 编码线程的帧缓冲：吸收软编（libx264 1080p 约 10-30ms/帧）的抖动，8 帧约 267ms。
const ENCODER_QUEUE_SIZE: usize = 8;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(200);
// HUD 预览缩到 640 宽：像素量约为 1080p 的 1/9，JPEG + base64 的开销同比例下降。
const PREVIEW_MAX_WIDTH: u32 = 640;

type SharedStatus = Arc<RwLock<CameraStatus>>;
type CommandResponse = Sender<Result<RecordingResult, String>>;

enum ControlCommand {
    StartMonitoring {
        request: MonitorRequest,
        model: SharedYoloModel,
        response: Sender<Result<MonitorStatus, String>>,
    },
    StopMonitoring {
        response: Sender<Result<(), String>>,
    },
    Shutdown,
}

/// 发往常驻编码线程的命令。
enum EncoderCommand {
    Start {
        config: EncoderConfig,
        response: CommandResponse,
    },
    Stop {
        response: CommandResponse,
    },
}

/// worker 与常驻编码线程的共享状态：已编码帧数（供 HUD）与是否录制中。
#[derive(Default)]
struct RecordingShared {
    encoded_frames: AtomicU64,
    recording: AtomicBool,
}

/// 编码线程内的活动录制。
struct ActiveEncoder {
    encoder: FfmpegEncoder,
    path: PathBuf,
    started_at: Instant,
    encoded_frames: u64,
    dropped_at_start: u64,
}

/// 信号源：本机采集设备，或已建立出流的 RTSP 会话。
enum CaptureSource {
    Native(CallbackCamera),
    Network(RtspSession),
}

impl CaptureSource {
    fn shutdown(&mut self) {
        match self {
            Self::Native(camera) => {
                if let Err(error) = camera.stop_stream() {
                    eprintln!("停止摄像头采集失败：{error}");
                }
            }
            // 中断回调让阻塞中的 av_read_frame 立刻返回，随后 join 读取线程。
            Self::Network(session) => session.shutdown(),
        }
    }
}

/// 打开阶段确定下来的信号源与它真实的分辨率、帧率。
struct OpenedSource {
    source: CaptureSource,
    width: u32,
    height: u32,
    fps: u32,
    label: String,
}

pub struct CameraSession {
    source: CaptureSource,
    control_tx: Sender<ControlCommand>,
    worker: Option<JoinHandle<()>>,
    encoder_command_tx: Sender<EncoderCommand>,
    encoder_thread: Option<JoinHandle<()>>,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    width: u32,
    height: u32,
    fps: u32,
}

/// 按 `CameraSource` 建立信号源。本机设备只创建（不启动）采集对象，
/// RTSP 则阻塞到首帧解出，以便拿到码流的真实分辨率。
fn open_source(
    request: &OpenCameraRequest,
    frame_tx: &Sender<SourceFrame>,
    dropped: &Arc<AtomicU64>,
) -> Result<OpenedSource, String> {
    match &request.source {
        CameraSource::Device { index } => {
            let index = *index;
            let (requested_format, selected_format) = device::requested_format(request, index);
            let callback_tx = frame_tx.clone();
            let callback_dropped = Arc::clone(dropped);
            let camera = CallbackCamera::new(
                CameraIndex::Index(index),
                requested_format,
                move |buffer| {
                    if callback_tx.try_send(SourceFrame::Native(buffer)).is_err() {
                        callback_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                },
            )
            .map_err(|error| format!("打开摄像头 {index} 失败：{error}"))?;

            let format = camera
                .camera_format()
                .map_err(|error| format!("读取摄像头格式失败：{error}"))?;
            let width = format.resolution().width();
            let height = format.resolution().height();
            // Windows MediaFoundation 刷新格式时可能把 MF_MT_FRAME_RATE 的分母读成 1。
            // 优先使用打开前从原生格式列表选出的真实帧率。
            let fps = effective_fps(
                selected_format.map(|selected| selected.frame_rate()),
                format.frame_rate(),
                request.fps,
            );
            let label = camera.info().human_name();
            eprintln!(
                "摄像头 {index} 打开：{width}x{height} @ {fps}fps，像素格式 {:?}",
                format.format()
            );

            Ok(OpenedSource {
                source: CaptureSource::Native(camera),
                width,
                height,
                fps,
                label,
            })
        }
        CameraSource::Rtsp { url } => {
            let session = RtspSession::open(url, frame_tx.clone(), Arc::clone(dropped))?;
            let width = session.width();
            let height = session.height();
            let label = session.label().to_string();
            // SDP 里的帧率不可靠，录制时间戳统一用请求里的帧率作基准。
            let fps = request.fps;
            eprintln!("{label} 出流：{width}x{height}，录制按 {fps}fps 计时");

            Ok(OpenedSource {
                source: CaptureSource::Network(session),
                width,
                height,
                fps,
                label,
            })
        }
    }
}

impl CameraSession {
    pub fn open(
        app: AppHandle,
        request: &OpenCameraRequest,
        status: SharedStatus,
    ) -> Result<Self, String> {
        request.validate()?;

        let (frame_tx, frame_rx) = bounded::<SourceFrame>(FRAME_QUEUE_SIZE);
        let (control_tx, control_rx) = bounded::<ControlCommand>(16);
        let dropped_frames = Arc::new(AtomicU64::new(0));

        // 先建立信号源：两条路径都在这里把真实分辨率与帧率定下来，
        // 后面的 worker 与编码线程只依赖这几个数值。
        let OpenedSource {
            mut source,
            width,
            height,
            fps,
            label,
        } = open_source(request, &frame_tx, &dropped_frames)?;

        {
            let mut current = status.write().map_err(|_| "状态锁已损坏")?;
            *current = CameraStatus::default();
            current.state = CameraState::Capturing;
            current.device_name = Some(label);
            current.width = Some(width);
            current.height = Some(height);
            current.fps = Some(fps);
        }

        let monitor_status = Arc::new(RwLock::new(MonitorStatus::default()));

        // 常驻编码线程随会话启动待命：开始/停止录制只是线程内开关 muxer，
        // 初始化开销（含无 GPU 时的 nvenc/qsv 探测）不会阻塞 worker。
        let (encoder_frame_tx, encoder_frame_rx) = bounded::<Arc<[u8]>>(ENCODER_QUEUE_SIZE);
        let (encoder_command_tx, encoder_command_rx) = bounded::<EncoderCommand>(4);
        let recording_shared = Arc::new(RecordingShared::default());
        let encoder_shared = Arc::clone(&recording_shared);
        let encoder_status = Arc::clone(&status);
        let encoder_dropped = Arc::clone(&dropped_frames);
        let encoder_thread = thread::Builder::new()
            .name("video-encoder".into())
            .spawn(move || {
                run_resident_encoder(
                    encoder_frame_rx,
                    encoder_command_rx,
                    encoder_shared,
                    encoder_status,
                    encoder_dropped,
                );
            })
            .map_err(|error| format!("启动编码线程失败：{error}"))?;

        let worker_status = Arc::clone(&status);
        let worker_monitor_status = Arc::clone(&monitor_status);
        let worker_dropped = Arc::clone(&dropped_frames);
        let worker_shared = Arc::clone(&recording_shared);
        let worker = thread::Builder::new()
            .name("camera-pipeline".into())
            .spawn(move || {
                run_worker(
                    app,
                    frame_rx,
                    control_rx,
                    worker_status,
                    worker_monitor_status,
                    worker_dropped,
                    width,
                    height,
                    encoder_frame_tx,
                    worker_shared,
                );
            })
            .map_err(|error| format!("启动摄像头处理线程失败：{error}"))?;

        // 本机设备到这里才真正启动采集，保证 worker 已在消费帧队列；
        // RTSP 源在 open_source 里已经开始出流，不需要重复启动。
        if let CaptureSource::Native(camera) = &mut source
            && let Err(error) = camera.open_stream()
        {
            let _ = control_tx.send(ControlCommand::Shutdown);
            let _ = worker.join();
            return Err(format!("启动摄像头采集失败：{error}"));
        }

        Ok(Self {
            source,
            control_tx,
            worker: Some(worker),
            encoder_command_tx,
            encoder_thread: Some(encoder_thread),
            status,
            monitor_status,
            dropped_frames,
            width,
            height,
            fps,
        })
    }

    pub fn start_recording(&self, output_dir: &Path) -> Result<RecordingResult, String> {
        let path = output_dir.join(recording_file_name(now_millis()?));
        let config = EncoderConfig {
            width: self.width,
            height: self.height,
            fps: self.fps,
            output: path,
        };
        let (response, result) = bounded(1);
        self.encoder_command_tx
            .send(EncoderCommand::Start { config, response })
            .map_err(|_| "编码线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "启动录制时编码线程异常退出".to_string())?
    }

    pub fn stop_recording(&self) -> Result<RecordingResult, String> {
        let (response, result) = bounded(1);
        self.encoder_command_tx
            .send(EncoderCommand::Stop { response })
            .map_err(|_| "编码线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "停止录制时编码线程异常退出".to_string())?
    }

    pub fn start_monitoring(
        &self,
        request: MonitorRequest,
        model: SharedYoloModel,
    ) -> Result<MonitorStatus, String> {
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::StartMonitoring {
                request,
                model,
                response,
            })
            .map_err(|_| "摄像头处理线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "启动监听时处理线程异常退出".to_string())?
    }

    pub fn stop_monitoring(&self) -> Result<(), String> {
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::StopMonitoring { response })
            .map_err(|_| "摄像头处理线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "停止监听时处理线程异常退出".to_string())?
    }

    pub fn status(&self) -> CameraStatus {
        let mut status = self
            .status
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        status.dropped_frames = self.dropped_frames.load(Ordering::Relaxed);
        status.monitor = self
            .monitor_status
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        status
    }
}

impl Drop for CameraSession {
    fn drop(&mut self) {
        // 先停信号源：本机设备停流，RTSP 置位中断标记让阻塞读立刻返回。
        self.source.shutdown();
        let _ = self.control_tx.send(ControlCommand::Shutdown);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            eprintln!("摄像头处理线程异常退出");
        }
        // worker 退出后帧通道断开，编码线程收尾未完成录制后自行退出。
        if let Some(encoder) = self.encoder_thread.take()
            && encoder.join().is_err()
        {
            eprintln!("编码线程异常退出");
        }
    }
}

pub struct CameraManager {
    session: Option<CameraSession>,
    status: SharedStatus,
    output_dir: PathBuf,
}

impl CameraManager {
    pub fn new(output_dir: PathBuf) -> Self {
        Self {
            session: None,
            status: Arc::new(RwLock::new(CameraStatus::default())),
            output_dir,
        }
    }

    pub fn open(
        &mut self,
        app: AppHandle,
        request: OpenCameraRequest,
    ) -> Result<CameraStatus, String> {
        if self.session.is_some() {
            return Err("已有摄像头在运行，请先关闭".into());
        }
        match CameraSession::open(app, &request, Arc::clone(&self.status)) {
            Ok(session) => {
                let status = session.status();
                self.session = Some(session);
                Ok(status)
            }
            Err(error) => {
                if let Ok(mut status) = self.status.write() {
                    *status = CameraStatus::default();
                    status.set_error(error.clone());
                }
                Err(error)
            }
        }
    }

    pub fn close(&mut self) -> Result<(), String> {
        let Some(session) = self.session.take() else {
            if let Ok(mut status) = self.status.write() {
                *status = CameraStatus::default();
            }
            return Ok(());
        };

        if session.status().recording() {
            session.stop_recording()?;
        }
        drop(session);
        if let Ok(mut status) = self.status.write() {
            *status = CameraStatus::default();
        }
        Ok(())
    }

    pub fn start_recording(&self) -> Result<RecordingResult, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .start_recording(&self.output_dir)
    }

    pub fn stop_recording(&self) -> Result<RecordingResult, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .stop_recording()
    }

    pub fn start_monitoring(
        &self,
        request: MonitorRequest,
        model: SharedYoloModel,
    ) -> Result<MonitorStatus, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .start_monitoring(request, model)
    }

    pub fn stop_monitoring(&self) -> Result<(), String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .stop_monitoring()
    }

    pub fn status(&self) -> CameraStatus {
        self.session.as_ref().map_or_else(
            || {
                self.status
                    .read()
                    .map(|value| value.clone())
                    .unwrap_or_default()
            },
            CameraSession::status,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    app: AppHandle,
    frame_rx: Receiver<SourceFrame>,
    control_rx: Receiver<ControlCommand>,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    width: u32,
    height: u32,
    encoder_frame_tx: Sender<Arc<[u8]>>,
    recording_shared: Arc<RecordingShared>,
) {
    let mut monitor: Option<MonitorWorker> = None;
    // nokhwa 的 NV12/YUYV 解码器检查 slice 长度，而不是 Vec 容量。
    let mut rgb = vec![0; width as usize * height as usize * 3];
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    // 临时诊断：统计各阶段耗时定位丢帧瓶颈，确认后移除。
    let mut diag_frames = 0u32;
    let mut diag_decode = Duration::ZERO;
    let mut diag_preview = Duration::ZERO;
    let mut diag_encode = Duration::ZERO;
    let mut diag_since = Instant::now();

    'worker: loop {
        while let Ok(command) = control_rx.try_recv() {
            if handle_control(command, &mut monitor, &monitor_status) {
                break 'worker;
            }
        }

        match frame_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(frame) => {
                let decode_started = Instant::now();
                let decoded: Result<(u32, u32, &[u8]), String> = match &frame {
                    SourceFrame::Native(buffer) => {
                        match buffer.decode_image_to_buffer::<RgbFormat>(&mut rgb) {
                            Ok(()) => Ok((width, height, rgb.as_slice())),
                            Err(error) => Err(format!("解码摄像头帧失败：{error}")),
                        }
                    }
                    // RTSP 帧已在读取线程解成 RGB24；尺寸以帧为准，可能与请求不同。
                    SourceFrame::Network(network) => Ok((
                        network.width,
                        network.height,
                        network.data.as_slice(),
                    )),
                };
                diag_decode += decode_started.elapsed();
                let (frame_width, frame_height, pixels) = match decoded {
                    Ok(value) => value,
                    Err(error) => {
                        set_frame_error(
                            &status,
                            recording_shared.recording.load(Ordering::Relaxed),
                            error,
                        );
                        continue;
                    }
                };

                let dropped = dropped_frames.load(Ordering::Relaxed);
                if let Ok(mut current) = status.write() {
                    current.captured_frames += 1;
                    current.dropped_frames = dropped;
                    current.encoded_frames =
                        recording_shared.encoded_frames.load(Ordering::Relaxed);
                }

                if let Some(worker) = monitor.as_ref() {
                    worker.submit(frame_width, frame_height, pixels);
                }

                if last_preview.elapsed() >= PREVIEW_INTERVAL {
                    let preview_started = Instant::now();
                    let detections = monitor_status
                        .read()
                        .map(|current| current.detections.clone())
                        .unwrap_or_default();
                    emit_preview(&app, pixels, frame_width, frame_height, &detections);
                    diag_preview += preview_started.elapsed();
                    last_preview = Instant::now();
                }

                // 录制中才把帧交给常驻编码线程：一份 6MB 拷贝 + try_send。
                // 队列满说明编码持续跟不上，计为丢弃；编码线程内的错误由它自行收尾上报。
                let encode_started = Instant::now();
                if recording_shared.recording.load(Ordering::Relaxed)
                    && encoder_frame_tx.try_send(Arc::from(pixels)).is_err()
                {
                    dropped_frames.fetch_add(1, Ordering::Relaxed);
                }
                diag_encode += encode_started.elapsed();

                diag_frames += 1;
                if diag_since.elapsed() >= Duration::from_secs(2) {
                    eprintln!(
                        "pipeline 诊断：{} 帧，平均每帧 decode {:?}，窗口内 preview 共 {:?} / encode 共 {:?}，累计丢弃 {}",
                        diag_frames,
                        diag_decode / diag_frames.max(1),
                        diag_preview,
                        diag_encode,
                        dropped,
                    );
                    diag_frames = 0;
                    diag_decode = Duration::ZERO;
                    diag_preview = Duration::ZERO;
                    diag_encode = Duration::ZERO;
                    diag_since = Instant::now();
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }
}

fn handle_control(
    command: ControlCommand,
    monitor: &mut Option<MonitorWorker>,
    monitor_status: &SharedMonitorStatus,
) -> bool {
    match command {
        ControlCommand::StartMonitoring {
            request,
            model,
            response,
        } => {
            if monitor.is_some() {
                let _ = response.send(Err("条码监听已经在运行".into()));
                return false;
            }
            match MonitorWorker::start(request, Arc::clone(monitor_status), model) {
                Ok(worker) => {
                    *monitor = Some(worker);
                    let snapshot = monitor_status
                        .read()
                        .map(|current| current.clone())
                        .unwrap_or_default();
                    let _ = response.send(Ok(snapshot));
                }
                Err(error) => {
                    let _ = response.send(Err(error));
                }
            }
            false
        }
        ControlCommand::StopMonitoring { response } => {
            drop(monitor.take());
            if let Ok(mut current) = monitor_status.write() {
                *current = MonitorStatus::default();
            }
            let _ = response.send(Ok(()));
            false
        }
        ControlCommand::Shutdown => {
            drop(monitor.take());
            true
        }
    }
}

/// 常驻编码线程：随摄像头会话启动待命。录制只是线程内开关 muxer，
/// worker 全程不参与开始/停止，因此初始化与收尾都不会阻塞采集造成丢帧。
fn run_resident_encoder(
    frame_rx: Receiver<Arc<[u8]>>,
    command_rx: Receiver<EncoderCommand>,
    shared: Arc<RecordingShared>,
    status: SharedStatus,
    dropped_frames: Arc<AtomicU64>,
) {
    warm_encoder_cache();
    let mut active: Option<ActiveEncoder> = None;
    loop {
        select! {
            recv(frame_rx) -> message => {
                let Ok(frame) = message else { break };
                let Some(recording) = active.as_mut() else { continue };
                match recording.encoder.write_rgb24(&frame) {
                    Ok(()) => {
                        recording.encoded_frames += 1;
                        shared
                            .encoded_frames
                            .store(recording.encoded_frames, Ordering::Relaxed);
                    }
                    Err(error) => {
                        // 写帧出错：尽力收尾保留已编码内容，状态置为错误。
                        shared.recording.store(false, Ordering::Relaxed);
                        let recording = active.take().expect("活动录制必须存在");
                        let _ = finish_active(
                            recording,
                            &status,
                            &dropped_frames,
                            Some(error.to_string()),
                        );
                    }
                }
            }
            recv(command_rx) -> message => {
                let Ok(command) = message else { break };
                match command {
                    EncoderCommand::Start { config, response } => {
                        if active.is_some() {
                            let _ = response.send(Err("已经在录制中".into()));
                            continue;
                        }
                        let path = config.output.clone();
                        match FfmpegEncoder::new(config) {
                            Ok(encoder) => {
                                shared.encoded_frames.store(0, Ordering::Relaxed);
                                active = Some(ActiveEncoder {
                                    encoder,
                                    path: path.clone(),
                                    started_at: Instant::now(),
                                    encoded_frames: 0,
                                    dropped_at_start: dropped_frames.load(Ordering::Relaxed),
                                });
                                // 置标志后 worker 才开始送帧，此前的帧不属于本次录制。
                                shared.recording.store(true, Ordering::Relaxed);
                                if let Ok(mut current) = status.write() {
                                    current.state = CameraState::Recording;
                                    current.encoded_frames = 0;
                                    current.output_path = Some(path.clone());
                                    current.last_error = None;
                                }
                                let _ = response.send(Ok(RecordingResult::started(path)));
                            }
                            Err(error) => {
                                let message = format!("启动 FFmpeg 失败：{error}");
                                if let Ok(mut current) = status.write() {
                                    current.set_error(message.clone());
                                }
                                let _ = response.send(Err(message));
                            }
                        }
                    }
                    EncoderCommand::Stop { response } => {
                        let Some(mut recording) = active.take() else {
                            let _ = response.send(Err("当前没有正在进行的录制".into()));
                            continue;
                        };
                        // 先清标志让 worker 停止送帧，再把已入队的帧写完收尾。
                        shared.recording.store(false, Ordering::Relaxed);
                        if let Ok(mut current) = status.write() {
                            current.state = CameraState::Stopping;
                        }
                        let mut drain_error = None;
                        while let Ok(frame) = frame_rx.try_recv() {
                            if drain_error.is_some() {
                                continue;
                            }
                            match recording.encoder.write_rgb24(&frame) {
                                Ok(()) => recording.encoded_frames += 1,
                                Err(error) => drain_error = Some(error.to_string()),
                            }
                        }
                        let _ = response.send(finish_active(
                            recording,
                            &status,
                            &dropped_frames,
                            drain_error,
                        ));
                    }
                }
            }
        }
    }
    // worker 或会话退出：尽力收尾未完成的录制。
    if let Some(recording) = active.take() {
        shared.recording.store(false, Ordering::Relaxed);
        let _ = finish_active(recording, &status, &dropped_frames, None);
    }
}

fn finish_active(
    recording: ActiveEncoder,
    status: &SharedStatus,
    dropped_frames: &AtomicU64,
    write_error: Option<String>,
) -> Result<RecordingResult, String> {
    let dropped = dropped_frames.load(Ordering::Relaxed);
    let finish_result = Box::new(recording.encoder)
        .finish()
        .map_err(|error| format!("完成 MP4 封装失败：{error}"));
    let outcome = match (write_error, finish_result) {
        (Some(error), _) => Err(error),
        (None, Err(error)) => Err(error),
        (None, Ok(())) => Ok(()),
    };
    let result = RecordingResult {
        path: recording.path,
        encoded_frames: recording.encoded_frames,
        dropped_frames: dropped.saturating_sub(recording.dropped_at_start),
        duration_ms: recording.started_at.elapsed().as_millis() as u64,
    };
    if let Ok(mut current) = status.write() {
        current.encoded_frames = result.encoded_frames;
        current.dropped_frames = dropped;
        current.output_path = Some(result.path.clone());
        match &outcome {
            Ok(()) => {
                current.state = CameraState::Capturing;
                current.last_error = None;
            }
            Err(error) => current.set_error(error.clone()),
        }
    }
    outcome.map(|()| result)
}

fn set_frame_error(status: &SharedStatus, recording: bool, error: String) {
    if let Ok(mut current) = status.write() {
        if recording {
            current.last_error = Some(error);
        } else {
            current.set_error(error);
        }
    }
}

/// 实时预览是后端绘制的 JPEG：OBB 必须在这里按四角点画多边形，
/// 普通 Detect/Pose 才回退为轴对齐矩形。
fn draw_detection_outline(preview: &mut RgbImage, detection: &BarcodeDetection, scale: f32) {
    if detection.width < 1.0 || detection.height < 1.0 {
        return;
    }
    let color = Rgb([255, 59, 48]);
    if let Some(corners) = detection.corners {
        let points = corners.map(|point| Point::new(point[0] * scale, point[1] * scale));
        draw_hollow_polygon_mut(preview, &points, color);
    } else {
        draw_hollow_rect_mut(
            preview,
            Rect::at(
                (detection.x * scale).round() as i32,
                (detection.y * scale).round() as i32,
            )
            .of_size(
                ((detection.width * scale).round() as u32).max(1),
                ((detection.height * scale).round() as u32).max(1),
            ),
            color,
        );
    }
}

fn emit_preview(
    app: &AppHandle,
    rgb: &[u8],
    width: u32,
    height: u32,
    detections: &[BarcodeDetection],
) {
    let scale = if width > PREVIEW_MAX_WIDTH {
        PREVIEW_MAX_WIDTH as f32 / width as f32
    } else {
        1.0
    };
    let preview_width = ((width as f32 * scale).round() as u32).max(1);
    let preview_height = ((height as f32 * scale).round() as u32).max(1);
    // image::imageops::resize 的 Triangle 采样在 1080p→640x360 下约 78ms，
    // swscale 的 SIMD 路径约 1-2ms，周期性预览不应占满帧预算。
    let mut preview = if scale < 1.0 {
        match downscale_rgb24(rgb, width, height, preview_width, preview_height) {
            Ok(image) => image,
            Err(error) => {
                eprintln!("缩放摄像头预览失败：{error}");
                return;
            }
        }
    } else {
        RgbImage::from_raw(width, height, rgb.to_vec()).expect("RGB 预览缓冲区大小必须匹配分辨率")
    };
    for detection in detections {
        draw_detection_outline(&mut preview, detection, scale);
    }
    let mut jpeg = Vec::with_capacity(preview_width as usize * preview_height as usize / 2);
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 72);
    if let Err(error) = encoder.encode(
        preview.as_raw(),
        preview_width,
        preview_height,
        image::ExtendedColorType::Rgb8,
    ) {
        eprintln!("生成摄像头预览失败：{error}");
        return;
    }
    let event = PreviewEvent {
        jpeg_base64: BASE64.encode(jpeg),
        width: preview_width,
        height: preview_height,
        captured_at_ms: now_millis().unwrap_or_default(),
    };
    if let Err(error) = app.emit("camera-preview", event) {
        eprintln!("发送摄像头预览失败：{error}");
    }
}

/// swscale 的 SIMD 缩放：1080p→640x360 约 1-2ms，替代 image::imageops::resize（约 78ms）。
fn downscale_rgb24(
    rgb: &[u8],
    width: u32,
    height: u32,
    preview_width: u32,
    preview_height: u32,
) -> Result<RgbImage, ffmpeg_next::Error> {
    let mut scaler = ScalingContext::get(
        Pixel::RGB24,
        width,
        height,
        Pixel::RGB24,
        preview_width,
        preview_height,
        ScalingFlags::BILINEAR,
    )?;

    let mut input = frame::Video::new(Pixel::RGB24, width, height);
    let row_len = width as usize * 3;
    let input_stride = input.stride(0);
    copy_rows(
        rgb,
        row_len,
        input.data_mut(0),
        input_stride,
        row_len,
        height as usize,
    );

    let mut output = frame::Video::new(Pixel::RGB24, preview_width, preview_height);
    scaler.run(&input, &mut output)?;

    let preview_row_len = preview_width as usize * 3;
    let mut scaled = vec![0; preview_row_len * preview_height as usize];
    copy_rows(
        output.data(0),
        output.stride(0),
        &mut scaled,
        preview_row_len,
        preview_row_len,
        preview_height as usize,
    );
    Ok(RgbImage::from_raw(preview_width, preview_height, scaled)
        .expect("缩放后的 RGB 缓冲区大小必须匹配预览分辨率"))
}

#[allow(clippy::too_many_arguments)]
fn copy_rows(
    source: &[u8],
    source_stride: usize,
    dest: &mut [u8],
    dest_stride: usize,
    row_len: usize,
    rows: usize,
) {
    for y in 0..rows {
        dest[y * dest_stride..y * dest_stride + row_len]
            .copy_from_slice(&source[y * source_stride..y * source_stride + row_len]);
    }
}

fn effective_fps(selected: Option<u32>, reported: u32, requested: u32) -> u32 {
    selected.filter(|fps| *fps > 0).unwrap_or_else(|| {
        if reported > 1 {
            reported
        } else {
            requested.max(1)
        }
    })
}

fn recording_file_name(timestamp_ms: u64) -> String {
    format!("recording-{timestamp_ms}.mp4")
}

fn now_millis() -> Result<u64, String> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("系统时间无效：{error}"))?;
    Ok(duration.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_draws_obb_as_polygon() {
        let detection = BarcodeDetection::from_corners(
            [[50.0, 80.0], [80.0, 50.0], [50.0, 20.0], [20.0, 50.0]],
            0.9,
            0,
            "barcode".into(),
            100,
            100,
        );
        let mut preview = RgbImage::from_pixel(50, 50, Rgb([255, 255, 255]));
        draw_detection_outline(&mut preview, &detection, 0.5);

        assert_eq!(preview.get_pixel(25, 10).0, [255, 59, 48]);
        assert_eq!(preview.get_pixel(10, 10).0, [255, 255, 255]);
        assert_eq!(preview.get_pixel(25, 25).0, [255, 255, 255]);
    }

    #[test]
    fn bench_nv12_decode_and_preview_cost() {
        use nokhwa::Buffer;
        use nokhwa::utils::{FrameFormat, Resolution};

        let (width, height) = (1920u32, 1080u32);
        let mut nv12 = vec![0u8; (width * height * 3 / 2) as usize];
        for (index, byte) in nv12[..(width * height) as usize].iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        nv12[(width * height) as usize..].fill(128);

        let buffer = Buffer::new(Resolution::new(width, height), &nv12, FrameFormat::NV12);
        let mut rgb = vec![0u8; (width * height * 3) as usize];
        let rounds = 5u32;
        let mut decode_total = Duration::ZERO;
        for _ in 0..rounds {
            let started = Instant::now();
            buffer
                .decode_image_to_buffer::<RgbFormat>(&mut rgb)
                .unwrap();
            decode_total += started.elapsed();
        }
        eprintln!("nv12->rgb 1080p 平均: {:?}", decode_total / rounds);

        let started = Instant::now();
        let preview = downscale_rgb24(&rgb, width, height, 640, 360).unwrap();
        eprintln!("swscale 1080p->640x360: {:?}", started.elapsed());

        let started = Instant::now();
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 72);
        encoder
            .encode(preview.as_raw(), 640, 360, image::ExtendedColorType::Rgb8)
            .unwrap();
        eprintln!("jpeg 640x360: {:?}", started.elapsed());
    }

    #[test]
    fn recording_name_is_mp4_and_contains_timestamp() {
        assert_eq!(recording_file_name(1234), "recording-1234.mp4");
    }

    #[test]
    fn uses_native_format_fps_instead_of_mediafoundation_denominator() {
        assert_eq!(effective_fps(Some(30), 1, 60), 30);
        assert_eq!(effective_fps(None, 1, 30), 30);
        assert_eq!(effective_fps(None, 25, 30), 25);
    }

    #[test]
    fn queue_is_bounded() {
        assert_eq!(FRAME_QUEUE_SIZE, 4);
    }
}
