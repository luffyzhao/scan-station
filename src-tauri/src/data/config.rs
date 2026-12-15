//! 用户配置：持久化到 app config 目录下的 config.json。
//! 监听参数（modelPath/confidence/iou）与 previewWidth 只在这里编辑，前端不展示、不传参；
//! 前端唯一回写的字段是 rtspUrl。

use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use tauri::{AppHandle, Manager};

use super::monitor_types::{default_confidence, default_iou, default_model_path};

/// 用户配置，持久化到 app config 目录下的 config.json。
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AppConfig {
    #[serde(default = "default_model_path")]
    pub model_path: String,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default = "default_iou")]
    pub iou: f32,
    #[serde(default)]
    pub rtsp_url: String,
    /// MJPEG 预览的目标宽度：0 表示不缩放（原图直出），否则等比缩到该宽度。
    #[serde(default = "default_preview_width")]
    pub preview_width: u32,
}

/// 预览默认宽度：1280 是清晰度与编码开销的折中，大屏用户可置 0 走原图直出。
pub const fn default_preview_width() -> u32 {
    1280
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            model_path: default_model_path(),
            confidence: default_confidence(),
            iou: default_iou(),
            rtsp_url: String::new(),
            preview_width: default_preview_width(),
        }
    }
}

impl AppConfig {
    /// 配置路径：优先系统应用配置目录，拿不到时回退到当前目录。
    fn path(app: &AppHandle) -> PathBuf {
        app.path()
            .app_config_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join("config.json")
    }

    pub fn load(app: &AppHandle) -> Self {
        let path = Self::path(app);
        let Ok(text) = fs::read_to_string(&path) else {
            return Self::default();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn save(&self, app: &AppHandle) -> Result<(), String> {
        let path = Self::path(app);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("创建配置目录失败：{error}"))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| format!("序列化配置失败：{error}"))?;
        fs::write(&path, text).map_err(|error| format!("写入配置失败：{error}"))
    }

    /// 把越界的数值字段收敛回默认值，返回是否发生过修正。
    pub fn normalize(&mut self) -> bool {
        let mut changed = false;
        if self.model_path.trim().is_empty() {
            self.model_path = default_model_path();
            changed = true;
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            self.confidence = default_confidence();
            changed = true;
        }
        if !self.iou.is_finite() || !(0.0..=1.0).contains(&self.iou) {
            self.iou = default_iou();
            changed = true;
        }
        changed
    }
}
