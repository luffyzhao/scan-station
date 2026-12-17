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
    /// 上传地址：前端唯一可回写的上传字段（save_upload_url）；空 = 关闭上传。
    #[serde(default)]
    pub upload_url: String,
    /// 单次 POST 超时（毫秒）。
    #[serde(default = "default_upload_timeout_ms")]
    pub upload_timeout_ms: u64,
    /// 最大投递次数（含首次），耗尽转死信。
    #[serde(default = "default_upload_max_attempts")]
    pub upload_max_attempts: u32,
    /// 指数退避基数（毫秒）。
    #[serde(default = "default_upload_retry_base_ms")]
    pub upload_retry_base_ms: u64,
    /// 退避上限（毫秒）。
    #[serde(default = "default_upload_retry_max_ms")]
    pub upload_retry_max_ms: u64,
    /// 内存事件队列容量。
    #[serde(default = "default_upload_queue_capacity")]
    pub upload_queue_capacity: usize,
    /// Bearer Token：只手改 config.json，绝不回前端、不进日志。
    #[serde(default)]
    pub upload_token: String,
    /// L2 幂等命中时的播报文案（≤50 字）。
    #[serde(default = "default_uploaded_message")]
    pub uploaded_message: String,
    /// DB 写失败时是否仍照常 POST（保可用）；false = 暂停消费等 DB 恢复。
    #[serde(default = "default_true")]
    pub upload_db_fail_open: bool,
    /// TTS 播报开关。
    #[serde(default = "default_true")]
    pub voice_enabled: bool,
    /// sherpa-onnx VITS 中文模型目录（含 model.onnx / tokens.txt / lexicon.txt / dict）。
    /// 相对路径从项目根解析；空则用默认目录 models/sherpa-onnx-vits-zh-ll。
    #[serde(default)]
    pub tts_model_dir: String,
    /// sherpa-onnx 说话人 ID（多说话人模型用）。
    #[serde(default)]
    pub tts_sid: i32,
    /// 语速：1.0 为正常。
    #[serde(default = "default_tts_speed")]
    pub tts_speed: f32,
}

/// 预览默认宽度：1280 是清晰度与编码开销的折中，大屏用户可置 0 走原图直出。
pub const fn default_preview_width() -> u32 {
    1280
}

const fn default_true() -> bool {
    true
}


const fn default_tts_speed() -> f32 {
    1.0
}

const fn default_upload_timeout_ms() -> u64 {
    5000
}

const fn default_upload_max_attempts() -> u32 {
    3
}

const fn default_upload_retry_base_ms() -> u64 {
    1000
}

const fn default_upload_retry_max_ms() -> u64 {
    60000
}

const fn default_upload_queue_capacity() -> usize {
    256
}

fn default_uploaded_message() -> String {
    "已上传".into()
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            model_path: default_model_path(),
            confidence: default_confidence(),
            iou: default_iou(),
            rtsp_url: String::new(),
            preview_width: default_preview_width(),
            upload_url: String::new(),
            upload_timeout_ms: default_upload_timeout_ms(),
            upload_max_attempts: default_upload_max_attempts(),
            upload_retry_base_ms: default_upload_retry_base_ms(),
            upload_retry_max_ms: default_upload_retry_max_ms(),
            upload_queue_capacity: default_upload_queue_capacity(),
            upload_token: String::new(),
            uploaded_message: default_uploaded_message(),
            upload_db_fail_open: true,
            voice_enabled: true,
            tts_model_dir: String::new(),
            tts_sid: 0,
            tts_speed: default_tts_speed(),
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
        if self.upload_timeout_ms == 0 || self.upload_timeout_ms > 120_000 {
            self.upload_timeout_ms = default_upload_timeout_ms();
            changed = true;
        }
        if self.upload_max_attempts == 0 {
            self.upload_max_attempts = default_upload_max_attempts();
            changed = true;
        }
        if self.upload_retry_base_ms == 0 {
            self.upload_retry_base_ms = default_upload_retry_base_ms();
            changed = true;
        }
        if self.upload_retry_max_ms < self.upload_retry_base_ms {
            self.upload_retry_max_ms = default_upload_retry_max_ms().max(self.upload_retry_base_ms);
            changed = true;
        }
        if self.upload_queue_capacity == 0 {
            self.upload_queue_capacity = default_upload_queue_capacity();
            changed = true;
        }
        // 播报文案统一受 50 字硬上限约束（与响应 message 同一口径）。
        let message = self.uploaded_message.trim().to_string();
        let truncated: String = message.chars().take(50).collect();
        if truncated.is_empty() {
            self.uploaded_message = default_uploaded_message();
            changed = true;
        } else if truncated != self.uploaded_message {
            self.uploaded_message = truncated;
            changed = true;
        }
        // 语速收敛到 [0.5, 2.0]，NaN/越界回退默认。
        if !self.tts_speed.is_finite() || !(0.5..=2.0).contains(&self.tts_speed) {
            self.tts_speed = default_tts_speed();
            changed = true;
        }
        changed
    }

    /// 回前端前脱敏：Token 绝不离开后端进程。
    pub fn redacted(mut self) -> Self {
        self.upload_token.clear();
        self
    }
}
