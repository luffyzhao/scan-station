//! 初始化与配置命令。

use super::run_blocking;
use crate::data::camera_types::CameraDevice;
use crate::data::config::AppConfig;
use crate::data::model_pool::ManagedModelPool;
use crate::data::state::ManagedInit;
use crate::services::bootstrap::InitReport;
use tauri::{AppHandle, Emitter, Manager, State};

/// 启动自检：在阻塞线程里跑完四步，并通过 init-progress 事件推送进度。
#[tauri::command]
pub async fn initialize(
    app: AppHandle,
    init: State<'_, ManagedInit>,
    pool: State<'_, ManagedModelPool>,
) -> Result<InitReport, String> {
    let task_app = app.clone();
    // State 是借用包装，必须解引用后克隆内部的 Arc，不能直接克隆 State。
    let task_state = (*init).clone();
    let task_pool = (*pool).clone();
    let report =
        run_blocking(move || crate::services::bootstrap::run(&task_app, &task_state, &task_pool))
            .await?;
    let _ = app.emit("init-finished", ());
    Ok(report)
}

#[tauri::command]
pub fn is_initialized(init: State<'_, ManagedInit>) -> bool {
    init.is_initialized()
}

/// 主窗口挂载后取回初始化阶段的快照，避免重复枚举设备/读盘。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitialSnapshot {
    pub config: AppConfig,
    pub cameras: Vec<CameraDevice>,
}

#[tauri::command]
pub fn get_initial_snapshot(init: State<'_, ManagedInit>) -> Result<InitialSnapshot, String> {
    Ok(InitialSnapshot {
        config: init.config().unwrap_or_default(),
        cameras: init.cameras(),
    })
}

/// RTSP 地址是前端唯一可编辑的持久化字段：单独更新，
/// 监听参数只能手改 config.json，绝不能被前端的默认值覆盖回去。
#[tauri::command]
pub async fn save_rtsp_url(app: AppHandle, url: String) -> Result<(), String> {
    run_blocking(move || {
        let mut config = AppConfig::load(&app);
        config.rtsp_url = url.trim().to_string();
        config.save(&app)
    })
    .await
}

#[tauri::command]
pub fn finish_initialization(app: AppHandle, init: State<'_, ManagedInit>) -> Result<(), String> {
    // 失败后选择"跳过检查"也要解除主窗口的等待循环。
    init.mark_initialized();
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "未找到主窗口".to_string())?;
    main.show()
        .map_err(|error| format!("显示主窗口失败：{error}"))?;
    main.set_focus().ok();
    if let Some(splash) = app.get_webview_window("splash") {
        let _ = splash.close();
    }
    Ok(())
}

#[tauri::command]
pub fn restart_app(app: AppHandle) {
    app.restart();
}
