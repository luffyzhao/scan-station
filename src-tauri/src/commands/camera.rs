//! 摄像头与录制命令：所有生命周期操作按 channelId 路由。

use super::run_blocking;
use crate::data::camera_device::list_cameras as enumerate_cameras;
use crate::data::camera_types::{
    CameraDevice, CameraRole, CameraStatus, OpenCameraRequest, RecordingResult, WorkbenchStatus,
};
use crate::data::config::AppConfig;
use crate::services::camera_manager::ManagedCamera;
use crate::services::preview_stream::PreviewHub;
use crate::services::upload_worker::ManagedUpload;
use tauri::{AppHandle, State};

#[tauri::command]
pub async fn list_cameras() -> Result<Vec<CameraDevice>, String> {
    run_blocking(enumerate_cameras).await
}

#[tauri::command]
pub fn get_preview_stream_url(
    hub: State<'_, PreviewHub>,
    channel_id: String,
) -> Result<String, String> {
    hub.url(&channel_id)
}

#[tauri::command]
pub async fn open_camera(
    app: AppHandle,
    manager: State<'_, ManagedCamera>,
    channel_id: String,
    request: OpenCameraRequest,
) -> Result<CameraStatus, String> {
    let manager = manager.0.clone();
    run_blocking(move || manager.open(app, &channel_id, request)).await
}

#[tauri::command]
pub async fn restart_camera(
    app: AppHandle,
    manager: State<'_, ManagedCamera>,
    channel_id: String,
) -> Result<CameraStatus, String> {
    let manager = manager.0.clone();
    run_blocking(move || manager.restart(app, &channel_id)).await
}

#[tauri::command]
pub async fn close_camera(
    manager: State<'_, ManagedCamera>,
    channel_id: String,
) -> Result<(), String> {
    let manager = manager.0.clone();
    run_blocking(move || manager.close(&channel_id)).await
}

#[tauri::command]
pub async fn add_recorder(
    app: AppHandle,
    manager: State<'_, ManagedCamera>,
) -> Result<String, String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        let channel_id = manager.add_recorder()?;
        if let Err(error) = AppConfig::update(&app, |config| {
            if !config.recorder_ids.contains(&channel_id) {
                config.recorder_ids.push(channel_id.clone());
            }
            Ok(())
        }) {
            let _ = manager.remove_recorder(&channel_id);
            return Err(format!("保存新增录制源失败：{error}"));
        }
        Ok(channel_id)
    })
    .await
}

#[tauri::command]
pub async fn remove_recorder(
    app: AppHandle,
    manager: State<'_, ManagedCamera>,
    channel_id: String,
) -> Result<(), String> {
    let manager = manager.0.clone();
    run_blocking(move || {
        manager.remove_recorder(&channel_id)?;
        if let Err(error) = AppConfig::update(&app, |config| {
            config.recorder_ids.retain(|id| id != &channel_id);
            config.rtsp_urls.remove(&channel_id);
            config.rtsp_transports.remove(&channel_id);
            Ok(())
        }) {
            // 配置未落盘则恢复一个已关闭的通道，前端可以继续展示并重试移除。
            manager
                .register_channel(&channel_id, CameraRole::Recorder)
                .map_err(|restore| format!("{error}；恢复通道失败：{restore}"))?;
            return Err(format!("保存录制源列表失败：{error}"));
        }
        Ok(())
    })
    .await
}

#[tauri::command]
pub async fn start_recording(
    manager: State<'_, ManagedCamera>,
    channel_id: String,
) -> Result<RecordingResult, String> {
    let manager = manager.0.clone();
    run_blocking(move || manager.start_recording(&channel_id)).await
}

#[tauri::command]
pub async fn stop_recording(
    manager: State<'_, ManagedCamera>,
    channel_id: String,
) -> Result<RecordingResult, String> {
    let manager = manager.0.clone();
    run_blocking(move || manager.stop_recording(&channel_id)).await
}

#[tauri::command]
pub async fn get_workbench_status(
    manager: State<'_, ManagedCamera>,
    upload: State<'_, ManagedUpload>,
) -> Result<WorkbenchStatus, String> {
    let manager = manager.0.clone();
    let snapshot = upload.snapshot();
    run_blocking(move || {
        Ok(WorkbenchStatus {
            channels: manager.statuses(),
            upload: snapshot,
        })
    })
    .await
}
