//! 上传 worker：Q1 内存队列消费 → L2 持久幂等 → POST → 落库，单线程串行，独占 SQLite 连接。
//! 硬约束：
//! - 监听线程只经 UploadProducer.try_send 进 Q1，任何下游故障都不反压；
//! - DB 连接仅本线程持有，命令侧控制操作（重放死信/关停）走控制通道串行执行；
//! - HTTP 2xx 即"投递成功"，业务 status 只影响展示与播报（成功边界，勿改）；
//! - 播报只在终态：成功播回包 message、幂等命中播 uploaded_message、
//!   终态失败播 failed_message、转死信播 dead_message；中间次重试不播报（避免刷屏）。

use super::voice::{self, VoiceSink};
use crate::data::config::AppConfig;
use crate::data::upload::{
    ParsedResponse, RESPONSE_BODY_MAX_BYTES, UploadCandidate, UploadProducer, UploadSnapshot,
    UploadStats, idempotency_header, now_unix_ms, parse_response, retry_delay_ms,
    sanitize_header_value, truncate_bytes,
};
use crate::data::upload_db::{HistoryRecord, QueueJob, UploadDb};
use crate::data::upload_sign::{
    HEADER_DEVICE_ID, HEADER_NONCE, HEADER_SIGNATURE, HEADER_TIMESTAMP, next_nonce, sign_request,
    url_path_and_query,
};
use crossbeam_channel::{Receiver, Sender, bounded};
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::Duration;

/// 控制消息：命令线程不直连 DB，一律经此通道串行到 worker。
pub enum UploadControl {
    ReplayDead,
    Shutdown,
}

/// worker 启动时固化的配置快照：除 URL 外的手改项重启生效（产品文档 §7）。
struct WorkerConfig {
    timeout_ms: u64,
    max_attempts: u32,
    retry_base_ms: u64,
    retry_max_ms: u64,
    db_fail_open: bool,
    token: String,
    /// 本机机器码（设备身份），启动时固化；绝不回前端、不进日志。
    device_id: String,
    /// 服务端按机器码下发的设备签名密钥，启动时固化；绝不回前端、不进日志。
    device_secret: String,
    uploaded_message: String,
    failed_message: String,
    dead_message: String,
}

impl WorkerConfig {
    fn from(config: &AppConfig, device_id: String) -> Self {
        Self {
            timeout_ms: config.upload_timeout_ms,
            max_attempts: config.upload_max_attempts,
            retry_base_ms: config.upload_retry_base_ms,
            retry_max_ms: config.upload_retry_max_ms,
            db_fail_open: config.upload_db_fail_open,
            token: sanitize_header_value(&config.upload_token),
            device_id,
            device_secret: config.upload_device_secret.clone(),
            uploaded_message: config.uploaded_message.clone(),
            failed_message: config.upload_failed_message.clone(),
            dead_message: config.upload_dead_message.clone(),
        }
    }
}

/// Tauri 托管的上传门面：命令层拿 producer / 快照 / 热更新 URL。
/// Arc 内胆可克隆，便于命令层把句柄带进阻塞闭包（与 ManagedCamera 同模式）。
#[derive(Clone)]
pub struct ManagedUpload(Arc<UploadShared>);

struct UploadShared {
    data_tx: Sender<UploadCandidate>,
    control_tx: Sender<UploadControl>,
    url: Arc<RwLock<String>>,
    stats: Arc<UploadStats>,
    worker: Mutex<Option<JoinHandle<()>>>,
    /// 启动时是否已固化设备密钥与机器码（供界面展示，绝不返回密钥本身）。
    signing_active: bool,
}

impl ManagedUpload {
    /// 永远成功：线程实在起不来就降级为空壳（事件丢弃计数、重放报错），
    /// 上传是附加链路，绝不能拖死主功能。
    pub fn start(db_path: PathBuf, config: &AppConfig, device_id: String) -> Self {
        let (data_tx, data_rx) = bounded(config.upload_queue_capacity.max(16));
        let (control_tx, control_rx) = bounded(8);
        let url = Arc::new(RwLock::new(config.upload_url.clone()));
        let stats = Arc::new(UploadStats::default());
        let voice = voice::start(config);
        let worker_config = WorkerConfig::from(config, device_id);
        let signing_active = !worker_config.device_secret.is_empty()
            && !worker_config.device_id.is_empty();
        let worker = {
            let url = Arc::clone(&url);
            let stats = Arc::clone(&stats);
            thread::Builder::new()
                .name("upload-worker".into())
                .spawn(move || {
                    run(
                        db_path,
                        worker_config,
                        data_rx,
                        control_rx,
                        url,
                        stats,
                        voice,
                    );
                })
                .map_err(|error| tracing::error!("启动上传线程失败：{error}（上传功能已降级）"))
                .ok()
        };
        if worker.is_none() {
            // 接收端随 drop 断开：emit 会走丢弃计数，replay 会返回错误。
            stats.set_last_error(Some("上传线程启动失败".into()));
        }
        Self(Arc::new(UploadShared {
            data_tx,
            control_tx,
            url,
            stats,
            worker: Mutex::new(worker),
            signing_active,
        }))
    }

