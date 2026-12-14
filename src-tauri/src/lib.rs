mod camera;
mod commands;
mod monitor;
mod video;

use camera::CameraManager;
use commands::ManagedCamera;
use std::fs;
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
            fs::create_dir_all(&output_dir)?;
            app.manage(ManagedCamera::new(CameraManager::new(output_dir)));
            Ok(())
        })
        .on_window_event(|window, event| {
            if matches!(event, WindowEvent::Destroyed) {
                let manager = window.state::<ManagedCamera>();
                if let Ok(mut manager) = manager.0.lock()
                    && let Err(error) = manager.close()
                {
                    eprintln!("关闭摄像头失败：{error}");
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::list_cameras,
            commands::open_camera,
            commands::close_camera,
            commands::start_recording,
            commands::stop_recording,
            commands::start_monitoring,
            commands::stop_monitoring,
            commands::scan_image,
            commands::get_camera_status,
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}
