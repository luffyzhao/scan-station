//! 单通道摄像头会话：A 只接监听，B 只接录制；两路各自解码、预览和释放资源。

use super::monitor_worker::{MonitorWorker, SharedMonitorStatus, UploadContext};
use super::preview::publish_preview;
use super::preview_stream::PreviewHub;
use super::recorder::{
    ENCODER_QUEUE_SIZE, EncoderCommand, EncoderFrame, RecordingShared, now_millis,
    recording_directory_name, run_resident_encoder,
};
use crate::data::camera_device as device;
use crate::data::camera_types::{
    CameraConnectionEvent, CameraRole, CameraSource, CameraState, CameraStatus, OpenCameraRequest,
    RecordingResult,
};
use crate::data::encoder::{DEFAULT_SEGMENT_DURATION, EncoderConfig};
use crate::data::frame::SourceFrame;
use crate::data::model_pool::SharedYoloModel;
use crate::data::monitor_types::{MonitorRequest, MonitorStatus};
use crate::data::rtsp::{MAX_RECONNECT_ATTEMPTS, RtspSession};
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
/// 1 FPS 也是合法配置，阈值需留出多帧余量；网络读超时同为 5 秒。
const DISCONNECT_TIMEOUT: Duration = Duration::from_secs(5);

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
    /// worker 单线程确认门控变化；停送确认后编码器才 drain，防止末尾帧串段。
    SetRecordingGate {
        enabled: bool,
        response: Sender<Result<(), String>>,
    },
    Shutdown,
}

enum CaptureSource {
    Native(CallbackCamera),
    Network(RtspSession),
}

impl CaptureSource {
    fn shutdown(&mut self) {
        match self {
            Self::Native(camera) => {
                if let Err(error) = camera.stop_stream() {
                    tracing::error!("停止摄像头采集失败：{error}");
                }
            }
            Self::Network(session) => session.shutdown(),
        }
    }
}

struct OpenedSource {
    source: CaptureSource,
    width: u32,
    height: u32,
    fps: u32,
    label: String,
}

pub struct CameraSession {
    channel_id: String,
    role: CameraRole,
    source: CaptureSource,
    request: OpenCameraRequest,
    control_tx: Sender<ControlCommand>,
    worker: Option<JoinHandle<()>>,
    encoder_command_tx: Option<Sender<EncoderCommand>>,
    encoder_thread: Option<JoinHandle<()>>,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    width: u32,
    height: u32,
    fps: u32,
    upload_source: &'static str,
}

