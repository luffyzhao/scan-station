//! 条码监听与图片扫码命令。

use super::run_blocking;
use crate::data::config::AppConfig;
use crate::data::model_pool::ManagedModelPool;
use crate::data::monitor_types::{MonitorRequest, MonitorStatus};
use crate::services::camera_manager::ManagedCamera;
use crate::services::upload_worker::ManagedUpload;
use tauri::{AppHandle, State};

/// 监听参数只认 config.json：启动时现读现校验，用户改完文件无需重启应用。
fn load_monitor_request(app: &AppHandle) -> MonitorRequest {
    let mut config = AppConfig::load(app);
    config.normalize();
    MonitorRequest::from(&config)
}

#[tauri::command]
pub async fn start_monitoring(
    app: AppHandle,
    manager: State<'_, ManagedCamera>,
    pool: State<'_, ManagedModelPool>,
    upload: State<'_, ManagedUpload>,
) -> Result<MonitorStatus, String> {
    let manager = manager.0.clone();
    let task_pool = (*pool).clone();
    let producer = Some(upload.producer());
    run_blocking(move || {
        let request = load_monitor_request(&app);
        // 模型加载放在阻塞线程：命中池则零开销，未命中也只在这里耗时，
        // 绝不阻塞 camera-pipeline 消费采集帧（那是启动瞬间丢帧的根因）。
        let model = task_pool.ensure(&request)?;
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.start_monitoring(request, model, producer)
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

// 图片扫码功能已剔除：只保留视频流监听链路。
