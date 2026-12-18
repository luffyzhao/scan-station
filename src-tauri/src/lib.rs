mod commands;
mod core;
mod data;
mod services;
#[cfg(test)]
mod test_util;

use data::config::AppConfig;
use data::model_pool::ManagedModelPool;
use data::state::ManagedInit;
use services::camera_manager::CameraManager;
use services::camera_manager::ManagedCamera;
use services::preview_stream::PreviewHub;
use services::upload_worker::ManagedUpload;
use tauri::{Manager, WindowEvent};

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .setup(|app| {
            let video_dir = app
                .path()
                .video_dir()
                .or_else(|_| std::env::current_dir())?;
            let output_dir = video_dir.join("LuffyWorkstation").join("recordings");
            // 预览宽度在 config.json 里编辑（0 = 原图直出），启动时读一次，改后重启生效。
            let mut config = AppConfig::load(&app.handle());
            config.normalize();
            let preview_hub = PreviewHub::start(config.preview_width)
                .map_err(|error| -> Box<dyn std::error::Error> { error.into() })?;
            app.manage(preview_hub.clone());
            app.manage(ManagedCamera::new(CameraManager::new(
                output_dir,
                preview_hub,
            )));
            app.manage(ManagedInit::default());
            app.manage(ManagedModelPool::default());
            // 上传线程常驻：与监听启停无关，退出时才 drain。
            let db_path = app
                .path()
                .app_config_dir()
                .unwrap_or_else(|_| std::path::PathBuf::from("."))
                .join("uploads.sqlite3");
            app.manage(ManagedUpload::start(db_path, &config));
            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                let manager = window.state::<ManagedCamera>();
                if let Ok(mut manager) = manager.0.lock()
                    && let Err(error) = manager.close()
                {
                    eprintln!("关闭摄像头失败：{error}");
                }
                // 上传线程收尾：最多等 2 秒 drain，剩余任务留在队列下次恢复。
                window.state::<ManagedUpload>().shutdown();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::init::initialize,
            commands::init::is_initialized,
            commands::init::get_initial_snapshot,
            commands::init::save_rtsp_url,
            commands::init::finish_initialization,
            commands::init::restart_app,
            commands::camera::list_cameras,
            commands::camera::get_preview_stream_url,
            commands::camera::open_camera,
            commands::camera::close_camera,
            commands::camera::start_recording,
            commands::camera::stop_recording,
            commands::camera::get_camera_status,
            commands::monitor::start_monitoring,
            commands::monitor::stop_monitoring,
            commands::upload::save_upload_url,
            commands::upload::replay_dead_uploads,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
