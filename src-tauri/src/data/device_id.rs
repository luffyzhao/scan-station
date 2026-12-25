//! 本机机器码：从硬件指纹派生，仅作为设备身份 deviceId，绝不作为签名密钥。
//! 派生结果缓存到 app 配置目录的 device_id，避免硬件查询偶发失败导致机器码漂移；
//! 缓存文件丢失但硬件不变时重新派生仍得到同一个机器码。

use sha2::{Digest, Sha256};
use std::fs;
use std::path::{Path, PathBuf};
// 仅 Windows/macOS 分支通过外部命令取硬件指纹，Linux 直接读 /sys 与 /etc。
#[cfg(any(target_os = "windows", target_os = "macos"))]
use std::process::Command;
use tauri::{AppHandle, Manager};

const CACHE_FILE: &str = "device_id";

/// 读取缓存的机器码；不存在或损坏时现场派生并回写缓存。
pub fn device_code(app: &AppHandle) -> Result<String, String> {
    let path = cache_path(app);
    if let Some(cached) = read_cached(&path) {
        return Ok(cached);
    }
    let code = derive_code()?;
    if let Err(error) = write_cached(&path, &code) {
        tracing::warn!("机器码缓存写入失败（本次仍使用派生结果）：{error}");
    }
    Ok(code)
}

fn cache_path(app: &AppHandle) -> PathBuf {
    app.path()
        .app_config_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(CACHE_FILE)
}

/// 缓存格式校验：4 组 4 位大写十六进制，以 '-' 连接。
pub fn is_valid_code(code: &str) -> bool {
    let groups: Vec<&str> = code.split('-').collect();
    groups.len() == 4
        && groups
            .iter()
            .all(|group| group.len() == 4 && group.bytes().all(|b| b.is_ascii_hexdigit()))
        && code.bytes().all(|b| !b.is_ascii_lowercase())
}

pub fn read_cached(path: &Path) -> Option<String> {
    let code = fs::read_to_string(path).ok()?.trim().to_string();
    is_valid_code(&code).then_some(code)
}

pub fn write_cached(path: &Path, code: &str) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| format!("创建机器码缓存目录失败：{error}"))?;
    }
    fs::write(path, code).map_err(|error| format!("写入机器码缓存失败：{error}"))
}

/// 采集硬件标识并派生 32 位十六进制机器码（分组展示）。
fn derive_code() -> Result<String, String> {
    let parts = hardware_parts();
    let valid: Vec<&str> = parts
        .iter()
        .map(|part| part.trim())
        .filter(|part| !part.is_empty() && !is_placeholder(part))
        .collect();
    if valid.is_empty() {
        return Err(
            "无法读取本机硬件标识（SMBIOS UUID / 磁盘序列号），请在服务端手动登记机器码".into(),
        );
    }
    let digest = Sha256::digest(valid.join("|").as_bytes());
    let hex = hex::encode_upper(&digest[..8]);
    Ok(format_code(&hex))
}

fn is_placeholder(value: &str) -> bool {
    let normalized = value.replace('-', "").to_ascii_uppercase();
    normalized.is_empty()
        || normalized.chars().all(|c| c == '0')
        || normalized.chars().all(|c| c == 'F')
        || normalized.eq_ignore_ascii_case("N/A")
        || normalized.eq_ignore_ascii_case("NOT AVAILABLE")
        || normalized.eq_ignore_ascii_case("TO BE FILLED BY O.E.M.")
}

fn format_code(hex32: &str) -> String {
    hex32
        .as_bytes()
        .chunks(4)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or(""))
        .collect::<Vec<_>>()
        .join("-")
}

#[cfg(target_os = "windows")]
fn hardware_parts() -> Vec<String> {
    // 一次 PowerShell 调用取 SMBIOS UUID + 系统盘序列号：两者互补，
    // 单独 UUID 在批量主板/克隆虚机上可能重复，磁盘序列号可将其区分开。
    const SCRIPT: &str = r#"$cs = Get-CimInstance -ClassName Win32_ComputerSystemProduct -ErrorAction SilentlyContinue; $disk = Get-CimInstance -ClassName Win32_LogicalDisk -Filter "DeviceID='C:'" -ErrorAction SilentlyContinue; "$($cs.UUID)|$($disk.VolumeSerialNumber)""#;
    let mut parts = Vec::new();
    if let Ok(output) = Command::new("powershell.exe")
        .args(["-NoProfile", "-NonInteractive", "-Command", SCRIPT])
        .output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        parts.extend(text.split('|').map(str::to_string));
    }
    // PowerShell 受限时的兜底（Win10/部分 Win11 仍保留 wmic）。
    if parts
        .iter()
        .all(|part| is_placeholder(part) || part.trim().is_empty())
    {
        for (args, index) in [
            (&["csproduct", "get", "UUID"][..], 1),
            (
                &[
                    "logicaldisk",
                    "where",
                    "DeviceID='C:'",
                    "get",
                    "VolumeSerialNumber",
                ][..],
                1,
            ),
        ] {
            if let Ok(output) = Command::new("wmic").args(args).output()
                && output.status.success()
            {
                let text = String::from_utf8_lossy(&output.stdout);
                if let Some(line) = text.lines().nth(index) {
                    parts.push(line.trim().to_string());
                }
            }
        }
    }
    parts
}

#[cfg(target_os = "linux")]
fn hardware_parts() -> Vec<String> {
    vec![
        fs::read_to_string("/sys/class/dmi/id/product_uuid").unwrap_or_default(),
        fs::read_to_string("/etc/machine-id").unwrap_or_default(),
    ]
}

#[cfg(target_os = "macos")]
fn hardware_parts() -> Vec<String> {
    let mut parts = Vec::new();
    if let Ok(output) = Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if let Some((_, value)) = line.split_once("IOPlatformUUID\" = ") {
                parts.push(value.trim().trim_matches('"').to_string());
            }
        }
    }
    parts
}

#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
fn hardware_parts() -> Vec<String> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_code_groups_uppercase_hex() {
        assert_eq!(format_code("0123456789ABCDEF"), "0123-4567-89AB-CDEF");
    }

    #[test]
    fn validates_cached_code_shape() {
        assert!(is_valid_code("0123-4567-89AB-CDEF"));
        assert!(!is_valid_code("0123-4567-89ab-CDEF"));
        assert!(!is_valid_code("0123-4567-89AB"));
        assert!(!is_valid_code("0123-4567-89AB-CDEF-0123"));
        assert!(!is_valid_code(""));
    }

    #[test]
    fn cache_roundtrip_and_invalid_rejected() {
        let path =
            std::env::temp_dir().join(format!("device-id-{}-{}.txt", std::process::id(), now_ms()));
        write_cached(&path, "0123-4567-89AB-CDEF").unwrap();
        assert_eq!(read_cached(&path).as_deref(), Some("0123-4567-89AB-CDEF"));
        fs::write(&path, "garbage\n").unwrap();
        assert_eq!(read_cached(&path), None);
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn placeholder_hardware_is_ignored() {
        assert!(is_placeholder("00000000-0000-0000-0000-000000000000"));
        assert!(is_placeholder("FFFFFFFF-FFFF-FFFF-FFFF-FFFFFFFFFFFF"));
        assert!(is_placeholder("N/A"));
        assert!(!is_placeholder("ABC-123"));
    }

    fn now_ms() -> u128 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis()
    }
}
