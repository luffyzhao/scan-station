use crate::camera::{
    self, CameraDevice, CameraManager, CameraStatus, OpenCameraRequest, RecordingResult,
};
use crate::init::{AppConfig, InitReport, ManagedInit};
use crate::monitor::{ImageScanResult, ManagedModelPool, MonitorRequest, MonitorStatus};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Emitter, Manager, State};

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
        run_blocking(move || crate::init::run(&task_app, &task_state, &task_pool)).await?;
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
    pub cameras: Vec<camera::CameraDevice>,
}

#[tauri::command]
pub fn get_initial_snapshot(init: State<'_, ManagedInit>) -> Result<InitialSnapshot, String> {
    Ok(InitialSnapshot {
        config: init.config().unwrap_or_default(),
        cameras: init.cameras(),
    })
}

/// 用户改动监听参数后回写 config.json。
#[tauri::command]
pub async fn save_config(app: AppHandle, config: AppConfig) -> Result<(), String> {
    run_blocking(move || config.save(&app)).await
}

#[tauri::command]
pub fn finish_initialization(app: AppHandle, init: State<'_, ManagedInit>) -> Result<(), String> {
    // 失败后选择"跳过检查"也要解除主窗口的等待循环。
    init.mark_initialized();
    let main = app
        .get_webview_window("main")
        .ok_or_else(|| "未找到主窗口".to_string())?;
    main.show().map_err(|error| format!("显示主窗口失败：{error}"))?;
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

#[tauri::command]
pub async fn list_cameras() -> Result<Vec<CameraDevice>, String> {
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
