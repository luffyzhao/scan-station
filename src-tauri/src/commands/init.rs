//! 初始化与配置命令。

use super::run_blocking;
use crate::data::camera_types::{CameraDevice, RtspTransport};
use crate::data::config::AppConfig;
use crate::data::model_pool::ManagedModelPool;
use crate::data::state::ManagedInit;
use crate::services::bootstrap::InitReport;
use tauri::{AppHandle, Emitter, State};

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
        // 脱敏：uploadToken 与 uploadDeviceSecret 绝不离开后端进程。
        config: init.config().unwrap_or_default().redacted(),
        cameras: init.cameras(),
    })
}

/// RTSP 地址是前端唯一可编辑的持久化字段：单独更新，
/// 监听参数只能手改 config.json，绝不能被前端的默认值覆盖回去。
/// transport 随地址一起持久化，省略时保留既有选择。
#[tauri::command]
pub async fn save_rtsp_url(
    app: AppHandle,
    channel_id: String,
    url: String,
    transport: Option<RtspTransport>,
) -> Result<(), String> {
    run_blocking(move || {
        AppConfig::update(&app, |config| {
            config
                .rtsp_urls
                .insert(channel_id.clone(), url.trim().to_string());
            if let Some(transport) = transport {
                config.rtsp_transports.insert(channel_id, transport);
            }
            Ok(())
        })?;
        Ok(())
    })
    .await
}

/// 初始化收尾：单窗口架构下主窗口从启动即可见（初始化态由前端覆盖层展示），
/// 这里只负责解除 `is_initialized` 门闩；失败后"跳过检查"也走这里。
#[tauri::command]
pub fn finish_initialization(init: State<'_, ManagedInit>) -> Result<(), String> {
    init.mark_initialized();
    Ok(())
}

#[tauri::command]
pub fn restart_app(app: AppHandle) {
    app.restart();
}
