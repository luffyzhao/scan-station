//! 条码上传：候选事件 DTO、响应解析、幂等键、退避计算与共享统计。
//! 纯数据与纯函数，不持有连接与线程；编排见 services::upload_worker。

use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use crossbeam_channel::Sender;
use serde::Serialize;
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, RwLock};
use std::time::{SystemTime, UNIX_EPOCH};

/// message 展示/播报硬上限（Unicode 字符数）：入库和播报共用截断后的值。
pub const MESSAGE_MAX_CHARS: usize = 50;
/// 单条 tip 硬上限（Unicode 字符数）。
pub const TIP_MAX_CHARS: usize = 200;
/// tips 条数上限。
pub const TIPS_MAX_COUNT: usize = 5;
/// 响应体原文入库上限（字节），防异常大响应撑爆磁盘。
pub const RESPONSE_BODY_MAX_BYTES: usize = 4096;

static EVENT_SEQ: AtomicU64 = AtomicU64::new(0);

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

/// 事件 id：unix 毫秒 + 进程内递增序号 + pid，不引入 uuid 依赖。
fn next_event_id() -> String {
    let seq = EVENT_SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    format!("{}-{seq}-{}", now_unix_ms(), std::process::id())
}

/// Unicode 安全截断：超出直接丢弃，不报错。
pub fn truncate_chars(text: &str, max: usize) -> String {
    text.chars().take(max).collect()
}

/// 截断到字节上限且不切断 UTF-8 序列。
pub fn truncate_bytes(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_string();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_string()
}

/// 幂等键只按 text（库内存原文）。HTTP 头用 Base64（标准字符集、带 = 填充）：
/// 条码文本可能含 GS1 的 GS 分隔符 0x1D 等控制字符或非 ASCII 字节，
/// 原样进 header 会被 HTTP 客户端拒绝，任务将重试耗尽进死信。
/// 选 Base64 而非哈希：可逆，排查时能从日志还原原文。两端必须统一按此规则比对。
pub fn idempotency_header(text: &str) -> String {
    BASE64.encode(text.as_bytes())
}

/// Bearer Token 进 header 前消毒：只留可见 ASCII，防配置里的怪字符让请求构造失败。
pub fn sanitize_header_value(value: &str) -> String {
    value.chars().filter(|c| ('!'..='~').contains(c)).collect()
}

/// 一次"新解码成功"的候选事件（track_decode Ok 且 !duplicate 且 !reused）：
/// 纯数据，不含图像字节，复制成本可忽略。
#[derive(Debug, Clone)]
pub struct UploadCandidate {
    pub event_id: String,
    pub text: String,
    pub format: String,
    pub track_id: u64,
    pub confidence: f32,
    pub detected_at: i64,
    /// camera | rtsp | image：由投递方盖章（track_decode 不知道来源）。
    pub source: String,
    pub device_name: Option<String>,
    pub frame_width: u32,
    pub frame_height: u32,
    /// x, y, width, height（原图坐标）。
    pub bbox: [f32; 4],
}

impl UploadCandidate {
    pub fn new(
        text: String,
        format: String,
        track_id: u64,
        confidence: f32,
        frame_width: u32,
        frame_height: u32,
        bbox: [f32; 4],
    ) -> Self {
        Self {
            event_id: next_event_id(),
            text,
            format,
            track_id,
            confidence,
            detected_at: now_unix_ms(),
            source: String::new(),
            device_name: None,
            frame_width,
            frame_height,
            bbox,
        }
    }

    /// POST 请求体（落 queue 的 payload_json 也是它，字段命名已与服务端定稿）。
    pub fn request_body(&self) -> serde_json::Value {
        serde_json::json!({
            "eventId": self.event_id,
            "text": self.text,
            "format": self.format,
            "trackId": self.track_id,
            "confidence": self.confidence,
            "detectedAt": self.detected_at,
            "source": self.source,
            "deviceName": self.device_name,
            "frame": { "width": self.frame_width, "height": self.frame_height },
            "bbox": { "x": self.bbox[0], "y": self.bbox[1], "width": self.bbox[2], "height": self.bbox[3] },
        })
    }
}

