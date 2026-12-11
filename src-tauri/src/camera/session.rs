use super::device;
use super::types::{CameraState, CameraStatus, OpenCameraRequest, PreviewEvent, RecordingResult};
use crate::monitor::{
    BarcodeDetection, MonitorRequest, MonitorStatus, MonitorWorker, SharedMonitorStatus,
};
use crate::video::{EncoderConfig, FfmpegEncoder, VideoEncoder};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use imageproc::drawing::draw_hollow_rect_mut;
use imageproc::rect::Rect;
use nokhwa::Buffer;
use nokhwa::CallbackCamera;
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::CameraIndex;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter};

const FRAME_QUEUE_SIZE: usize = 4;
const PREVIEW_INTERVAL: Duration = Duration::from_millis(125);

type SharedStatus = Arc<RwLock<CameraStatus>>;
type CommandResponse = Sender<Result<RecordingResult, String>>;

enum ControlCommand {
    StartRecording {
        config: EncoderConfig,
        response: CommandResponse,
    },
    StopRecording {
        response: CommandResponse,
    },
    StartMonitoring {
        request: MonitorRequest,
        response: Sender<Result<MonitorStatus, String>>,
    },
    StopMonitoring {
        response: Sender<Result<(), String>>,
    },
    Shutdown,
}

struct ActiveRecording {
    encoder: Option<Box<dyn VideoEncoder>>,
    path: PathBuf,
    started_at: Instant,
    encoded_frames: u64,
    dropped_at_start: u64,
}

pub struct CameraSession {
    camera: CallbackCamera,
    control_tx: Sender<ControlCommand>,
    worker: Option<JoinHandle<()>>,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    width: u32,
    height: u32,
    fps: u32,
}

