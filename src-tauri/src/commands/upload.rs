//! 上传配置与运维命令。

use super::run_blocking;
use crate::data::config::AppConfig;
use crate::data::device_id::device_code;
use crate::services::upload_worker::ManagedUpload;
use tauri::{AppHandle, State};

/// 上传地址是前端唯一可回写的上传字段（与 rtspUrl 同一模式）：
/// 空 = 关闭整个上传功能；只接受 http/https，其余协议在命令层拒绝。
/// 保存后热更新 worker 内存中的 URL——已入队任务将发往新地址。
/// 返回脱敏后的最新配置（Token 绝不回前端）。
#[tauri::command]
pub async fn save_upload_url(
    app: AppHandle,
    upload: State<'_, ManagedUpload>,
    url: String,
) -> Result<AppConfig, String> {
    // State 是借用包装，解引用后克隆内部的 Arc 门面才能带进阻塞闭包。
    let upload = (*upload).clone();
    run_blocking(move || {
        let url = url.trim().to_string();
        validate_upload_url(&url)?;
        let config = AppConfig::update(&app, |config| {
            config.upload_url = url.clone();
            Ok(())
        })?;
        upload.set_url(url);
        Ok(config.redacted())
    })
    .await
}

/// 设备鉴权信息：只回机器码与启用状态，deviceSecret 绝不离开后端进程。
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceAuthInfo {
    pub device_code: String,
    pub code_error: Option<String>,
    /// 运行中的上传线程是否已启用设备加签（改 config.json 后需重启生效）。
    pub signing_active: bool,
    /// config.json 是否已配置设备密钥（可能尚未重启生效）。
    pub signing_configured: bool,
}

#[tauri::command]
pub fn get_device_auth_info(
    app: AppHandle,
    upload: State<'_, ManagedUpload>,
) -> DeviceAuthInfo {
    let (device_code, code_error) = match device_code(&app) {
        Ok(code) => (code, None),
        Err(error) => (String::new(), Some(error)),
    };
    let configured = !AppConfig::load(&app).upload_device_secret.is_empty();
    DeviceAuthInfo {
        signing_active: upload.signing_enabled(),
        signing_configured: configured && !device_code.is_empty(),
        device_code,
        code_error,
    }
}

/// 手动重放死信：命令线程不直连 DB，控制消息发给 worker 串行执行。
#[tauri::command]
pub fn replay_dead_uploads(upload: State<'_, ManagedUpload>) -> Result<(), String> {
    upload.replay_dead()
}

/// 空串 = 关闭；非空必须是带主机名的 http/https URL，且不含空白/控制字符。
fn validate_upload_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Ok(());
    }
    if url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("上传地址不能包含空白或控制字符".into());
    }
    let rest = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .ok_or_else(|| "上传地址只支持 http:// 或 https:// 协议".to_string())?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or("");
    if host.is_empty() {
        return Err("上传地址缺少主机名".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::validate_upload_url;

    #[test]
    fn accepts_empty_and_http_urls() {
        assert!(validate_upload_url("").is_ok());
        assert!(validate_upload_url("http://192.168.1.10:8080/upload").is_ok());
        assert!(validate_upload_url("https://api.example.com/").is_ok());
    }

    #[test]
    fn rejects_other_schemes_and_malformed() {
        assert!(validate_upload_url("ftp://example.com").is_err());
        assert!(validate_upload_url("file:///etc/passwd").is_err());
        assert!(validate_upload_url("example.com/upload").is_err());
        assert!(validate_upload_url("http://").is_err());
        assert!(validate_upload_url("http://exa mple.com").is_err());
    }
}