/// 指数退避：delay = min(base * 2^(attempts-1), max)，±20% 抖动避免惊群（免 rand 依赖）。
pub fn retry_delay_ms(base_ms: u64, max_ms: u64, attempts: u32) -> u64 {
    let exp = attempts.saturating_sub(1).min(20);
    let scaled = base_ms.saturating_mul(1u64 << exp);
    let capped = scaled.min(max_ms.max(base_ms));
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.subsec_nanos())
        .unwrap_or(0);
    let percent = i64::from(nanos % 41) - 20; // [-20, +20]
    let jittered = capped as i64 * (100 + percent) / 100;
    jittered.max(50) as u64
}

/// 响应解析结果。投递成功与否只看 HTTP 状态，这里只提取展示与播报内容。
#[derive(Debug, Clone, Default)]
pub struct ParsedResponse {
    /// 播报/展示文案（≤50 字符，截断在此一次完成）。
    pub message: String,
    /// success | warn | error：只用于 UI 着色与播报语境，不影响成败判定。
    pub status: Option<String>,
    /// data 各数组按 key 顺序收集（≤5 条、单条 ≤200 字符、相邻去重）。
    pub tips: Vec<String>,
}

/// 解析业务响应体；任何解析失败都视为"投递成功但无展示内容"。
pub fn parse_response(body: &str) -> ParsedResponse {
    let Ok(value) = serde_json::from_str::<serde_json::Value>(body) else {
        return ParsedResponse::default();
    };
    // message 兼容字段：message / messages / msg / data.message（data.message 为数组时不算
    // message，会随下面的 tips 收集并入 tips）。
    let message = ["message", "messages", "msg"]
        .iter()
        .find_map(|key| value.get(key).and_then(serde_json::Value::as_str))
        .or_else(|| {
            value
                .get("data")
                .and_then(|data| data.get("message"))
                .and_then(serde_json::Value::as_str)
        })
        .map(|text| truncate_chars(text, MESSAGE_MAX_CHARS))
        .unwrap_or_default();
    let status = value
        .get("status")
        .and_then(serde_json::Value::as_str)
        .filter(|status| matches!(*status, "success" | "warn" | "error"))
        .map(str::to_string);
    // data 已确认为 Record<string, string[]>；preserve_order 保证按 key 出现顺序收集。
    let mut tips = Vec::new();
    if let Some(data) = value.get("data").and_then(serde_json::Value::as_object) {
        'outer: for entry in data.values() {
            let Some(items) = entry.as_array() else {
                continue;
            };
            for item in items {
                let Some(text) = item.as_str() else {
                    continue;
                };
                let text = truncate_chars(text, TIP_MAX_CHARS);
                if tips.last() == Some(&text) {
                    continue;
                }
                tips.push(text);
                if tips.len() >= TIPS_MAX_COUNT {
                    break 'outer;
                }
            }
        }
    }
    ParsedResponse {
        message,
        status,
        tips,
    }
}

/// 上传统计：worker 线程写、状态轮询读，数值全原子、文本小 RwLock。
#[derive(Default)]
pub struct UploadStats {
    pub uploaded: AtomicU64,
    pub failed: AtomicU64,
    pub skipped: AtomicU64,
    pub dropped: AtomicU64,
    pub pending: AtomicU64,
    pub dead: AtomicU64,
    pub db_failures: AtomicU64,
    /// unix ms；0 表示还没有成功投递。
    pub last_upload_at: AtomicI64,
    pub last_error: RwLock<Option<String>>,
    pub last_response_status: RwLock<Option<String>>,
    /// 最近一次响应的 tips：整体覆盖，不累积。
    pub tips: RwLock<Vec<String>>,
    pub tip_status: RwLock<Option<String>>,
}

/// 并入 CameraStatus 的上传快照（serde camelCase）。
/// 放在 CameraStatus 顶层而非 MonitorStatus：停止监听时 MonitorStatus 整体重置，
/// 上传统计属于常驻的上传线程，不能跟着被清掉。
#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadSnapshot {
    /// 已配置上传地址（功能总开关）。
    pub enabled: bool,
    pub uploaded: u64,
    pub failed: u64,
    pub skipped: u64,
    pub dropped: u64,
    pub pending: u64,
    pub dead: u64,
    pub db_failures: u64,
    pub last_upload_at: Option<i64>,
    pub last_error: Option<String>,
    pub last_response_status: Option<String>,
    pub tips: Vec<String>,
    pub tip_status: Option<String>,
}