    /// 运行中的上传线程是否启用了设备加签（供界面展示）。
    pub fn signing_enabled(&self) -> bool {
        self.0.signing_active
    }

    pub fn producer(&self) -> UploadProducer {
        UploadProducer::new(
            self.0.data_tx.clone(),
            Arc::clone(&self.0.url),
            Arc::clone(&self.0.stats),
        )
    }

    /// URL 热更新：worker 每次 POST 前读当前值，已入队任务发往新地址。
    pub fn set_url(&self, url: String) {
        if let Ok(mut current) = self.0.url.write() {
            *current = url;
        }
    }

    /// 手动重放死信：控制消息发给 worker 串行执行，命令线程不直连 DB。
    pub fn replay_dead(&self) -> Result<(), String> {
        self.0
            .control_tx
            .try_send(UploadControl::ReplayDead)
            .map_err(|_| "上传线程忙或已停止，请稍后重试".to_string())
    }

    pub fn snapshot(&self) -> UploadSnapshot {
        let enabled = self
            .0
            .url
            .read()
            .map(|url| !url.trim().is_empty())
            .unwrap_or(false);
        self.0.stats.snapshot(enabled)
    }

    /// 应用退出：通知 worker 收尾，最多等 2 秒；未完成的任务留在 pending，
    /// sending 状态由下次启动的崩溃恢复重置重投。
    pub fn shutdown(&self) {
        self.0.shutdown();
    }
}

impl UploadShared {
    fn shutdown(&self) {
        let _ = self.control_tx.try_send(UploadControl::Shutdown);
        let Some(join) = self.worker.lock().ok().and_then(|mut handle| handle.take()) else {
            return;
        };
        let (done_tx, done_rx) = bounded::<()>(1);
        let _ = thread::Builder::new()
            .name("upload-worker-join".into())
            .spawn(move || {
                let _ = join.join();
                let _ = done_tx.send(());
            });
        if done_rx.recv_timeout(Duration::from_secs(2)).is_err() {
            tracing::warn!("上传线程退出超时（2s），剩余任务留在队列，下次启动恢复");
        }
    }
}

