//! Commands 层：Tauri 命令薄壳。只做参数解包、State 提取、阻塞任务调度，
//! 业务一律下沉到 services。

pub mod camera;
pub mod init;
pub mod logs;
pub mod monitor;
pub mod upload;

/// 阻塞工作（设备 IO / 推理 / 磁盘）一律进阻塞线程池，不占 async 运行时。
async fn run_blocking<T, F>(task: F) -> Result<T, String>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, String> + Send + 'static,
{
    tauri::async_runtime::spawn_blocking(task)
        .await
        .map_err(|error| format!("摄像头任务执行失败：{error}"))?
}