fn open_source(
    channel_id: &str,
    request: &OpenCameraRequest,
    frame_tx: &Sender<SourceFrame>,
    dropped: &Arc<AtomicU64>,
    disconnect_tx: &Sender<()>,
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
                .map_err(|error| format!("{}打开失败：设备 {index}：{error}", channel_id))?;

            let format = camera
                .camera_format()
                .map_err(|error| format!("读取摄像头格式失败：{error}"))?;
            let width = format.resolution().width();
            let height = format.resolution().height();
            let fps = effective_fps(
                selected_format.map(|selected| selected.frame_rate()),
                format.frame_rate(),
                request.fps,
            );
            let label = camera.info().human_name();
            tracing::info!(
                "{}（设备 {index}）打开：{width}x{height} @ {fps}fps，像素格式 {:?}",
                channel_id,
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
            let session = RtspSession::open(
                url,
                request.rtsp_transport,
                frame_tx.clone(),
                Arc::clone(dropped),
                disconnect_tx.clone(),
            )?;
            let width = session.width();
            let height = session.height();
            let label = session.label().to_string();
            let fps = request.fps;
            tracing::info!(
                "{} 网络流出流：{width}x{height}，编码帧率参数 {fps}fps",
                channel_id
            );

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
        channel_id: String,
        role: CameraRole,
        request: &OpenCameraRequest,
        status: SharedStatus,
        monitor_status: SharedMonitorStatus,
        dropped_frames: Arc<AtomicU64>,
        preview_hub: PreviewHub,
    ) -> Result<Self, String> {
        request.validate()?;

        let upload_source = match &request.source {
            CameraSource::Device { .. } => "camera",
            CameraSource::Rtsp { .. } => "rtsp",
        };
        let (frame_tx, frame_rx) = bounded::<SourceFrame>(FRAME_QUEUE_SIZE);
        let (control_tx, control_rx) = bounded::<ControlCommand>(16);
        let (disconnect_tx, disconnect_rx) = bounded::<()>(1);
        dropped_frames.store(0, Ordering::Relaxed);

        let OpenedSource {
            mut source,
            width,
            height,
            fps,
            label,
        } = open_source(
            &channel_id,
            request,
            &frame_tx,
            &dropped_frames,
            &disconnect_tx,
        )?;

        {
            let mut current = status.write().map_err(|_| "状态锁已损坏")?;
            *current = CameraStatus::for_channel(channel_id.clone(), role);
            current.state = CameraState::Capturing;
            current.device_name = Some(label);
            current.width = Some(width);
            current.height = Some(height);
            current.fps = Some(fps);
        }

        // 只有 recorder 角色创建常驻编码线程；监听通道不承担 H.264 开销。
        let mut encoder_command_tx = None;
        let mut encoder_thread = None;
        let mut encoder_frame_tx = None;
        let mut recording_shared = None;
        if role == CameraRole::Recorder {
            let (frame_tx, frame_rx) = bounded::<EncoderFrame>(ENCODER_QUEUE_SIZE);
            let (command_tx, command_rx) = bounded::<EncoderCommand>(4);
            let shared = Arc::new(RecordingShared::default());
            let encoder_shared = Arc::clone(&shared);
            let encoder_status = Arc::clone(&status);
            let encoder_dropped = Arc::clone(&dropped_frames);
            encoder_thread = Some(
                thread::Builder::new()
                    .name(format!("video-encoder-{channel_id}"))
                    .spawn(move || {
                        run_resident_encoder(
                            frame_rx,
                            command_rx,
                            encoder_shared,
                            encoder_status,
                            encoder_dropped,
                        );
                    })
                    .map_err(|error| format!("启动编码线程失败：{error}"))?,
            );
            encoder_command_tx = Some(command_tx);
            encoder_frame_tx = Some(frame_tx);
            recording_shared = Some(shared);
        }

        let worker_status = Arc::clone(&status);
        let worker_monitor_status = Arc::clone(&monitor_status);
        let worker_dropped = Arc::clone(&dropped_frames);
        let network_source = matches!(&source, CaptureSource::Network(_));
        let worker_name = format!("camera-pipeline-{channel_id}");
        let worker_channel_id = channel_id.clone();
        let worker = thread::Builder::new()
            .name(worker_name)
            .spawn(move || {
                run_worker(
                    app,
                    worker_channel_id,
                    role,
                    frame_rx,
                    control_rx,
                    disconnect_rx,
                    worker_status,
                    worker_monitor_status,
                    worker_dropped,
                    network_source,
                    width,
                    height,
                    encoder_frame_tx,
                    recording_shared,
                    preview_hub,
                );
            })
            .map_err(|error| format!("启动摄像头处理线程失败：{error}"))?;

        if let CaptureSource::Native(camera) = &mut source
            && let Err(error) = camera.open_stream()
        {
            let _ = control_tx.send(ControlCommand::Shutdown);
            let _ = worker.join();
            return Err(format!("通道 {channel_id} 启动采集失败：{error}"));
        }

        Ok(Self {
            channel_id,
            role,
            source,
            request: request.clone(),
            control_tx,
            worker: Some(worker),
            encoder_command_tx,
            encoder_thread,
            status,
            monitor_status,
            dropped_frames,
            width,
            height,
            fps,
            upload_source,
        })
    }

    fn set_recording_gate(&self, enabled: bool) -> Result<(), String> {
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::SetRecordingGate { enabled, response })
            .map_err(|_| "摄像头处理线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "切换录制送帧门控时处理线程异常退出".to_string())?
    }

    pub fn start_recording(&self, output_dir: &Path) -> Result<RecordingResult, String> {
        if self.role != CameraRole::Recorder {
            return Err(format!("通道 {} 不是录制通道", self.channel_id));
        }
        let path = output_dir.join(recording_directory_name(&self.channel_id, now_millis()?));
        let config = EncoderConfig {
            width: self.width,
            height: self.height,
            fps: self.fps,
            output_dir: path,
            segment_duration: DEFAULT_SEGMENT_DURATION,
        };
        let (response, result) = bounded(1);
        self.encoder_command_tx
            .as_ref()
            .ok_or_else(|| format!("通道 {} 编码器未就绪", self.channel_id))?
            .send(EncoderCommand::Start { config, response })
            .map_err(|_| "编码线程已停止".to_string())?;
        let started = result
            .recv()
            .map_err(|_| "启动录制时编码线程异常退出".to_string())??;
        // 编码器已就绪才允许 worker 送帧；此前的帧不属于本轮录制。
        if let Err(error) = self.set_recording_gate(true) {
            let _ = self.stop_recording();
            return Err(error);
        }
        Ok(started)
    }

    pub fn stop_recording(&self) -> Result<RecordingResult, String> {
        if self.role != CameraRole::Recorder {
            return Err(format!("通道 {} 不是录制通道", self.channel_id));
        }
        // 先等 worker 处理完当前帧并确认停送，再让编码器 drain。
        if let Err(error) = self.set_recording_gate(false) {
            tracing::error!("{}停止送帧确认失败：{error}", self.channel_id);
        }
        let (response, result) = bounded(1);
        self.encoder_command_tx
            .as_ref()
            .ok_or_else(|| format!("通道 {} 编码器未就绪", self.channel_id))?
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
        if self.role != CameraRole::Monitor {
            return Err(format!("通道 {} 不是监听通道", self.channel_id));
        }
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
        if self.role != CameraRole::Monitor {
            return Err(format!("通道 {} 不是监听通道", self.channel_id));
        }
        let (response, result) = bounded(1);
        self.control_tx
            .send(ControlCommand::StopMonitoring { response })
            .map_err(|_| "摄像头处理线程已停止".to_string())?;
        result
            .recv()
            .map_err(|_| "停止监听时处理线程异常退出".to_string())?
    }

    pub fn request(&self) -> &OpenCameraRequest {
        &self.request
    }

    pub fn status(&self) -> CameraStatus {
        let mut status = self
            .status
            .read()
            .map(|value| value.clone())
            .unwrap_or_else(|_| CameraStatus::for_channel(self.channel_id.clone(), self.role));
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
        self.source.shutdown();
        let _ = self.control_tx.send(ControlCommand::Shutdown);
        if let Some(worker) = self.worker.take()
            && worker.join().is_err()
        {
            tracing::error!("{}处理线程异常退出", self.channel_id);
        }
        if let Some(encoder) = self.encoder_thread.take()
            && encoder.join().is_err()
        {
            tracing::error!("{}编码线程异常退出", self.channel_id);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_worker(
    app: AppHandle,
    channel_id: String,
    role: CameraRole,
    frame_rx: Receiver<SourceFrame>,
    control_rx: Receiver<ControlCommand>,
    disconnect_rx: Receiver<()>,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    network_source: bool,
    width: u32,
    height: u32,
    encoder_frame_tx: Option<Sender<EncoderFrame>>,
    recording_shared: Option<Arc<RecordingShared>>,
    preview_hub: PreviewHub,
) {
    let mut monitor: Option<MonitorWorker> = None;
    let mut recording_gate = false;
    let mut rgb = vec![0; width as usize * height as usize * 3];
    let mut last_preview = Instant::now() - PREVIEW_INTERVAL;
    let mut last_frame = Instant::now();
    let mut disconnected = false;
    let mut diag_frames = 0u32;
    let mut diag_decode = Duration::ZERO;
    let mut diag_preview = Duration::ZERO;
    let mut diag_encode = Duration::ZERO;
    let mut diag_since = Instant::now();

    'worker: loop {
        while let Ok(command) = control_rx.try_recv() {
            if handle_control(command, &mut monitor, &monitor_status, &mut recording_gate) {
                break 'worker;
            }
        }

        // 网络读取线程在打印重连日志的同一过渡点发信号，最多等待一个 50ms 收帧周期。
        while disconnect_rx.try_recv().is_ok() {
            disconnected = true;
            // 断连信号之前的队列帧属于旧连接，不能拿它们误判恢复或刷新预览。
            // 若重连极快，最多舍弃新连接的首批帧，下一张有效帧仍会立即恢复。
            while frame_rx.try_recv().is_ok() {}
            if update_connection(
                &app,
                &channel_id,
                &status,
                &preview_hub,
                network_source,
                true,
            ) {
                tracing::info!("{channel_id} 断连状态已即时通知前端");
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
                    SourceFrame::Network(network) => {
                        Ok((network.width, network.height, network.data.as_ref()))
                    }
                };
                diag_decode += decode_started.elapsed();
                let is_recording = recording_gate
                    && recording_shared
                        .as_ref()
                        .is_some_and(|shared| shared.recording.load(Ordering::Relaxed));
                let (frame_width, frame_height, pixels) = match decoded {
                    Ok(value) => value,
                    Err(error) => {
                        set_frame_error(&status, is_recording, error);
                        continue;
                    }
                };

                last_frame = Instant::now();
                if disconnected {
                    disconnected = false;
                    if update_connection(
                        &app,
                        &channel_id,
                        &status,
                        &preview_hub,
                        network_source,
                        false,
                    ) {
                        // 恢复帧必须立即发布，前端也会通过连接事件刷新 MJPEG URL。
                        last_preview = Instant::now() - PREVIEW_INTERVAL;
                        tracing::info!("{channel_id} 已恢复接收画面并通知前端");
                    }
                }

                let captured_at = Instant::now();
                let dropped = dropped_frames.load(Ordering::Relaxed);
                if let Ok(mut current) = status.write() {
                    current.captured_frames += 1;
                    current.dropped_frames = dropped;
                    current.encoded_frames = recording_shared
                        .as_ref()
                        .map(|shared| shared.encoded_frames.load(Ordering::Relaxed))
                        .unwrap_or(0);
                }

                if let Some(worker) = monitor.as_ref() {
                    worker.submit(frame_width, frame_height, pixels);
                }

                if last_preview.elapsed() >= PREVIEW_INTERVAL {
                    let preview_started = Instant::now();
                    publish_preview(
                        &preview_hub,
                        &app,
                        &channel_id,
                        pixels,
                        frame_width,
                        frame_height,
                    );
                    if role == CameraRole::Monitor {
                        let detections = monitor_status
                            .read()
                            .map(|current| current.detections.clone())
                            .unwrap_or_default();
                        if let Err(error) = app.emit("camera-detections", detections) {
                            tracing::error!("发送检测框事件失败：{error}");
                        }
                    }
                    diag_preview += preview_started.elapsed();
                    last_preview = Instant::now();
                }

                let encode_started = Instant::now();
                if is_recording
                    && let Some(encoder_tx) = encoder_frame_tx.as_ref()
                    && encoder_tx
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
                    tracing::debug!(
                        "{} pipeline：{} 帧，平均 decode {:?}，窗口 preview {:?} / encode {:?}，累计丢弃 {}",
                        channel_id,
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
            Err(RecvTimeoutError::Timeout) => {
                if !disconnected && last_frame.elapsed() >= DISCONNECT_TIMEOUT {
                    disconnected = true;
                    if update_connection(
                        &app,
                        &channel_id,
                        &status,
                        &preview_hub,
                        network_source,
                        true,
                    ) {
                        tracing::warn!("{channel_id} 超过 {DISCONNECT_TIMEOUT:?} 未收到画面");
                    }
                }
            }
            Err(RecvTimeoutError::Disconnected) => {
                if network_source {
                    // 读取线程只在自动重连耗尽或异常退出时关闭帧通道。
                    // 即使 disconnected 早已为 true，也要覆盖“正在重连”文案并再次通知前端。
                    if let Ok(mut current) = status.write() {
                        current.disconnected = true;
                        current.last_error = Some(format!(
                            "连续 {MAX_RECONNECT_ATTEMPTS} 次自动重连均失败，已停止自动重连；请手动重新连接或关闭。"
                        ));
                    }
                    preview_hub.clear_channel(&channel_id);
                    emit_connection_update(&app, &channel_id, &status);
                } else {
                    update_connection(
                        &app,
                        &channel_id,
                        &status,
                        &preview_hub,
                        network_source,
                        true,
                    );
                }
                break;
            }
        }
    }
}

fn handle_control(
    command: ControlCommand,
    monitor: &mut Option<MonitorWorker>,
    monitor_status: &SharedMonitorStatus,
    recording_gate: &mut bool,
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
        ControlCommand::SetRecordingGate { enabled, response } => {
            *recording_gate = enabled;
            let _ = response.send(Ok(()));
            false
        }
        ControlCommand::Shutdown => {
            drop(monitor.take());
            true
        }
    }
}

fn set_disconnected(status: &SharedStatus, network_source: bool, disconnected: bool) -> bool {
    let Ok(mut current) = status.write() else {
        return false;
    };
    if current.disconnected == disconnected {
        return false;
    }
    current.disconnected = disconnected;
    current.last_error = disconnected.then(|| {
        if network_source {
            format!(
                "网络流连接中断，正在自动重连（最多 {MAX_RECONNECT_ATTEMPTS} 次）；也可手动重新连接或关闭。"
            )
        } else {
            format!(
                "超过 {} 秒未收到摄像头画面，设备可能已断开；请检查连接后重新连接或关闭。",
                DISCONNECT_TIMEOUT.as_secs()
            )
        }
    });
    true
}

/// 状态、预览帧槽和前端事件在同一过渡点更新；事件只携带轻量连接元数据。
fn update_connection(
    app: &AppHandle,
    channel_id: &str,
    status: &SharedStatus,
    preview_hub: &PreviewHub,
    network_source: bool,
    disconnected: bool,
) -> bool {
    if !set_disconnected(status, network_source, disconnected) {
        return false;
    }
    if disconnected {
        // 新 MJPEG 连接不能在恢复事件后先拿到断连前的缓存帧。
        preview_hub.clear_channel(channel_id);
    }
    emit_connection_update(app, channel_id, status);
    true
}

fn emit_connection_update(app: &AppHandle, channel_id: &str, status: &SharedStatus) {
    if let Ok(current) = status.read() {
        let event = CameraConnectionEvent {
            channel_id: channel_id.to_string(),
            disconnected: current.disconnected,
            last_error: current.last_error.clone(),
        };
        if let Err(error) = app.emit("camera-connection", event) {
            tracing::error!("发送摄像头连接状态事件失败：{error}");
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
        assert_eq!(effective_fps(None, 1, 60), 60);
        assert_eq!(effective_fps(None, 25, 30), 25);
    }

    #[test]
    fn recording_gate_changes_only_after_worker_acknowledgement() {
        let mut monitor = None;
        let monitor_status = SharedMonitorStatus::default();
        let mut gate = false;
        for enabled in [true, false] {
            let (response, result) = bounded(1);
            let shutdown = handle_control(
                ControlCommand::SetRecordingGate { enabled, response },
                &mut monitor,
                &monitor_status,
                &mut gate,
            );
            assert!(!shutdown);
            result.recv().unwrap().unwrap();
            assert_eq!(gate, enabled);
        }
    }

    #[test]
    fn disconnect_preserves_recording_and_recovers_connection_error() {
        let status = SharedStatus::default();
        status.write().unwrap().state = CameraState::Recording;

        set_disconnected(&status, false, true);
        {
            let current = status.read().unwrap();
            assert!(current.disconnected);
            assert_eq!(current.state, CameraState::Recording);
            assert!(current.last_error.as_deref().unwrap().contains("重新连接"));
        }

        set_disconnected(&status, false, false);
        let current = status.read().unwrap();
        assert!(!current.disconnected);
        assert_eq!(current.state, CameraState::Recording);
        assert_eq!(current.last_error, None);
    }

    #[test]
    fn network_disconnect_mentions_automatic_reconnect() {
        let status = SharedStatus::default();
        set_disconnected(&status, true, true);
        let current = status.read().unwrap();
        assert!(current.last_error.as_deref().unwrap().contains("自动重连"));
    }

    #[test]
    fn queue_is_bounded() {
        assert_eq!(FRAME_QUEUE_SIZE, 4);
    }
}