impl Drop for UploadShared {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// POST 结果三分：成功（含 2xx 但业务 status=error，只展示不重试）、
/// 可重试（网络/超时/5xx/429）、终态失败（其余 4xx，大概率请求本身有问题）。
enum PostOutcome {
    Success {
        http_status: u16,
        body: String,
    },
    Retryable {
        reason: String,
        retry_after_ms: Option<u64>,
    },
    Terminal {
        http_status: u16,
        reason: String,
        body: String,
    },
}

fn read_body(response: ureq::Response) -> String {
    use std::io::Read;
    let mut bytes = Vec::new();
    let _ = response
        .into_reader()
        .take(RESPONSE_BODY_MAX_BYTES as u64 + 1)
        .read_to_end(&mut bytes);
    truncate_bytes(&String::from_utf8_lossy(&bytes), RESPONSE_BODY_MAX_BYTES)
}

fn post(url: &str, config: &WorkerConfig, payload: &serde_json::Value, text: &str) -> PostOutcome {
    // 序列化一次：签名对象与实际发送的字节严格一致，避免字段顺序/转义变化导致验签失败。
    let Ok(body) = serde_json::to_vec(payload) else {
        return PostOutcome::Terminal {
            http_status: 400,
            reason: "上传请求体序列化失败".into(),
            body: String::new(),
        };
    };
    let idempotency = idempotency_header(text);
    let mut request = ureq::post(url)
        .timeout(Duration::from_millis(config.timeout_ms))
        .set("Idempotency-Key", &idempotency)
        .set("Content-Type", "application/json");
    if !config.token.is_empty() {
        request = request.set("Authorization", &format!("Bearer {}", config.token));
    }
    // 配置了设备密钥才启用加签；空密钥维持原有 Bearer Token 模式，平滑升级。
    if !config.device_secret.is_empty() && !config.device_id.is_empty() {
        let path = url_path_and_query(url);
        match sign_request(
            &config.device_secret,
            &config.device_id,
            "POST",
            &path,
            now_unix_ms(),
            &next_nonce(),
            &idempotency,
            &body,
        ) {
            Ok(signature) => {
                request = request
                    .set(HEADER_DEVICE_ID, &signature.device_id)
                    .set(HEADER_TIMESTAMP, &signature.timestamp)
                    .set(HEADER_NONCE, &signature.nonce)
                    .set(HEADER_SIGNATURE, &signature.signature);
            }
            Err(error) => {
                tracing::error!("上传请求加签失败：{error}");
                return PostOutcome::Terminal {
                    http_status: 401,
                    reason: format!("请求加签失败：{error}"),
                    body: String::new(),
                };
            }
        }
    }
    match request.send_bytes(&body) {
        Ok(response) => PostOutcome::Success {
            http_status: response.status(),
            body: read_body(response),
        },
        Err(ureq::Error::Status(code, response)) => {
            let retry_after_ms = response
                .header("Retry-After")
                .and_then(|value| value.parse::<u64>().ok())
                .map(|seconds| seconds.saturating_mul(1000));
            let body = read_body(response);
            match code {
                429 => PostOutcome::Retryable {
                    reason: "HTTP 429 限流".into(),
                    retry_after_ms,
                },
                400..=499 => PostOutcome::Terminal {
                    http_status: code,
                    reason: format!("HTTP {code}（客户端错误，不重试）"),
                    body,
                },
                _ => PostOutcome::Retryable {
                    reason: format!("HTTP {code}"),
                    retry_after_ms: None,
                },
            }
        }
        Err(ureq::Error::Transport(error)) => PostOutcome::Retryable {
            reason: format!("网络/超时错误：{error}"),
            retry_after_ms: None,
        },
    }
}

fn note_db_failure(stats: &UploadStats, error: &str) {
    stats.db_failures.fetch_add(1, Ordering::Relaxed);
    stats.set_last_error(Some(truncate_bytes(error, 200)));
    tracing::error!("上传数据库故障：{error}");
}

/// 连续重复抑制：与上一次提交的条码文本相同则丢弃，否则记住本次文本。
/// 只看"相邻两次"——A→B→A 的第三个 A 不算重复，仍走正常链路（持久幂等另行判断）。
/// 状态由 worker 单线程独占，无需加锁；重启后重置（跨重启去重交给 DB 的 has_success）。
fn drop_if_consecutive_duplicate(
    last_upload_post: &mut Option<String>,
    text: &str,
    stats: &UploadStats,
) -> bool {
    if last_upload_post.as_deref() == Some(text) {
        let dropped = stats.dropped.fetch_add(1, Ordering::Relaxed) + 1;
        // 首条与每 100 条记一次，避免连续刷屏。用 {:?} 转义 GS1 控制字符。
        if dropped == 1 || dropped % 100 == 0 {
            tracing::warn!("连续重复条码 {text:?}，丢弃候选事件（累计丢弃 {dropped} 条）");
        }
        true
    } else {
        *last_upload_post = Some(text.to_string());
        false
    }
}

fn refresh_counts(db: Option<&UploadDb>, stats: &UploadStats) {
    if let Some(db) = db
        && let Ok((pending, dead)) = db.counts()
    {
        stats.pending.store(pending, Ordering::Relaxed);
        stats.dead.store(dead, Ordering::Relaxed);
    }
}

fn current_url(url: &RwLock<String>) -> String {
    url.read()
        .map(|url| url.trim().to_string())
        .unwrap_or_default()
}

fn try_reopen(db: &mut Option<UploadDb>, db_path: &Path, stats: &UploadStats) {
    if db.is_some() {
        return;
    }
    match UploadDb::open(db_path) {
        Ok(opened) => {
            if let Err(error) = opened.recover_sending() {
                note_db_failure(stats, &format!("崩溃恢复失败：{error}"));
            }
            *db = Some(opened);
            stats.set_last_error(None);
            tracing::info!("上传数据库已恢复");
        }
        Err(error) => note_db_failure(stats, &error),
    }
}

fn apply_parsed(parsed: &ParsedResponse, stats: &UploadStats, voice: &VoiceSink) {
    if parsed.message.is_empty() && parsed.status.is_none() && parsed.tips.is_empty() {
        // 2xx 但响应体解析失败：仍算投递成功，记解析告警，不重试。
        tracing::warn!("上传响应无法解析（视为投递成功）");
    }
    stats.set_response(parsed.status.clone(), parsed.tips.clone());
    if !parsed.message.is_empty() {
        voice.speak(&parsed.message);
    }
}

/// DB 不可写时的直投（fail-open）：不持久化、不重试，投递结果只进统计与播报。
/// 直投失败即终态（没有重试），一律播 failed_message。
fn post_without_queue(
    candidate: &UploadCandidate,
    url: &str,
    config: &WorkerConfig,
    stats: &UploadStats,
    voice: &VoiceSink,
) {
    if url.is_empty() {
        return;
    }
    let payload = candidate.request_body();
    match post(url, config, &payload, &candidate.text) {
        PostOutcome::Success { body, .. } => {
            stats.uploaded.fetch_add(1, Ordering::Relaxed);
            stats.last_upload_at.store(now_unix_ms(), Ordering::Relaxed);
            let parsed = parse_response(&body);
            apply_parsed(&parsed, stats, voice);
        }
        PostOutcome::Retryable { reason, .. } | PostOutcome::Terminal { reason, .. } => {
            stats.failed.fetch_add(1, Ordering::Relaxed);
            stats.set_last_error(Some(reason));
            voice.speak(&config.failed_message);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_candidate(
    candidate: UploadCandidate,
    db: &mut Option<UploadDb>,
    db_path: &Path,
    config: &WorkerConfig,
    url: &RwLock<String>,
    stats: &UploadStats,
    voice: &VoiceSink,
    backlog: &mut Vec<UploadCandidate>,
) {
    if db.is_none() {
        try_reopen(db, db_path, stats);
    }
    if db.is_none() {
        // DB 不可用：fail-open 直投；fail-closed 暂存等恢复（有界，超出按丢弃计数）。
        if config.db_fail_open {
            post_without_queue(&candidate, &current_url(url), config, stats, voice);
        } else if backlog.len() < 256 {
            backlog.push(candidate);
        } else {
            stats.dropped.fetch_add(1, Ordering::Relaxed);
        }
        return;
    }

    // DB 操作失败后的去向：fail-open 直投；fail-closed 暂存。
    enum Fallback {
        None,
        DirectPost,
        Backlog,
    }
    let mut fallback = Fallback::None;
    let mut db_broken = false;
    {
        let db = db.as_ref().expect("上面已确认可用");
        // L2 持久幂等：同 text 已有 success → 写 skipped 历史 + 播报"已上传"，不 POST。
        match db.has_success(&candidate.text) {
            Ok(true) => {
                if let Err(error) = db.append_history(&HistoryRecord {
                    idempotency_key: &candidate.text,
                    event_id: &candidate.event_id,
                    text: &candidate.text,
                    format: &candidate.format,
                    status: "skipped",
                    http_status: None,
                    response_json: None,
                    attempts: 0,
                    last_error: None,
                    created_at: now_unix_ms(),
                }) {
                    note_db_failure(stats, &error);
                    db_broken = true;
                }
                stats.skipped.fetch_add(1, Ordering::Relaxed);
                voice.speak(&config.uploaded_message);
            }
            Ok(false) => {
                let payload = candidate.request_body().to_string();
                if let Err(error) = db.enqueue(&candidate.event_id, &payload, now_unix_ms()) {
                    note_db_failure(stats, &error);
                    db_broken = true;
                    fallback = if config.db_fail_open {
                        Fallback::DirectPost
                    } else {
                        Fallback::Backlog
                    };
                }
            }
            Err(error) => {
                note_db_failure(stats, &error);
                db_broken = true;
                fallback = if config.db_fail_open {
                    Fallback::DirectPost
                } else {
                    Fallback::Backlog
                };
            }
        }
    }
    if db_broken {
        *db = None;
    }
    match fallback {
        Fallback::DirectPost => {
            post_without_queue(&candidate, &current_url(url), config, stats, voice);
        }
        Fallback::Backlog => backlog.push(candidate),
        Fallback::None => {}
    }
    refresh_counts(db.as_ref(), stats);
}

fn process_job(
    job: QueueJob,
    db: &UploadDb,
    url: &str,
    config: &WorkerConfig,
    stats: &UploadStats,
    voice: &VoiceSink,
) {
    let payload: serde_json::Value =
        serde_json::from_str(&job.payload_json).unwrap_or_else(|_| serde_json::json!({}));
    let text = payload
        .get("text")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let format = payload
        .get("format")
        .and_then(serde_json::Value::as_str)
        .unwrap_or("");
    let attempts = job.attempts + 1;
    let make_history = |status: &'static str,
                        http_status: Option<u16>,
                        body: Option<String>,
                        error: Option<String>| {
        HistoryRecord {
            idempotency_key: text,
            event_id: &job.event_id,
            text,
            format,
            status,
            http_status,
            response_json: body,
            attempts,
            last_error: error.map(|e| truncate_bytes(&e, 500)),
            created_at: now_unix_ms(),
        }
    };

    // 队列任务（含死信重放）同样过持久幂等：入队之后同文本可能已成功上传
    // （重放死信时尤其常见），此时直接跳过，不重复 POST。
    match db.has_success(text) {
        Ok(true) => {
            if let Err(error) = db.append_history(&make_history("skipped", None, None, None)) {
                note_db_failure(stats, &error);
            }
            if let Err(error) = db.delete_job(job.seq) {
                note_db_failure(stats, &error);
            }
            stats.skipped.fetch_add(1, Ordering::Relaxed);
            voice.speak(&config.uploaded_message);
            refresh_counts(Some(db), stats);
            return;
        }
        Ok(false) => {}
        Err(error) => note_db_failure(stats, &error),
    }

    match post(url, config, &payload, text) {
        // 成功边界：HTTP 2xx 即投递成功，业务 status=error 只影响展示与播报。
        PostOutcome::Success { http_status, body } => {
            if let Err(error) = db.append_history(&make_history(
                "success",
                Some(http_status),
                Some(body.clone()),
                None,
            )) {
                note_db_failure(stats, &error);
            }
            if let Err(error) = db.delete_job(job.seq) {
                note_db_failure(stats, &error);
            }
            stats.uploaded.fetch_add(1, Ordering::Relaxed);
            stats.last_upload_at.store(now_unix_ms(), Ordering::Relaxed);
            stats.set_last_error(None);
            let parsed = parse_response(&body);
            apply_parsed(&parsed, stats, voice);
        }
        PostOutcome::Retryable {
            reason,
            retry_after_ms,
        } => {
            if attempts >= config.max_attempts {
                // 重试耗尽 → 死信：留在队列保留 payload（供人工重放），写历史，不阻塞后续任务。
                if let Err(error) = db.mark_dead(job.seq, attempts, &reason) {
                    note_db_failure(stats, &error);
                }
                if let Err(error) =
                    db.append_history(&make_history("dead", None, None, Some(reason.clone())))
                {
                    note_db_failure(stats, &error);
                }
                stats.set_last_error(Some(reason.clone()));
                tracing::error!("上传重试耗尽转死信（{}）：{reason}", job.event_id);
                voice.speak(&config.dead_message);
            } else {
                let delay = retry_after_ms.unwrap_or_else(|| {
                    retry_delay_ms(config.retry_base_ms, config.retry_max_ms, attempts)
                });
                let next_retry_at = now_unix_ms() + delay as i64;
                if let Err(error) = db.reschedule(job.seq, attempts, next_retry_at, &reason) {
                    note_db_failure(stats, &error);
                }
                stats.set_last_error(Some(reason));
            }
        }
        PostOutcome::Terminal {
            http_status,
            reason,
            body,
        } => {
            if let Err(error) = db.append_history(&make_history(
                "failed",
                Some(http_status),
                Some(body),
                Some(reason.clone()),
            )) {
                note_db_failure(stats, &error);
            }
            if let Err(error) = db.delete_job(job.seq) {
                note_db_failure(stats, &error);
            }
            stats.failed.fetch_add(1, Ordering::Relaxed);
            stats.set_last_error(Some(reason.clone()));
            tracing::error!("上传终态失败（{}）：{reason}", job.event_id);
            voice.speak(&config.failed_message);
        }
    }
    refresh_counts(Some(db), stats);
}

#[allow(clippy::too_many_arguments)]
fn run(
    db_path: PathBuf,
    config: WorkerConfig,
    data_rx: Receiver<UploadCandidate>,
    control_rx: Receiver<UploadControl>,
    url: Arc<RwLock<String>>,
    stats: Arc<UploadStats>,
    voice: VoiceSink,
) {
    let mut db = match UploadDb::open(&db_path) {
        Ok(db) => {
            if let Err(error) = db.recover_sending() {
                note_db_failure(&stats, &format!("崩溃恢复失败：{error}"));
            }
            Some(db)
        }
        Err(error) => {
            note_db_failure(&stats, &error);
            None
        }
    };
    refresh_counts(db.as_ref(), &stats);
    // fail-closed 且 DB 不可用时的暂存（有界，超出按丢弃计数）。
    let mut backlog: Vec<UploadCandidate> = Vec::new();
    // 连续重复抑制的"上一次提交文本"，worker 独占。
    let mut last_upload_post: Option<String> = None;
    let mut shutdown = false;

    while !shutdown {
        while let Ok(control) = control_rx.try_recv() {
            match control {
                UploadControl::Shutdown => shutdown = true,
                UploadControl::ReplayDead => match db.as_ref() {
                    Some(db) => match db.replay_dead(now_unix_ms()) {
                        Ok(count) => {
                            if count > 0 {
                                tracing::info!("已重放 {count} 条死信");
                            }
                            refresh_counts(Some(db), &stats);
                        }
                        Err(error) => note_db_failure(&stats, &error),
                    },
                    None => note_db_failure(&stats, "数据库不可用，无法重放死信"),
                },
            }
        }
        if shutdown {
            break;
        }

        while let Ok(candidate) = data_rx.try_recv() {
            if drop_if_consecutive_duplicate(&mut last_upload_post, &candidate.text, &stats) {
                continue;
            }
            handle_candidate(
                candidate,
                &mut db,
                &db_path,
                &config,
                &url,
                &stats,
                &voice,
                &mut backlog,
            );
        }
        // fail-closed 暂存：DB 恢复后先补入队再消费。
        if db.is_some() && !backlog.is_empty() {
            let buffered = std::mem::take(&mut backlog);
            for candidate in buffered {
                handle_candidate(
                    candidate,
                    &mut db,
                    &db_path,
                    &config,
                    &url,
                    &stats,
                    &voice,
                    &mut backlog,
                );
            }
        }

        let url_now = current_url(&url);
        if !url_now.is_empty() {
            if db.is_none() {
                try_reopen(&mut db, &db_path, &stats);
            }
            // 先取结果再动 db，避免借用冲突。
            let claim = db.as_ref().map(|db| db.claim_ready(now_unix_ms()));
            match claim {
                Some(Ok(Some(job))) => {
                    if let Some(db) = db.as_ref() {
                        process_job(job, db, &url_now, &config, &stats, &voice);
                    }
                }
                Some(Ok(None)) => {}
                Some(Err(error)) => {
                    note_db_failure(&stats, &format!("取任务失败：{error}"));
                    db = None;
                }
                None => {}
            }
            refresh_counts(db.as_ref(), &stats);
        }

        // 200ms tick：兼顾关停响应、退避到点与新候选到达；未配置地址时仅保活。
        if let Ok(candidate) = data_rx.recv_timeout(Duration::from_millis(200)) {
            if drop_if_consecutive_duplicate(&mut last_upload_post, &candidate.text, &stats) {
                continue;
            }
            handle_candidate(
                candidate,
                &mut db,
                &db_path,
                &config,
                &url,
                &stats,
                &voice,
                &mut backlog,
            );
        }
    }
    tracing::info!("上传线程已退出，未完成任务留在队列，下次启动恢复");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;

    /// 本地 mock HTTP server：读请求头与 body，回固定响应，最后把请求与结果汇总返回。
    fn mock_server(config: &WorkerConfig, status_line: &'static str, body: &'static str) -> Vec<String> {
        use std::sync::mpsc;
        let (tx, rx) = mpsc::channel();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/upload", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut request_head = Vec::new();
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                request_head.push(line.trim_end().to_string());
            }
            let length = request_head
                .iter()
                .find_map(|line| {
                    line.to_ascii_lowercase()
                        .strip_prefix("content-length: ")
                        .and_then(|value| value.parse::<usize>().ok())
                })
                .unwrap_or(0);
            let mut body_bytes = vec![0u8; length];
            reader.read_exact(&mut body_bytes).unwrap();
            request_head.push(String::from_utf8_lossy(&body_bytes).into_owned());
            let response = format!(
                "{status_line}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            reader.get_mut().write_all(response.as_bytes()).unwrap();
            tx.send(request_head).unwrap();
        });
        let payload = serde_json::json!({"eventId":"e1","text":"ABC123","format":"Code128"});
        let outcome = post(&url, config, &payload, "ABC123");
        let mut head = rx.recv().unwrap();
        let summary = match outcome {
            PostOutcome::Success { http_status, body } => format!("success:{http_status}:{body}"),
            PostOutcome::Retryable { reason, .. } => format!("retry:{reason}"),
            PostOutcome::Terminal {
                http_status,
                reason,
                ..
            } => format!("terminal:{http_status}:{reason}"),
        };
        head.push(summary);
        head
    }

    /// 取一条已入队任务的落库结果，便于断言 worker 走的是哪条分支。
    fn claimed_job(db: &UploadDb, event_id: &str) -> QueueJob {
        let payload = serde_json::json!({"eventId":event_id,"text":"ABC123","format":"Code128"});
        db.enqueue(event_id, &payload.to_string(), now_unix_ms())
            .unwrap();
        db.claim_ready(now_unix_ms())
            .unwrap()
            .expect("到点应取到任务")
    }

    fn test_worker_config(max_attempts: u32) -> WorkerConfig {
        // AppConfig 含旧版私有迁移字段，不能用结构体更新语法，改在 default 上赋值。
        let mut config = AppConfig::default();
        config.upload_max_attempts = max_attempts;
        config.upload_retry_base_ms = 1;
        config.upload_retry_max_ms = 1;
        WorkerConfig::from(&config, String::new())
    }

    fn open_test_db() -> (PathBuf, UploadDb) {
        static TEST_DB_SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = TEST_DB_SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!(
            "upload-worker-voice-{}-{}-{}.sqlite3",
            std::process::id(),
            now_unix_ms(),
            seq
        ));
        let db = UploadDb::open(&path).unwrap();
        (path, db)
    }

    fn remove_test_db(path: &Path) {
        for suffix in ["", "-wal", "-shm"] {
            let _ = std::fs::remove_file(format!("{}{}", path.display(), suffix));
        }
    }

    /// 收下一条播报；超时视为"没有播报"。
    fn next_speech(rx: &crossbeam_channel::Receiver<String>) -> Option<String> {
        rx.recv_timeout(Duration::from_millis(500)).ok()
    }

    #[test]
    fn terminal_failure_speaks_failed_message() {
        let (path, db) = open_test_db();
        let job = claimed_job(&db, "e-terminal");
        let (voice, rx) = VoiceSink::for_test();
        let stats = UploadStats::default();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/upload", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let _ = stream.read(&mut buf);
            stream
                .write_all(
                    b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        let config = test_worker_config(3);
        process_job(job, &db, &url, &config, &stats, &voice);
        assert_eq!(next_speech(&rx).as_deref(), Some("上传失败"));
        assert_eq!(stats.failed.load(Ordering::Relaxed), 1);
        assert_eq!(db.counts().unwrap(), (0, 0));
        drop(db);
        remove_test_db(&path);
    }

    #[test]
    fn retry_exhausted_to_dead_letter_is_announced() {
        let (path, db) = open_test_db();
        let job = claimed_job(&db, "e-dead");
        let (voice, rx) = VoiceSink::for_test();
        let stats = UploadStats::default();
        let config = test_worker_config(1);
        // 连接被拒 + 已达最大次数 → 死信。
        process_job(
            job,
            &db,
            "http://127.0.0.1:59998/upload",
            &config,
            &stats,
            &voice,
        );
        assert_eq!(next_speech(&rx).as_deref(), Some("上传失败，已转死信"));
        assert_eq!(stats.dead.load(Ordering::Relaxed), 1);
        assert_eq!(db.counts().unwrap(), (0, 1));
        drop(db);
        remove_test_db(&path);
    }

    #[test]
    fn scheduled_retry_is_not_announced() {
        let (path, db) = open_test_db();
        let job = claimed_job(&db, "e-retry");
        let (voice, rx) = VoiceSink::for_test();
        let stats = UploadStats::default();
        // 还有重试额度：只退避重排，不播报（避免中间次失败刷屏）。
        process_job(
            job,
            &db,
            "http://127.0.0.1:59998/upload",
            &test_worker_config(3),
            &stats,
            &voice,
        );
        assert_eq!(next_speech(&rx), None);
        assert_eq!(stats.dead.load(Ordering::Relaxed), 0);
        assert_eq!(db.counts().unwrap(), (1, 0));
        drop(db);
        remove_test_db(&path);
    }

    #[test]
    fn consecutive_duplicate_is_dropped_but_interleaved_is_kept() {
        let stats = UploadStats::default();
        let mut last: Option<String> = None;

        // 首次提交：记住，不丢弃。
        assert!(!drop_if_consecutive_duplicate(&mut last, "A", &stats));
        assert_eq!(last.as_deref(), Some("A"));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 0);

        // 紧邻的相同文本：丢弃，last 不变。
        assert!(drop_if_consecutive_duplicate(&mut last, "A", &stats));
        assert_eq!(last.as_deref(), Some("A"));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 1);

        // 连续多个相同都丢。
        assert!(drop_if_consecutive_duplicate(&mut last, "A", &stats));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 2);