impl CameraSession {
    pub fn open(
        app: AppHandle,
        request: &OpenCameraRequest,
        status: SharedStatus,
    ) -> Result<Self, String> {
        request.validate()?;

        let (frame_tx, frame_rx) = bounded::<Buffer>(FRAME_QUEUE_SIZE);
        let (control_tx, control_rx) = bounded::<ControlCommand>(16);
        let dropped_frames = Arc::new(AtomicU64::new(0));
        let callback_dropped = Arc::clone(&dropped_frames);
        let callback_tx = frame_tx.clone();
        let (requested_format, selected_format) = device::requested_format(request);

        let mut camera = CallbackCamera::new(
            CameraIndex::Index(request.index),
            requested_format,
            move |buffer| {
                if callback_tx.try_send(buffer).is_err() {
                    callback_dropped.fetch_add(1, Ordering::Relaxed);
                }
            },
        )
        .map_err(|error| format!("打开摄像头 {} 失败：{error}", request.index))?;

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
        let device_name = camera.info().human_name();

        {
            let mut current = status.write().map_err(|_| "状态锁已损坏")?;
            *current = CameraStatus::default();
            current.state = CameraState::Capturing;
            current.device_name = Some(device_name);
            current.width = Some(width);
            current.height = Some(height);
            current.fps = Some(fps);
        }

        let monitor_status = Arc::new(RwLock::new(MonitorStatus::default()));
        let worker_status = Arc::clone(&status);
        let worker_monitor_status = Arc::clone(&monitor_status);
        let worker_dropped = Arc::clone(&dropped_frames);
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
                );
            })
            .map_err(|error| format!("启动摄像头处理线程失败：{error}"))?;

        if let Err(error) = camera.open_stream() {
            let _ = control_tx.send(ControlCommand::Shutdown);
            let _ = worker.join();
            return Err(format!("启动摄像头采集失败：{error}"));
        }

        Ok(Self {
            camera,
            control_tx,
            worker: Some(worker),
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
        self.control_tx
            .send(ControlCommand::StartRecording { config, response })
            .map_err(|_| "摄像头处理线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "启动录制时处理线程异常退出".to_string())?
    }

    pub fn stop_recording(&self) -> Result<RecordingResult, String> {
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::StopRecording { response })
            .map_err(|_| "摄像头处理线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "停止录制时处理线程异常退出".to_string())?
    }

    pub fn start_monitoring(&self, request: MonitorRequest) -> Result<MonitorStatus, String> {
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::StartMonitoring { request, response })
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
        if let Err(error) = self.camera.stop_stream() {
            eprintln!("停止摄像头采集失败：{error}");
        }
        let _ = self.control_tx.send(ControlCommand::Shutdown);
        if let Some(worker) = self.worker.take() {
            if worker.join().is_err() {
                eprintln!("摄像头处理线程异常退出");
            }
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

    pub fn start_monitoring(&self, request: MonitorRequest) -> Result<MonitorStatus, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .start_monitoring(request)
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
    frame_rx: Receiver<Buffer>,
    control_rx: Receiver<ControlCommand>,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    width: u32,
    height: u32,
) {
    let mut active: Option<ActiveRecording> = None;
    let mut monitor: Option<MonitorWorker> = None;
    // nokhwa 的 NV12/YUYV 解码器检查 slice 长度，而不是 Vec 容量。
    let mut rgb = vec![0; width as usize * height as usize * 3];
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;

    'worker: loop {
        while let Ok(command) = control_rx.try_recv() {
            if handle_control(
                command,
                &mut active,
                &mut monitor,
                &status,
                &monitor_status,
                &dropped_frames,
            ) {
                break 'worker;
            }
        }

        match frame_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(buffer) => {
                if let Err(error) = buffer.decode_image_to_buffer::<RgbFormat>(&mut rgb) {
                    set_frame_error(
                        &status,
                        active.is_some(),
                        format!("解码摄像头帧失败：{error}"),
                    );
                    continue;
                }

                let dropped = dropped_frames.load(Ordering::Relaxed);
                if let Ok(mut current) = status.write() {
                    current.captured_frames += 1;
                    current.dropped_frames = dropped;
                }

                if let Some(worker) = monitor.as_ref() {
                    worker.submit(width, height, &rgb);
                }

                if last_preview.elapsed() >= PREVIEW_INTERVAL {
                    let detections = monitor_status
                        .read()
                        .map(|current| current.detections.clone())
                        .unwrap_or_default();
                    emit_preview(&app, &rgb, width, height, &detections);
                    last_preview = Instant::now();
                }

                let mut encoding_error = None;
                if let Some(recording) = active.as_mut() {
                    let result = recording
                        .encoder
                        .as_mut()
                        .expect("活动录制必须有编码器")
                        .write_rgb24(&rgb);
                    match result {
                        Ok(()) => {
                            recording.encoded_frames += 1;
                            if let Ok(mut current) = status.write() {
                                current.encoded_frames = recording.encoded_frames;
                            }
                        }
                        Err(error) => encoding_error = Some(error.to_string()),
                    }
                }

                if let Some(error) = encoding_error {
                    if let Some(recording) = active.take() {
                        let _ = finish_recording(recording, &status, dropped);
                    }
                    set_frame_error(&status, false, format!("写入 FFmpeg 失败：{error}"));
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    if let Some(recording) = active.take() {
        let dropped = dropped_frames.load(Ordering::Relaxed);
        let _ = finish_recording(recording, &status, dropped);
    }
}

fn handle_control(
    command: ControlCommand,
    active: &mut Option<ActiveRecording>,
    monitor: &mut Option<MonitorWorker>,
    status: &SharedStatus,
    monitor_status: &SharedMonitorStatus,
    dropped_frames: &AtomicU64,
) -> bool {
    match command {
        ControlCommand::StartRecording { config, response } => {
            if active.is_some() {
                let _ = response.send(Err("已经在录制中".into()));
                return false;
            }
            let path = config.output.clone();
            match FfmpegEncoder::new(config) {
                Ok(encoder) => {
                    let dropped = dropped_frames.load(Ordering::Relaxed);
                    *active = Some(ActiveRecording {
                        encoder: Some(Box::new(encoder)),
                        path: path.clone(),
                        started_at: Instant::now(),
                        encoded_frames: 0,
                        dropped_at_start: dropped,
                    });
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
                    set_frame_error(status, false, message.clone());
                    let _ = response.send(Err(message));
                }
            }
            false
        }
        ControlCommand::StopRecording { response } => {
            let Some(recording) = active.take() else {
                let _ = response.send(Err("当前没有正在进行的录制".into()));
                return false;
            };
            if let Ok(mut current) = status.write() {
                current.state = CameraState::Stopping;
            }
            let dropped = dropped_frames.load(Ordering::Relaxed);
            let _ = response.send(finish_recording(recording, status, dropped));
            false
        }
        ControlCommand::StartMonitoring { request, response } => {
            if monitor.is_some() {
                let _ = response.send(Err("条码监听已经在运行".into()));
                return false;
            }
            match MonitorWorker::start(request, Arc::clone(monitor_status)) {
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

fn finish_recording(
    mut recording: ActiveRecording,
    status: &SharedStatus,
    dropped_frames: u64,
) -> Result<RecordingResult, String> {
    let finish_result = recording
        .encoder
        .take()
        .expect("活动录制必须有编码器")
        .finish()
        .map_err(|error| format!("完成 MP4 封装失败：{error}"));
    let result = RecordingResult {
        path: recording.path,
        encoded_frames: recording.encoded_frames,
        dropped_frames: dropped_frames.saturating_sub(recording.dropped_at_start),
        duration_ms: recording.started_at.elapsed().as_millis() as u64,
    };

    if let Ok(mut current) = status.write() {
        current.encoded_frames = result.encoded_frames;
        current.dropped_frames = dropped_frames;
        current.output_path = Some(result.path.clone());
        match &finish_result {
            Ok(()) => {
                current.state = CameraState::Capturing;
                current.last_error = None;
            }
            Err(error) => current.set_error(error.clone()),
        }
    }
    finish_result.map(|()| result)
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

fn emit_preview(
    app: &AppHandle,
    rgb: &[u8],
    width: u32,
    height: u32,
    detections: &[BarcodeDetection],
) {
    let mut jpeg = Vec::with_capacity(rgb.len() / 4);
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 72);
    let mut preview =
        RgbImage::from_raw(width, height, rgb.to_vec()).expect("RGB 预览缓冲区大小必须匹配分辨率");
    for detection in detections {
        if detection.width < 1.0 || detection.height < 1.0 {
            continue;
        }
        draw_hollow_rect_mut(
            &mut preview,
            Rect::at(detection.x.round() as i32, detection.y.round() as i32).of_size(
                detection.width.round() as u32,
                detection.height.round() as u32,
            ),
            Rgb([255, 59, 48]),
        );
    }
    if let Err(error) = encoder.encode(
        preview.into_raw().as_slice(),
        width,
        height,
        image::ExtendedColorType::Rgb8,
    ) {
        eprintln!("生成摄像头预览失败：{error}");
        return;
    }
    let event = PreviewEvent {
        jpeg_base64: BASE64.encode(jpeg),
        width,
        height,
        captured_at_ms: now_millis().unwrap_or_default(),
    };
    if let Err(error) = app.emit("camera-preview", event) {
        eprintln!("发送摄像头预览失败：{error}");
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
