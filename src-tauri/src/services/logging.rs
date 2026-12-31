//! 统一 tracing：控制台 + 按天/大小滚动文件 + 当前进程日志缓存（供运行日志 UI）。

use chrono::Local;
use serde::Serialize;
use std::collections::VecDeque;
use std::fs::{File, OpenOptions};
use std::io::{self, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tauri::{AppHandle, Manager};
use tracing::field::{Field, Visit};
use tracing::{Event, Subscriber};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::{Layer, Registry};

const MAX_LOG_FILE_BYTES: u64 = 10 * 1024 * 1024;
const MAX_UI_LOGS: usize = 500;
const LOG_PAGE_SIZE: usize = 200;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogEntry {
    pub seq: u64,
    pub timestamp_ms: i64,
    pub time: String,
    pub level: String,
    pub target: String,
    pub message: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LogBatch {
    pub entries: Vec<LogEntry>,
    /// 缓存环绕或首次读取时，前端应清空旧列表再写入本批数据。
    pub reset: bool,
}

#[derive(Default)]
struct LogStore {
    sequence: AtomicU64,
    entries: Mutex<VecDeque<LogEntry>>,
}

impl LogStore {
    fn push(&self, mut entry: LogEntry) {
        let mut entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        entry.seq = self.sequence.fetch_add(1, Ordering::Relaxed) + 1;
        entries.push_back(entry);
        while entries.len() > MAX_UI_LOGS {
            entries.pop_front();
        }
    }

    fn read(&self, after: u64) -> LogBatch {
        let entries = self
            .entries
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        let reset = after == 0
            || entries
                .front()
                .is_some_and(|entry| entry.seq > after.saturating_add(1));
        let mut selected = entries
            .iter()
            .filter(|entry| entry.seq > after)
            .cloned()
            .collect::<Vec<_>>();
        if after == 0 && selected.len() > LOG_PAGE_SIZE {
            selected = selected.split_off(selected.len() - LOG_PAGE_SIZE);
        } else if selected.len() > LOG_PAGE_SIZE {
            selected.truncate(LOG_PAGE_SIZE);
        }
        LogBatch {
            entries: selected,
            reset,
        }
    }
}

#[derive(Default)]
struct EventVisitor {
    message: String,
    fields: Vec<String>,
}

impl Visit for EventVisitor {
    fn record_debug(&mut self, field: &Field, value: &dyn std::fmt::Debug) {
        if field.name() == "message" {
            self.message = format!("{value:?}");
        } else {
            self.fields.push(format!("{}={value:?}", field.name()));
        }
    }

    fn record_str(&mut self, field: &Field, value: &str) {
        if field.name() == "message" {
            self.message = value.to_string();
        } else {
            self.fields.push(format!("{}={value}", field.name()));
        }
    }
}

struct UiLogLayer {
    store: Arc<LogStore>,
}

impl<S: Subscriber> Layer<S> for UiLogLayer {
    fn on_event(&self, event: &Event<'_>, _context: Context<'_, S>) {
        let mut visitor = EventVisitor::default();
        event.record(&mut visitor);
        if !visitor.fields.is_empty() {
            visitor.message.push_str(" · ");
            visitor.message.push_str(&visitor.fields.join(" · "));
        }
        let now = Local::now();
        self.store.push(LogEntry {
            seq: 0,
            timestamp_ms: now.timestamp_millis(),
            time: now.format("%H:%M:%S%.3f").to_string(),
            level: event.metadata().level().as_str().to_string(),
            target: event.metadata().target().to_string(),
            message: visitor.message,
        });
    }
}

/// 每个文件都以日期开头；跨天或达到大小上限时新建递增序号文件。
struct RotatingLogFile {
    directory: PathBuf,
    max_bytes: u64,
    date: String,
    sequence: u32,
    size: u64,
    file: Option<BufWriter<File>>,
}

impl RotatingLogFile {
    fn new(directory: PathBuf, max_bytes: u64) -> io::Result<Self> {
        std::fs::create_dir_all(&directory)?;
        let mut writer = Self {
            directory,
            max_bytes,
            date: String::new(),
            sequence: 0,
            size: 0,
            file: None,
        };
        writer.rotate(Local::now().format("%Y-%m-%d").to_string())?;
        Ok(writer)
    }

    fn rotate(&mut self, date: String) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        self.file = None;
        self.date = date;
        self.sequence = 0;
        self.size = 0;
        self.open_next()
    }

    fn open_next(&mut self) -> io::Result<()> {
        loop {
            self.sequence = self.sequence.saturating_add(1);
            let path = self.directory.join(format!(
                "scan-station-{}-{:03}.log",
                self.date, self.sequence
            ));
            match OpenOptions::new().write(true).create_new(true).open(&path) {
                Ok(file) => {
                    self.file = Some(BufWriter::new(file));
                    self.size = 0;
                    return Ok(());
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
    }
}

impl Write for RotatingLogFile {
    fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
        let today = Local::now().format("%Y-%m-%d").to_string();
        if today != self.date {
            self.rotate(today)?;
        } else if self.size > 0 && self.size.saturating_add(buffer.len() as u64) > self.max_bytes {
            self.open_next()?;
        }
        let file = self
            .file
            .as_mut()
            .ok_or_else(|| io::Error::other("日志文件尚未打开"))?;
        file.write_all(buffer)?;
        self.size = self.size.saturating_add(buffer.len() as u64);
        Ok(buffer.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        if let Some(file) = self.file.as_mut() {
            file.flush()?;
        }
        Ok(())
    }
}

pub struct ManagedLogs {
    store: Arc<LogStore>,
    pub directory: PathBuf,
    _file_guard: tracing_appender::non_blocking::WorkerGuard,
}

impl ManagedLogs {
    pub fn read(&self, after: u64) -> LogBatch {
        self.store.read(after)
    }

    pub fn directory(&self) -> &Path {
        &self.directory
    }
}

pub fn init(app: &AppHandle) -> Result<ManagedLogs, String> {
    let directory = app
        .path()
        .app_log_dir()
        .unwrap_or_else(|_| PathBuf::from("logs"));
    let file = RotatingLogFile::new(directory.clone(), MAX_LOG_FILE_BYTES)
        .map_err(|error| format!("创建滚动日志文件失败：{error}"))?;
    let (file_writer, file_guard) = tracing_appender::non_blocking(file);
    let store = Arc::new(LogStore::default());
    let subscriber = Registry::default()
        .with(UiLogLayer {
            store: Arc::clone(&store),
        })
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(file_writer)
                .with_ansi(false),
        )
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(std::io::stdout)
                .with_ansi(false),
        );
    tracing::subscriber::set_global_default(subscriber)
        .map_err(|error| format!("初始化 tracing 失败：{error}"))?;
    Ok(ManagedLogs {
        store,
        directory,
        _file_guard: file_guard,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writer_rotates_when_size_limit_is_crossed() {
        let directory = std::env::temp_dir().join(format!(
            "scan-station-log-rotation-{}-{}",
            std::process::id(),
            Local::now().timestamp_nanos_opt().unwrap_or_default()
        ));
        let mut writer = RotatingLogFile::new(directory.clone(), 32).unwrap();
        writer.write_all(b"first-log-line\n").unwrap();
        writer
            .write_all(b"second-log-line-crossing-limit\n")
            .unwrap();
        writer.flush().unwrap();
        let mut names = std::fs::read_dir(&directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect::<Vec<_>>();
        names.sort();
        assert_eq!(names.len(), 2);
        assert!(names[0].ends_with("-001.log"));
        assert!(names[1].ends_with("-002.log"));
        drop(writer);
        let _ = std::fs::remove_dir_all(directory);
    }

    #[test]
    fn ui_store_caps_history_and_marks_wraparound_reset() {
        let store = LogStore::default();
        for index in 0..(MAX_UI_LOGS + 5) {
            store.push(LogEntry {
                seq: 0,
                timestamp_ms: index as i64,
                time: "00:00:00.000".into(),
                level: "INFO".into(),
                target: "test".into(),
                message: index.to_string(),
            });
        }
        let initial = store.read(0);
        assert!(initial.reset);
        assert_eq!(initial.entries.len(), LOG_PAGE_SIZE);
        let last_seq = initial.entries.last().unwrap().seq;
        let wrapped = store.read(1);
        assert!(wrapped.reset);
        assert_eq!(store.read(last_seq).entries.len(), 0);
    }
}