        // 换成 B：记住，不丢弃。
        assert!(!drop_if_consecutive_duplicate(&mut last, "B", &stats));
        assert_eq!(last.as_deref(), Some("B"));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 2);

        // A→B→A 的第三个 A 不是相邻重复：保留。
        assert!(!drop_if_consecutive_duplicate(&mut last, "A", &stats));
        assert_eq!(last.as_deref(), Some("A"));
        assert_eq!(stats.dropped.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn job_with_prior_success_is_skipped_not_posted() {
        let (path, db) = open_test_db();
        let job = claimed_job(&db, "e-skip");
        // 同文本已有成功记录：死信重放时该文本后来已被扫过并上传成功的场景。
        db.append_history(&HistoryRecord {
            idempotency_key: "ABC123",
            event_id: "e-prior",
            text: "ABC123",
            format: "Code128",
            status: "success",
            http_status: Some(200),
            response_json: None,
            attempts: 1,
            last_error: None,
            created_at: now_unix_ms(),
        })
        .unwrap();
        let (voice, rx) = VoiceSink::for_test();
        let stats = UploadStats::default();
        // 故意给一个不可达的地址：真发 POST 必然失败，用来证明根本没发。
        process_job(
            job,
            &db,
            "http://127.0.0.1:59998/upload",
            &test_worker_config(3),
            &stats,
            &voice,
        );
        assert_eq!(next_speech(&rx).as_deref(), Some("已上传"));
        assert_eq!(stats.skipped.load(Ordering::Relaxed), 1);
        assert_eq!(stats.uploaded.load(Ordering::Relaxed), 0);
        assert_eq!(stats.failed.load(Ordering::Relaxed), 0);
        assert_eq!(db.counts().unwrap(), (0, 0));
        drop(db);
        remove_test_db(&path);
    }

    #[test]
    fn post_success_sends_headers_and_parses_body() {
        let mut config = test_worker_config(3);
        config.token = "test-token".into();
        let head = mock_server(
            &config,
            "HTTP/1.1 200 OK",
            r#"{"message":"校验通过","status":"success","data":{"notice":["提示"]}}"#,
        );
        assert!(head.iter().any(|line| line.starts_with("POST /upload")));
        assert!(
            head.iter()
                .any(|line| line.eq_ignore_ascii_case("authorization: Bearer test-token"))
        );
        // 幂等键是 Base64(text)。
        assert!(head.iter().any(|line| {
            line.eq_ignore_ascii_case(&format!(
                "idempotency-key: {}",
                idempotency_header("ABC123")
            ))
        }));
        // body 原文送达。
        assert!(head.iter().any(|line| line.contains(r#""text":"ABC123""#)));
        let summary = head.last().unwrap();
        assert!(summary.starts_with("success:200:"));
        let parsed = parse_response(summary.trim_start_matches("success:200:"));
        assert_eq!(parsed.message, "校验通过");
        assert_eq!(parsed.tips, vec!["提示"]);
    }

    #[test]
    fn post_500_is_retryable_and_401_is_terminal() {
        let config = test_worker_config(3);
        let head = mock_server(&config, "HTTP/1.1 500 Internal Server Error", "{}");
        assert!(head.last().unwrap().starts_with("retry:HTTP 500"));

        let head = mock_server(&config, "HTTP/1.1 401 Unauthorized", "{}");
        assert!(head.last().unwrap().starts_with("terminal:401:"));
    }

    #[test]
    fn post_signed_request_sends_verifiable_signature_headers() {
        let mut config = test_worker_config(3);
        config.device_id = "0123-4567-89AB-CDEF".into();
        config.device_secret = "device-secret-from-admin".into();
        let head = mock_server(&config, "HTTP/1.1 200 OK", "{}");
        let header = |name: &str| {
            head.iter()
                .find(|line| line.to_ascii_lowercase().starts_with(name))
                .and_then(|line| line.get(name.len()..))
                .expect("签名头应存在")
                .to_string()
        };
        assert_eq!(header("x-device-id: "), "0123-4567-89AB-CDEF");
        let timestamp = header("x-timestamp: ").trim().parse::<i64>().unwrap();
        let nonce = header("x-nonce: ").trim().to_string();
        let signature = header("x-signature: ").trim().to_string();
        // head 末尾追加了 outcome 摘要，body 是倒数第二条。
        let body = head[head.len() - 2].as_bytes();
        let expected = sign_request(
            &config.device_secret,
            &config.device_id,
            "POST",
            "/upload",
            timestamp,
            &nonce,
            &idempotency_header("ABC123"),
            body,
        )
        .unwrap();
        assert_eq!(signature, expected.signature);
        assert!(head.last().unwrap().starts_with("success:200:"));
    }

    #[test]
    fn post_429_reads_retry_after() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let mut reader = BufReader::new(stream);
            let mut content_length = 0;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                if line == "\r\n" || line.is_empty() {
                    break;
                }
                if let Some(value) = line
                    .to_ascii_lowercase()
                    .strip_prefix("content-length:")
                {
                    content_length = value.trim().parse::<usize>().unwrap();
                }
            }
            // Windows 上未读完整请求就关闭 socket 可能产生 RST，让客户端丢失 429 响应。
            let mut body = vec![0u8; content_length];
            reader.read_exact(&mut body).unwrap();
            reader
                .get_mut()
                .write_all(
                    b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
        });
        let outcome = post(
            &url,
            &test_worker_config(3),
            &serde_json::json!({"text":"x"}),
            "x",
        );
        match outcome {
            PostOutcome::Retryable {
                reason,
                retry_after_ms,
            } => {
                assert_eq!(reason, "HTTP 429 限流");
                assert_eq!(retry_after_ms, Some(7000));
            }
            _ => panic!("429 应判为可重试"),
        }
    }

    #[test]
    fn connection_refused_is_retryable() {
        // 挑一个几乎不可能被占用的端口。
        let mut config = test_worker_config(3);
        config.timeout_ms = 1000;
        let outcome = post(
            "http://127.0.0.1:59998/",
            &config,
            &serde_json::json!({"text":"x"}),
            "x",
        );
        assert!(matches!(outcome, PostOutcome::Retryable { .. }));
    }
}
