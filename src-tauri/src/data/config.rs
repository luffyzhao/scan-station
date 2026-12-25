//! 用户配置：持久化到 app config 目录下的 config.json。
//! 监听参数（modelPath/confidence/iou）与 previewWidth 只在这里编辑，前端不展示、不传参；
//! 前端可分别回写 A/B 的 RTSP 地址与全局上传地址。

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::sync::Mutex;
use tauri::{AppHandle, Manager};

use super::monitor_types::{default_confidence, default_iou, default_model_path};

static CONFIG_WRITE_LOCK: Mutex<()> = Mutex::new(());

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
    /// 各通道最近使用的 RTSP 地址，key 为稳定 channelId。
    #[serde(default)]
    pub rtsp_urls: HashMap<String, String>,
    /// 各通道网络流的 RTSP 传输层，key 与 rtsp_urls 一致；缺省 TCP。
    #[serde(default)]
    pub rtsp_transports: HashMap<String, super::camera_types::RtspTransport>,
    /// 持久化录制源列表；缺省迁移为单路 b，显式空数组表示全部移除。
    #[serde(default = "default_recorder_ids")]
    pub recorder_ids: Vec<String>,
    /// 仅用于读取旧版配置；迁移后不再序列化这些字段。
    #[serde(default, rename = "rtspUrl", skip_serializing)]
    legacy_rtsp_url: Option<String>,
    #[serde(default, rename = "rtspUrlA", skip_serializing)]
    legacy_rtsp_url_a: Option<String>,
    #[serde(default, rename = "rtspUrlB", skip_serializing)]
    legacy_rtsp_url_b: Option<String>,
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
    /// 设备签名密钥：管理员在服务端按机器码登记后下发，只手改 config.json，绝不回前端、不进日志。
    /// 非空时上传 POST 携带机器码与 HMAC-SHA256 签名；空则维持原有 Bearer Token 模式。
    #[serde(default)]
    pub upload_device_secret: String,
    /// L2 幂等命中时的播报文案（≤50 字）。
    #[serde(default = "default_uploaded_message")]
    pub uploaded_message: String,
    /// 上传终态失败（4xx、直投失败）时的播报文案（≤50 字）。
    #[serde(default = "default_upload_failed_message")]
    pub upload_failed_message: String,
    /// 重试耗尽转死信时的播报文案（≤50 字）。
    #[serde(default = "default_upload_dead_message")]
    pub upload_dead_message: String,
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

