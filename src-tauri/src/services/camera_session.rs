//! 摄像头会话：信号源打开 + 采集 worker 线程（解码/预览/送编码/送监听）。

use super::monitor_worker::{MonitorWorker, SharedMonitorStatus, UploadContext};
use super::preview::publish_preview;
use super::preview_stream::PreviewHub;
use super::recorder::{
    ENCODER_QUEUE_SIZE, EncoderCommand, EncoderFrame, RecordingShared, now_millis,
    recording_directory_name, run_resident_encoder,
};
use crate::data::camera_device as device;
use crate::data::camera_types::{
    CameraSource, CameraState, CameraStatus, OpenCameraRequest, RecordingResult,
};
use crate::data::encoder::{DEFAULT_SEGMENT_DURATION, EncoderConfig};
use crate::data::frame::SourceFrame;
use crate::data::model_pool::SharedYoloModel;
use crate::data::monitor_types::{MonitorRequest, MonitorStatus};
use crate::data::rtsp::RtspSession;
use crate::data::upload::UploadProducer;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use nokhwa::CallbackCamera;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::CameraIndex;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};

const FRAME_QUEUE_SIZE: usize = 4;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(200);

pub(crate) type SharedStatus = Arc<RwLock<CameraStatus>>;

enum ControlCommand {
    StartMonitoring {
        request: MonitorRequest,
        model: SharedYoloModel,
        upload: Option<UploadContext>,
        response: Sender<Result<MonitorStatus, String>>,
    },
    StopMonitoring {
        response: Sender<Result<(), String>>,
    },
    Shutdown,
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
    /// 上传候选的来源盖章：本机采集 = "camera"，网络流 = "rtsp"。
    upload_source: &'static str,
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
            let camera =
                CallbackCamera::new(CameraIndex::Index(index), requested_format, move |buffer| {
                    if callback_tx.try_send(SourceFrame::Native(buffer)).is_err() {
                        callback_dropped.fetch_add(1, Ordering::Relaxed);
                    }
                })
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
            // SDP 里的帧率不可靠，编码器帧率参数统一用请求里的帧率。
            let fps = request.fps;
            eprintln!("{label} 出流：{width}x{height}，编码帧率参数 {fps}fps");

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
        preview_hub: PreviewHub,
    ) -> Result<Self, String> {
        request.validate()?;

        let upload_source = match &request.source {
            CameraSource::Device { .. } => "camera",
            CameraSource::Rtsp { .. } => "rtsp",
        };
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
        let (encoder_frame_tx, encoder_frame_rx) = bounded::<EncoderFrame>(ENCODER_QUEUE_SIZE);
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
                    preview_hub,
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
            upload_source,
        })
    }

    pub fn start_recording(&self, output_dir: &Path) -> Result<RecordingResult, String> {
        let path = output_dir.join(recording_directory_name(now_millis()?));
        let config = EncoderConfig {
            width: self.width,
            height: self.height,
            fps: self.fps,
            output_dir: path,
            segment_duration: DEFAULT_SEGMENT_DURATION,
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
        upload: Option<UploadProducer>,
    ) -> Result<MonitorStatus, String> {
        // 候选事件的来源与设备名在会话层盖章；设备名取自打开时写入的状态。
        let upload = upload.map(|producer| UploadContext {
            producer,
            source: self.upload_source,
            device_name: self
                .status
                .read()
                .ok()
                .and_then(|status| status.device_name.clone()),
        });
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::StartMonitoring {
                request,
                model,
                upload,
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
    encoder_frame_tx: Sender<EncoderFrame>,
    recording_shared: Arc<RecordingShared>,
    preview_hub: PreviewHub,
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
                    SourceFrame::Network(network) => {
                        Ok((network.width, network.height, network.data.as_ref()))
                    }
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

                let captured_at = Instant::now();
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
                    publish_preview(&preview_hub, &app, pixels, frame_width, frame_height);
                    // 检测框走轻量 IPC 事件：数据小，200ms 一刷，前端 SVG 叠加层订阅。
                    let detections = monitor_status
                        .read()
                        .map(|current| current.detections.clone())
                        .unwrap_or_default();
                    if let Err(error) = app.emit("camera-detections", detections) {
                        eprintln!("发送检测框事件失败：{error}");
                    }
                    diag_preview += preview_started.elapsed();
                    last_preview = Instant::now();
                }

                // 录制中才把帧交给常驻编码线程：一份 6MB 拷贝 + try_send。
                // 队列满说明编码持续跟不上，计为丢弃；编码线程内的错误由它自行收尾上报。
                let encode_started = Instant::now();
                if recording_shared.recording.load(Ordering::Relaxed)
                    && encoder_frame_tx
                        .try_send(EncoderFrame {
                            data: Arc::from(pixels),
                            captured_at,
                        })
                        .is_err()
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
            upload,
            response,
        } => {
            if monitor.is_some() {
                let _ = response.send(Err("条码监听已经在运行".into()));
                return false;
            }
            match MonitorWorker::start(request, Arc::clone(monitor_status), model, upload) {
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

fn set_frame_error(status: &SharedStatus, recording: bool, error: String) {
    if let Ok(mut current) = status.write() {
        if recording {
            current.last_error = Some(error);
        } else {
            current.set_error(error);
        }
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

#[cfg(test)]
mod tests {
    use super::*;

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
