//! SQLite 任务表与历史表：crash-safe 队列（Q2）+ 持久幂等（L2）。
//! 连接只由 upload-worker 单线程持有；命令侧控制操作走 worker 的控制通道，不直连本模块。

use rusqlite::{Connection, OptionalExtension, params};
use std::path::Path;

const SCHEMA: &str = "
-- 历史与幂等表：一条 event 一行，success 记录是 L2 判定依据。
CREATE TABLE IF NOT EXISTS upload_records (
  idempotency_key TEXT NOT NULL,
  event_id        TEXT NOT NULL UNIQUE,
  text            TEXT NOT NULL,
  format          TEXT NOT NULL,
  status          TEXT NOT NULL,        -- success | failed | skipped | dead
  http_status     INTEGER,
  response_json   TEXT,                 -- 截断 4KB
  attempts        INTEGER NOT NULL DEFAULT 0,
  last_error      TEXT,
  created_at      INTEGER NOT NULL,     -- unix ms
  PRIMARY KEY (idempotency_key, created_at)
);
CREATE INDEX IF NOT EXISTS idx_records_success
  ON upload_records(idempotency_key, status);

-- 任务表：crash-safe 队列。dead 留在表里（保留 payload 供手动重放）；
-- failed（4xx 等终态）直接出队只留历史，不参与重放。
CREATE TABLE IF NOT EXISTS upload_queue (
  seq           INTEGER PRIMARY KEY AUTOINCREMENT,
  event_id      TEXT NOT NULL UNIQUE,
  payload_json  TEXT NOT NULL,
  status        TEXT NOT NULL,          -- pending | sending | dead
  attempts      INTEGER NOT NULL DEFAULT 0,
  next_retry_at INTEGER NOT NULL,       -- unix ms，退避到点才可取
  created_at    INTEGER NOT NULL,
  last_error    TEXT
);
CREATE INDEX IF NOT EXISTS idx_queue_ready
  ON upload_queue(status, next_retry_at, seq);
";

pub struct UploadDb {
    conn: Connection,
}

/// 从队列取出的待投递任务。
#[derive(Debug)]
pub struct QueueJob {
    pub seq: i64,
    pub event_id: String,
    pub payload_json: String,
    pub attempts: u32,
}

/// 历史/幂等记录：一条 event 一行。
pub struct HistoryRecord<'a> {
    pub idempotency_key: &'a str,
    pub event_id: &'a str,
    pub text: &'a str,
    pub format: &'a str,
    /// success | failed | skipped | dead
    pub status: &'a str,
    pub http_status: Option<u16>,
    pub response_json: Option<String>,
    pub attempts: u32,
    pub last_error: Option<String>,
    pub created_at: i64,
}