impl UploadStats {
    pub fn snapshot(&self, enabled: bool) -> UploadSnapshot {
        let load = |counter: &AtomicU64| counter.load(Ordering::Relaxed);
        let last_upload_at = self.last_upload_at.load(Ordering::Relaxed);
        UploadSnapshot {
            enabled,
            uploaded: load(&self.uploaded),
            failed: load(&self.failed),
            skipped: load(&self.skipped),
            dropped: load(&self.dropped),
            pending: load(&self.pending),
            dead: load(&self.dead),
            db_failures: load(&self.db_failures),
            last_upload_at: (last_upload_at > 0).then_some(last_upload_at),
            last_error: self.last_error.read().ok().and_then(|v| v.clone()),
            last_response_status: self
                .last_response_status
                .read()
                .ok()
                .and_then(|v| v.clone()),
            tips: self.tips.read().map(|v| v.clone()).unwrap_or_default(),
            tip_status: self.tip_status.read().ok().and_then(|v| v.clone()),
        }
    }

    pub fn set_last_error(&self, error: Option<String>) {
        if let Ok(mut slot) = self.last_error.write() {
            *slot = error;
        }
    }

    pub fn set_response(&self, status: Option<String>, tips: Vec<String>) {
        if let Ok(mut slot) = self.last_response_status.write() {
            *slot = status.clone();
        }
        if let Ok(mut slot) = self.tip_status.write() {
            *slot = status;
        }
        if let Ok(mut slot) = self.tips.write() {
            *slot = tips;
        }
    }
}

/// 监听线程侧的投递句柄：只 try_send，绝不阻塞；未配置地址时直接吞掉。
/// 任何下游卡死（网络挂起、磁盘满）都不会反压到监听线程。
#[derive(Clone)]
pub struct UploadProducer {
    tx: Sender<UploadCandidate>,
    url: Arc<RwLock<String>>,
    stats: Arc<UploadStats>,
}

impl UploadProducer {
    pub(crate) fn new(
        tx: Sender<UploadCandidate>,
        url: Arc<RwLock<String>>,
        stats: Arc<UploadStats>,
    ) -> Self {
        Self { tx, url, stats }
    }

    /// 上传地址为空 = 整个上传功能关闭。
    pub fn enabled(&self) -> bool {
        self.url
            .read()
            .map(|url| !url.trim().is_empty())
            .unwrap_or(false)
    }

