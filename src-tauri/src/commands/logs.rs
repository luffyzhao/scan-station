use crate::services::logging::{LogBatch, ManagedLogs};
use tauri::State;

/// 增量读取当前进程日志；after 为前端已收到的最大 seq。
#[tauri::command]
pub fn get_logs(logs: State<'_, ManagedLogs>, after: u64) -> Result<LogBatch, String> {
    Ok(logs.read(after))
}
