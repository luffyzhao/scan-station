//! 运行时目录解析：video_dir 在某些 Linux 环境（AppImage + 异常 XDG_VIDEOS_DIR）
//! 会指向一个普通文件而非目录，直接 create_dir_all 会失败并阻断启动。
//! 这里统一做健壮校验，失败时回退到应用数据目录。

use std::fs;
use std::path::{Path, PathBuf};
use tauri::{AppHandle, Manager};

const RECORDING_SUFFIX: &str = "LuffyWorkstation/recordings";

/// 解析录像根目录。<base>/LuffyWorkstation/recordings。
/// 优先用户视频目录，但必须能作为目录基准且可写；否则回退 app_data_dir。
/// setup 与 bootstrap 共用，保证两处得到同一路径。
pub fn recording_output_dir(app: &AppHandle) -> PathBuf {
    let suffix = Path::new(RECORDING_SUFFIX);
    if let Ok(video) = app.path().video_dir()
        && usable_dir_base(&video)
        && dir_writable(&video.join(suffix))
    {
        return video.join(suffix);
    }
    app.path()
        .app_data_dir()
        .unwrap_or_else(|_| PathBuf::from("."))
        .join(suffix)
}

/// 路径可作为目录基准：沿自身与祖先链，遇到的第一个已存在节点必须是目录。
/// 若整条链都不存在，视为可用（可由 create_dir_all 递归创建）。
fn usable_dir_base(path: &Path) -> bool {
    let mut current = Some(path);
    while let Some(candidate) = current {
        if candidate.exists() {
            return candidate.is_dir();
        }
        current = candidate.parent();
    }
    true
}

/// 实际建目录并写探针验证可写，避免"目录存在但只读"仍被选中。
fn dir_writable(dir: &Path) -> bool {
    if fs::create_dir_all(dir).is_err() {
        return false;
    }
    let probe = dir.join(".write-test");
    let ok = fs::write(&probe, b"ok").is_ok();
    let _ = fs::remove_file(probe);
    ok
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn usable_dir_base_rejects_file_and_accepts_missing_chain() {
        let file = std::env::temp_dir().join(format!("paths-file-{}.tmp", std::process::id()));
        fs::write(&file, b"x").unwrap();
        assert!(!usable_dir_base(&file));
        assert!(!usable_dir_base(&file.join("nested")));
        fs::remove_file(&file).unwrap();

        let missing = std::env::temp_dir().join(format!("paths-missing-{}", std::process::id()));
        let _ = fs::remove_dir_all(&missing);
        assert!(usable_dir_base(&missing));
    }
}