    pub fn emit(&self, candidate: UploadCandidate) {
        if !self.enabled() {
            return;
        }
        if self.tx.try_send(candidate).is_err() {
            let dropped = self.stats.dropped.fetch_add(1, Ordering::Relaxed) + 1;
            // 队列满只告警不阻塞：首条与每 100 条记一次，避免刷日志。
            if dropped == 1 || dropped % 100 == 0 {
                tracing::warn!("上传事件队列已满，候选事件累计丢弃 {dropped} 条");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn truncate_chars_counts_unicode_scalars() {
        assert_eq!(truncate_chars("一二三四五六", 4), "一二三四");
        assert_eq!(truncate_chars("abc", 50), "abc");
        assert_eq!(truncate_chars("🎉🎉🎉", 2), "🎉🎉");
    }

    #[test]
    fn truncate_bytes_never_splits_utf8() {
        let text = "中文字符串"; // 每字 3 字节
        let truncated = truncate_bytes(text, 4);
        assert_eq!(truncated, "中");
        assert_eq!(truncate_bytes("abc", 10), "abc");
    }

    #[test]
    fn idempotency_header_is_base64_and_handles_control_chars() {
        // GS1 条码的分隔符 0x1D、非 ASCII 文本都必须能安全入头。
        let text = "ABC\u{1d}中文";
        let header = idempotency_header(text);
        assert!(header.is_ascii());
        let decoded = BASE64.decode(&header).unwrap();
        assert_eq!(decoded, text.as_bytes());
    }

    #[test]
    fn sanitize_header_value_strips_control_and_non_ascii() {
        assert_eq!(sanitize_header_value("tok en\r\n中"), "token");
    }

    #[test]
    fn retry_delay_grows_and_caps() {
        for attempt in 1..=10 {
            let delay = retry_delay_ms(1000, 60_000, attempt);
            assert!((50..=72_000).contains(&delay));
        }
        // 高次重试收敛在上限 ±20% 抖动带内。
        for _ in 0..50 {
            let delay = retry_delay_ms(1000, 60_000, 20);
            assert!((48_000..=72_000).contains(&delay));
        }
    }

    #[test]
    fn event_ids_are_unique() {
        let a = UploadCandidate::new("A".into(), "Code128".into(), 1, 0.9, 10, 10, [0.0; 4]);
        let b = UploadCandidate::new("A".into(), "Code128".into(), 1, 0.9, 10, 10, [0.0; 4]);
        assert_ne!(a.event_id, b.event_id);
    }

    #[test]
    fn request_body_matches_contract() {
        let mut candidate = UploadCandidate::new(
            "ABC123".into(),
            "Code128".into(),
            17,
            0.92,
            1920,
            1080,
            [640.0, 220.0, 180.0, 60.0],
        );
        candidate.source = "camera".into();
        candidate.device_name = Some("Integrated Camera".into());
        let body = candidate.request_body();
        assert_eq!(body["eventId"], candidate.event_id);
        assert_eq!(body["text"], "ABC123");
        assert_eq!(body["format"], "Code128");
        assert_eq!(body["trackId"], 17);
        assert_eq!(body["source"], "camera");
        assert_eq!(body["deviceName"], "Integrated Camera");
        assert_eq!(body["frame"]["width"], 1920);
        assert_eq!(body["bbox"]["width"], 180.0);
        // 不附带条码截图：无 image 字段。
        assert!(body.get("image").is_none());
    }

    #[test]
    fn parse_response_reads_standard_shape() {
        let parsed = parse_response(
            r#"{"message":"校验通过","status":"success","data":{"notice":["tips 一","tips 二"]}}"#,
        );
        assert_eq!(parsed.message, "校验通过");
        assert_eq!(parsed.status.as_deref(), Some("success"));
        assert_eq!(parsed.tips, vec!["tips 一", "tips 二"]);
    }

    #[test]
    fn parse_response_compat_message_fields() {
        assert_eq!(parse_response(r#"{"msg":"别名"}"#).message, "别名");
        assert_eq!(parse_response(r#"{"messages":"复数"}"#).message, "复数");
        assert_eq!(
            parse_response(r#"{"data":{"message":"嵌套"}}"#).message,
            "嵌套"
        );
        assert_eq!(parse_response("not json").message, "");
    }

    #[test]
    fn parse_response_truncates_message_at_50_chars() {
        let long = "字".repeat(60);
        let body = serde_json::json!({ "message": long }).to_string();
        let parsed = parse_response(&body);
        assert_eq!(parsed.message.chars().count(), 50);
    }

    #[test]
    fn parse_response_collects_tips_in_key_order_with_caps() {
        let long_tip = "长".repeat(300);
        let body = serde_json::json!({
            "status": "warn",
            "data": {
                "b": ["b1", "b1", "b2"],
                "a": ["a1", "a2", long_tip],
            }
        })
        .to_string();
        let parsed = parse_response(&body);
        assert_eq!(parsed.status.as_deref(), Some("warn"));
        // 按 key 出现顺序：b 组先于 a 组；相邻去重 b1。
        assert_eq!(parsed.tips.len(), 5);
        assert_eq!(parsed.tips[0], "b1");
        assert_eq!(parsed.tips[1], "b2");
        assert_eq!(parsed.tips[2], "a1");
        assert_eq!(parsed.tips[3], "a2");
        // 单条 ≤200 字符。
        assert_eq!(parsed.tips[4].chars().count(), 200);
    }

    #[test]
    fn parse_response_data_message_array_goes_to_tips_not_message() {
        let parsed = parse_response(r#"{"data":{"message":["提示A","提示B"]}}"#);
        assert_eq!(parsed.message, "");
        assert_eq!(parsed.tips, vec!["提示A", "提示B"]);
    }

    #[test]
    fn parse_response_rejects_unknown_status() {
        let parsed = parse_response(r#"{"status":"weird","message":"x"}"#);
        assert_eq!(parsed.status, None);
        assert_eq!(parsed.message, "x");
    }
}
