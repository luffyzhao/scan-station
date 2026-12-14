use crate::camera::{self, CameraManager, CameraStatus, OpenCameraRequest, RecordingResult};
use crate::monitor::{ImageScanResult, MonitorRequest, MonitorStatus};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, State};

#[derive(Clone)]
pub struct ManagedCamera(pub Arc<Mutex<CameraManager>>);

impl ManagedCamera {
    pub fn new(manager: CameraManager) -> Self {
        Self(Arc::new(Mutex::new(manager)))
    }
}

async fn run_blocking<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| format!("摄像头任务执行失败：{error}"))?
}

#[tauri::command]
pub async fn list_cameras() -> Result<Vec<camera::CameraDevice>, String> {
    run_blocking(camera::list_cameras).await
}

#[tauri::command]
pub async fn open_camera(
    app: AppHandle,
    manager: State<'_, ManagedCamera>,
    request: OpenCameraRequest,
) -> Result<CameraStatus, String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let mut manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.open(app, request)
    })
    .await
}

#[tauri::command]
pub async fn close_camera(manager: State<'_, ManagedCamera>) -> Result<(), String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let mut manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.close()
    })
    .await
}

#[tauri::command]
pub async fn start_recording(manager: State<'_, ManagedCamera>) -> Result<RecordingResult, String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.start_recording()
    })
    .await
}

#[tauri::command]
pub async fn stop_recording(manager: State<'_, ManagedCamera>) -> Result<RecordingResult, String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.stop_recording()
    })
    .await
}

#[tauri::command]
pub async fn start_monitoring(
    manager: State<'_, ManagedCamera>,
    request: MonitorRequest,
) -> Result<MonitorStatus, String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.start_monitoring(request)
    })
    .await
}

#[tauri::command]
pub async fn stop_monitoring(manager: State<'_, ManagedCamera>) -> Result<(), String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.stop_monitoring()
    })
    .await
}

/// 上传图片一次性扫码：不依赖摄像头与监听线程，
/// 直接走 YOLO 全图检测 → ROI 解码流程并返回全部结果。
#[tauri::command]
pub async fn scan_image(
    request: MonitorRequest,
    image: Vec<u8>,
) -> Result<ImageScanResult, String> {
    run_blocking(move || crate::monitor::scan_still_image(&request, &image)).await
}

#[tauri::command]
pub async fn get_camera_status(manager: State<'_, ManagedCamera>) -> Result<CameraStatus, String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        Ok(manager.status())
    })
    .await
}
