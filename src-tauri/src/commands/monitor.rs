//! 条码监听与图片扫码命令。

use super::run_blocking;
use crate::data::model_pool::ManagedModelPool;
use crate::data::monitor_types::{ImageScanResult, MonitorRequest, MonitorStatus};
use crate::services::camera_manager::ManagedCamera;
use tauri::State;

#[tauri::command]
pub async fn start_monitoring(
    manager: State<'_, ManagedCamera>,
    pool: State<'_, ManagedModelPool>,
    request: MonitorRequest,
) -> Result<MonitorStatus, String> {
    let manager = manager.0.clone();
    let task_pool = (*pool).clone();
    run_blocking(move || {
        // 模型加载放在阻塞线程：命中池则零开销，未命中也只在这里耗时，
        // 绝不阻塞 camera-pipeline 消费采集帧（那是启动瞬间丢帧的根因）。
        let model = task_pool.ensure(&request)?;
        let manager = manager
            .lock()
            .map_err(|_| "摄像头状态锁已损坏".to_string())?;
        manager.start_monitoring(request, model)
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
    run_blocking(move || crate::services::image_scan::scan_still_image(&request, &image)).await
}
