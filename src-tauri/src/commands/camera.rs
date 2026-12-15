//! 摄像头与录制命令。

use super::run_blocking;
use crate::data::camera_device::list_cameras as enumerate_cameras;
use crate::data::camera_types::{CameraDevice, CameraStatus, OpenCameraRequest, RecordingResult};
use crate::services::camera_manager::ManagedCamera;
use crate::services::preview_stream::PreviewHub;
use tauri::{AppHandle, State};

#[tauri::command]
pub async fn list_cameras() -> Result<Vec<CameraDevice>, String> {
    run_blocking(enumerate_cameras).await
}

/// 预览图像的 MJPEG 流地址：前端 `<img>` 直连，元数据走 `camera-preview` 事件。
#[tauri::command]
pub fn get_preview_stream_url(hub: State<'_, PreviewHub>) -> String {
    hub.url()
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