impl UploadDb {
    pub fn open(path: &Path) -> Result<Self, String> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| format!("创建上传数据库目录失败：{error}"))?;
        }
        let conn = Connection::open(path)
            .map_err(|error| format!("打开上传数据库失败（{}）：{error}", path.display()))?;
        Self::init(conn)
    }

    fn init(conn: Connection) -> Result<Self, String> {
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|error| format!("设置 WAL 模式失败：{error}"))?;
        conn.pragma_update(None, "synchronous", "NORMAL")
            .map_err(|error| format!("设置 synchronous 失败：{error}"))?;
        conn.execute_batch(SCHEMA)
            .map_err(|error| format!("初始化上传数据库表结构失败：{error}"))?;
        Ok(Self { conn })
    }

    #[cfg(test)]
    fn open_in_memory() -> Self {
        Self::init(Connection::open_in_memory().expect("内存数据库")).expect("初始化内存数据库")
    }

    /// 崩溃恢复：sending → pending。at-least-once 语义下可能重投一次，
    /// 由 L2 幂等 + 服务端 Idempotency-Key 兜住重复。
    pub fn recover_sending(&self) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE upload_queue SET status='pending' WHERE status='sending'",
                [],
            )
            .map_err(|error| format!("崩溃恢复失败：{error}"))?;
        Ok(())
    }

    /// L2 持久幂等：同一 text 已有 success 记录则不再 POST。
    pub fn has_success(&self, idempotency_key: &str) -> Result<bool, String> {
        self.conn
            .query_row(
                "SELECT 1 FROM upload_records WHERE idempotency_key=?1 AND status='success' LIMIT 1",
                params![idempotency_key],
                |_| Ok(()),
            )
            .optional()
            .map(|row| row.is_some())
            .map_err(|error| format!("查询幂等记录失败：{error}"))
    }

    pub fn enqueue(&self, event_id: &str, payload_json: &str, now_ms: i64) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO upload_queue (event_id, payload_json, status, attempts, next_retry_at, created_at)
                 VALUES (?1, ?2, 'pending', 0, ?3, ?3)",
                params![event_id, payload_json, now_ms],
            )
            .map_err(|error| format!("入队上传任务失败：{error}"))?;
        Ok(())
    }

    /// 取一个到期的 pending 任务并原子标记 sending（单线程消费者，无需事务）。
    pub fn claim_ready(&self, now_ms: i64) -> Result<Option<QueueJob>, String> {
        let job = self
            .conn
            .query_row(
                "SELECT seq, event_id, payload_json, attempts FROM upload_queue
                 WHERE status='pending' AND next_retry_at<=?1 ORDER BY seq LIMIT 1",
                params![now_ms],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
            .optional()
            .map_err(|error| format!("查询待投递任务失败：{error}"))?;
        let Some((seq, event_id, payload_json, attempts)) = job else {
            return Ok(None);
        };
        self.conn
            .execute(
                "UPDATE upload_queue SET status='sending' WHERE seq=?1",
                params![seq],
            )
            .map_err(|error| format!("标记投递中失败：{error}"))?;
        Ok(Some(QueueJob {
            seq,
            event_id,
            payload_json,
            attempts: attempts.max(0) as u32,
        }))
    }

    /// 终态出队（成功 / 4xx 失败）：历史表已留记录，队列不再保留。
    pub fn delete_job(&self, seq: i64) -> Result<(), String> {
        self.conn
            .execute("DELETE FROM upload_queue WHERE seq=?1", params![seq])
            .map_err(|error| format!("删除队列任务失败：{error}"))?;
        Ok(())
    }

    /// 可重试失败：回到 pending，带退避到点。
    pub fn reschedule(
        &self,
        seq: i64,
        attempts: u32,
        next_retry_at: i64,
        error: &str,
    ) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE upload_queue SET status='pending', attempts=?2, next_retry_at=?3, last_error=?4
                 WHERE seq=?1",
                params![seq, attempts, next_retry_at, error],
            )
            .map_err(|error| format!("回写重试状态失败：{error}"))?;
        Ok(())
    }

    /// 重试耗尽：留在队列里（status='dead'）保留 payload，等待人工重放。
    pub fn mark_dead(&self, seq: i64, attempts: u32, error: &str) -> Result<(), String> {
        self.conn
            .execute(
                "UPDATE upload_queue SET status='dead', attempts=?2, last_error=?3 WHERE seq=?1",
                params![seq, attempts, error],
            )
            .map_err(|error| format!("标记死信失败：{error}"))?;
        Ok(())
    }

    pub fn append_history(&self, record: &HistoryRecord) -> Result<(), String> {
        self.conn
            .execute(
                "INSERT INTO upload_records
                 (idempotency_key, event_id, text, format, status, http_status, response_json, attempts, last_error, created_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    record.idempotency_key,
                    record.event_id,
                    record.text,
                    record.format,
                    record.status,
                    record.http_status.map(i64::from),
                    record.response_json,
                    record.attempts,
                    record.last_error,
                    record.created_at,
                ],
            )
            .map_err(|error| format!("写入上传历史失败：{error}"))?;
        Ok(())
    }

    /// 手动重放死信：dead → pending、attempts 清零，event_id 追加 -r{ms} 后缀。
    /// 必须换新 id：records.event_id 是 UNIQUE，首次进死信时已用原 id 写过一行
    /// history，重投成功还要再写一行，不换 id 会撞唯一约束导致成功记录落不了库。
    pub fn replay_dead(&self, now_ms: i64) -> Result<u32, String> {
        let mut stmt = self
            .conn
            .prepare(
                "SELECT seq, event_id, payload_json FROM upload_queue WHERE status='dead' ORDER BY seq",
            )
            .map_err(|error| format!("查询死信失败：{error}"))?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                ))
            })
            .map_err(|error| format!("读取死信失败：{error}"))?
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| format!("读取死信失败：{error}"))?;
        let mut count = 0u32;
        for (seq, event_id, payload_json) in rows {
            let new_event_id = format!("{event_id}-r{now_ms}");
            // payload 里的 eventId 必须同步换成新 id，服务端才能区分这是重投。
            let new_payload = match serde_json::from_str::<serde_json::Value>(&payload_json) {
                Ok(mut payload) => {
                    payload["eventId"] = serde_json::Value::String(new_event_id.clone());
                    payload.to_string()
                }
                Err(_) => payload_json,
            };
            self.conn
                .execute(
                    "UPDATE upload_queue
                     SET event_id=?2, payload_json=?3, status='pending', attempts=0, next_retry_at=?4, last_error=NULL
                     WHERE seq=?1",
                    params![seq, new_event_id, new_payload, now_ms],
                )
                .map_err(|error| format!("重放死信失败：{error}"))?;
            count += 1;
        }
        Ok(count)
    }

    /// （积压中 pending+sending，死信 dead）
    pub fn counts(&self) -> Result<(u64, u64), String> {
        let pending = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM upload_queue WHERE status IN ('pending','sending')",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| format!("统计积压失败：{error}"))?;
        let dead = self
            .conn
            .query_row(
                "SELECT COUNT(*) FROM upload_queue WHERE status='dead'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map_err(|error| format!("统计死信失败：{error}"))?;
        Ok((pending.max(0) as u64, dead.max(0) as u64))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn candidate_payload(event_id: &str) -> String {
        serde_json::json!({
            "eventId": event_id,
            "text": "ABC123",
            "format": "Code128",
        })
        .to_string()
    }

    fn history<'a>(event_id: &'a str, status: &'a str, created_at: i64) -> HistoryRecord<'a> {
        HistoryRecord {
            idempotency_key: "ABC123",
            event_id,
            text: "ABC123",
            format: "Code128",
            status,
            http_status: None,
            response_json: None,
            attempts: 1,
            last_error: None,
            created_at,
        }
    }

    #[test]
    fn enqueue_claim_and_delete_roundtrip() {
        let db = UploadDb::open_in_memory();
        db.enqueue("e1", &candidate_payload("e1"), 1000).unwrap();
        // 未到点不可取。
        assert!(db.claim_ready(999).unwrap().is_none());
        let job = db.claim_ready(1000).unwrap().expect("到点应取到任务");
        assert_eq!(job.event_id, "e1");
        assert_eq!(job.attempts, 0);
        // sending 状态不会被重复取。
        assert!(db.claim_ready(1000).unwrap().is_none());
        db.delete_job(job.seq).unwrap();
        assert_eq!(db.counts().unwrap(), (0, 0));
    }

    #[test]
    fn recover_sending_resets_to_pending() {
        let db = UploadDb::open_in_memory();
        db.enqueue("e1", &candidate_payload("e1"), 1000).unwrap();
        let job = db.claim_ready(1000).unwrap().unwrap();
        assert_eq!(db.counts().unwrap().0, 1);
        db.recover_sending().unwrap();
        let reclaimed = db.claim_ready(1000).unwrap().unwrap();
        assert_eq!(reclaimed.seq, job.seq);
    }

    #[test]
    fn reschedule_honors_retry_time() {
        let db = UploadDb::open_in_memory();
        db.enqueue("e1", &candidate_payload("e1"), 1000).unwrap();
        let job = db.claim_ready(1000).unwrap().unwrap();
        db.reschedule(job.seq, 1, 5000, "boom").unwrap();
        assert!(db.claim_ready(4999).unwrap().is_none());
        let job = db.claim_ready(5000).unwrap().unwrap();
        assert_eq!(job.attempts, 1);
    }

    #[test]
    fn has_success_only_matches_success_status() {
        let db = UploadDb::open_in_memory();
        assert!(!db.has_success("ABC123").unwrap());
        db.append_history(&history("e1", "skipped", 1)).unwrap();
        assert!(!db.has_success("ABC123").unwrap());
        db.append_history(&history("e2", "success", 2)).unwrap();
        assert!(db.has_success("ABC123").unwrap());
        assert!(!db.has_success("OTHER").unwrap());
    }

    #[test]
    fn replay_dead_generates_new_event_id_and_rewrites_payload() {
        let db = UploadDb::open_in_memory();
        db.enqueue("e1", &candidate_payload("e1"), 1000).unwrap();
        let job = db.claim_ready(1000).unwrap().unwrap();
        // 重试耗尽：history 已用原 event_id 写 dead 行。
        db.mark_dead(job.seq, 3, "耗尽").unwrap();
        db.append_history(&history("e1", "dead", 2000)).unwrap();
        assert_eq!(db.counts().unwrap(), (0, 1));

        let replayed = db.replay_dead(9000).unwrap();
        assert_eq!(replayed, 1);
        assert_eq!(db.counts().unwrap(), (1, 0));
        let job = db.claim_ready(9000).unwrap().unwrap();
        assert_eq!(job.event_id, "e1-r9000");
        assert_eq!(job.attempts, 0);
        let payload: serde_json::Value = serde_json::from_str(&job.payload_json).unwrap();
        assert_eq!(payload["eventId"], "e1-r9000");

        // 重投成功：新 event_id 写 success 不撞 UNIQUE。
        db.append_history(&history("e1-r9000", "success", 9001))
            .unwrap();
        assert!(db.has_success("ABC123").unwrap());
    }

    #[test]
    fn duplicate_event_id_in_history_is_rejected() {
        // 这正是重放必须换 event_id 的原因：同 id 写两行历史会被唯一约束拒绝。
        let db = UploadDb::open_in_memory();
        db.append_history(&history("e1", "dead", 1)).unwrap();
        assert!(db.append_history(&history("e1", "success", 2)).is_err());
    }
}