fn default_recorder_ids() -> Vec<String> {
    vec!["b".to_string()]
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

fn default_upload_failed_message() -> String {
    "上传失败".into()
}

fn default_upload_dead_message() -> String {
    "上传失败，已转死信".into()
}

/// 播报文案收敛：去首尾空白、截 50 字，空则回退默认。返回是否改动。
fn normalize_message(field: &mut String, default: fn() -> String) -> bool {
    let truncated: String = field.trim().chars().take(50).collect();
    if truncated.is_empty() {
        *field = default();
        true
    } else if truncated != *field {
        *field = truncated;
        true
    } else {
        false
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            model_path: default_model_path(),
            confidence: default_confidence(),
            iou: default_iou(),
            rtsp_urls: HashMap::new(),
            rtsp_transports: HashMap::new(),
            recorder_ids: default_recorder_ids(),
            legacy_rtsp_url: None,
            legacy_rtsp_url_a: None,
            legacy_rtsp_url_b: None,
            preview_width: default_preview_width(),
            upload_url: String::new(),
            upload_timeout_ms: default_upload_timeout_ms(),
            upload_max_attempts: default_upload_max_attempts(),
            upload_retry_base_ms: default_upload_retry_base_ms(),
            upload_retry_max_ms: default_upload_retry_max_ms(),
            upload_queue_capacity: default_upload_queue_capacity(),
            upload_token: String::new(),
            upload_device_secret: String::new(),
            uploaded_message: default_uploaded_message(),
            upload_failed_message: default_upload_failed_message(),
            upload_dead_message: default_upload_dead_message(),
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
        let mut config: Self = serde_json::from_str(&text).unwrap_or_default();
        config.migrate_legacy_rtsp();
        config
    }

    pub fn save(&self, app: &AppHandle) -> Result<(), String> {
        let _guard = CONFIG_WRITE_LOCK
            .lock()
            .map_err(|_| "配置写入锁已损坏".to_string())?;
        self.save_unlocked(app)
    }

    /// 在同一进程内串行执行读取、修改和保存，避免不同设置命令互相覆盖。
    pub fn update<F>(app: &AppHandle, update: F) -> Result<Self, String>
    where
        F: FnOnce(&mut Self) -> Result<(), String>,
    {
        let _guard = CONFIG_WRITE_LOCK
            .lock()
            .map_err(|_| "配置写入锁已损坏".to_string())?;
        let mut config = Self::load(app);
        update(&mut config)?;
        config.save_unlocked(app)?;
        Ok(config)
    }

    fn save_unlocked(&self, app: &AppHandle) -> Result<(), String> {
        let path = Self::path(app);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| format!("创建配置目录失败：{error}"))?;
        }
        let text = serde_json::to_string_pretty(self)
            .map_err(|error| format!("序列化配置失败：{error}"))?;
        fs::write(&path, text).map_err(|error| format!("写入配置失败：{error}"))
    }

    /// 把单通道 rtspUrl 和过渡版 rtspUrlA/B 收敛到通道映射。
    fn migrate_legacy_rtsp(&mut self) -> bool {
        let mut changed = false;
        for (channel_id, legacy) in [
            ("a", self.legacy_rtsp_url_a.take()),
            ("b", self.legacy_rtsp_url_b.take()),
            ("a", self.legacy_rtsp_url.take()),
        ] {
            let Some(legacy) = legacy else {
                continue;
            };
            if !self.rtsp_urls.contains_key(channel_id) {
                self.rtsp_urls.insert(channel_id.to_string(), legacy);
                changed = true;
            }
        }
        changed
    }

    /// 把越界的数值字段收敛回默认值，返回是否发生过修正。
    pub fn normalize(&mut self) -> bool {
        let mut changed = self.migrate_legacy_rtsp();
        let previous_recorders = self.recorder_ids.clone();
        let mut recorder_ids = HashSet::new();
        self.recorder_ids.retain(|id| {
            id != "a"
                && !id.is_empty()
                && id
                    .chars()
                    .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
                && recorder_ids.insert(id.clone())
        });
        if self.recorder_ids != previous_recorders {
            changed = true;
        }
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
        changed |= normalize_message(&mut self.uploaded_message, default_uploaded_message);
        changed |= normalize_message(
            &mut self.upload_failed_message,
            default_upload_failed_message,
        );
        changed |= normalize_message(&mut self.upload_dead_message, default_upload_dead_message);
        // 语速收敛到 [0.5, 2.0]，NaN/越界回退默认。
        if !self.tts_speed.is_finite() || !(0.5..=2.0).contains(&self.tts_speed) {
            self.tts_speed = default_tts_speed();
            changed = true;
        }
        changed
    }

    /// 回前端前脱敏：Token 与设备签名密钥绝不离开后端进程。
    pub fn redacted(mut self) -> Self {
        self.upload_token.clear();
        self.upload_device_secret.clear();
        self
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn migrates_legacy_rtsp_fields_into_channel_map() {
        let mut config: AppConfig = serde_json::from_str(
            r#"{"rtspUrl":"rtsp://old-a/live","rtspUrlB":"rtsp://old-b/live"}"#,
        )
        .unwrap();
        assert!(config.normalize());
        assert_eq!(config.rtsp_urls.get("a").unwrap(), "rtsp://old-a/live");
        assert_eq!(config.rtsp_urls.get("b").unwrap(), "rtsp://old-b/live");
        let serialized = serde_json::to_value(config).unwrap();
        assert!(serialized.get("rtspUrl").is_none());
        assert!(serialized.get("rtspUrlA").is_none());
        assert!(serialized.get("rtspUrlB").is_none());
        assert!(serialized["rtspUrls"].is_object());
    }

    #[test]
    fn newer_rtsp_fields_take_precedence_during_migration() {
        let mut transitional: AppConfig = serde_json::from_str(
            r#"{"rtspUrl":"rtsp://oldest/live","rtspUrlA":"rtsp://transitional/live"}"#,
        )
        .unwrap();
        transitional.normalize();
        assert_eq!(
            transitional.rtsp_urls.get("a").unwrap(),
            "rtsp://transitional/live"
        );

        let mut current: AppConfig = serde_json::from_str(
            r#"{"rtspUrls":{"a":"rtsp://current/live"},"rtspUrlA":"rtsp://transitional/live"}"#,
        )
        .unwrap();
        current.normalize();
        assert_eq!(current.rtsp_urls.get("a").unwrap(), "rtsp://current/live");
    }

    #[test]
    fn recorder_ids_migrate_and_normalize_without_forcing_nonempty_list() {
        let legacy: AppConfig = serde_json::from_str(r#"{"rtspUrls":{}}"#).unwrap();
        assert_eq!(legacy.recorder_ids, vec!["b"]);

        let mut config: AppConfig =
            serde_json::from_str(r#"{"recorderIds":["b","c","b","a","bad/id"],"rtspUrls":{}}"#)
                .unwrap();
        assert!(config.normalize());
        assert_eq!(config.recorder_ids, vec!["b", "c"]);

        let mut empty: AppConfig =
            serde_json::from_str(r#"{"recorderIds":[],"rtspUrls":{}}"#).unwrap();
        empty.normalize();
        assert!(empty.recorder_ids.is_empty());
    }

    #[test]
    fn failed_and_dead_messages_default_when_missing_and_normalize_when_invalid() {
        let missing: AppConfig = serde_json::from_str(r#"{"rtspUrls":{}}"#).unwrap();
        assert_eq!(missing.upload_failed_message, "上传失败");
        assert_eq!(missing.upload_dead_message, "上传失败，已转死信");

        let mut config: AppConfig = serde_json::from_str(
            r#"{"uploadFailedMessage":"  ","uploadDeadMessage":"订单上传失败，请人工重传"}"#,
        )
        .unwrap();
        assert!(config.normalize());
        assert_eq!(config.upload_failed_message, "上传失败");
        assert_eq!(config.upload_dead_message, "订单上传失败，请人工重传");
    }

    #[test]
    fn channel_map_accepts_additional_recorders() {
        let mut config = AppConfig::default();
        config
            .rtsp_urls
            .insert("record-c".into(), "rtsp://camera-c/live".into());
        let value = serde_json::to_value(config).unwrap();
        assert_eq!(value["rtspUrls"]["record-c"], "rtsp://camera-c/live");
    }
}
