use crate::camera::{self, CameraDevice};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, MutexGuard};
use tauri::{AppHandle, Emitter, Manager};

/// 初始化阶段展示给用户的步骤状态。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitProgress {
    pub step: u8,
    pub total: u8,
    pub label: String,
    /// running / done / warn / error
    pub status: String,
    pub detail: String,
}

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
}

fn default_model_path() -> String {
    "models/barcode-yolo.onnx".into()
}
fn default_confidence() -> f32 {
    0.6
}
fn default_iou() -> f32 {
    0.45
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            model_path: default_model_path(),
            confidence: default_confidence(),
            iou: default_iou(),
            rtsp_url: String::new(),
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
        let text =
            serde_json::to_string_pretty(self).map_err(|error| format!("序列化配置失败：{error}"))?;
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

/// 初始化报告，成功时随 command 返回值交给前端。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitReport {
    pub config: AppConfig,
    pub warnings: Vec<String>,
    pub cameras: Vec<CameraDevice>,
    pub model_ready: bool,
}

#[derive(Default)]
struct InitCache {
    initialized: AtomicBool,
    config: Option<AppConfig>,
    cameras: Vec<CameraDevice>,
}

/// 全局初始化状态：标记是否完成，并缓存配置与设备列表供主窗口直接取用。
#[derive(Clone, Default)]
pub struct ManagedInit(std::sync::Arc<Mutex<InitCache>>);

impl ManagedInit {
    pub fn is_initialized(&self) -> bool {
        self.0
            .lock()
            .map(|cache| cache.initialized.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    pub fn mark_initialized(&self) {
        if let Ok(cache) = self.0.lock() {
            cache.initialized.store(true, Ordering::Release);
        }
    }

    pub fn config(&self) -> Option<AppConfig> {
        self.0.lock().ok().and_then(|cache| cache.config.clone())
    }

    pub fn cameras(&self) -> Vec<CameraDevice> {
        self.0
            .lock()
            .map(|cache| cache.cameras.clone())
            .unwrap_or_default()
    }

    fn cache(&self) -> Result<MutexGuard<'_, InitCache>, String> {
        self.0.lock().map_err(|_| "初始化状态锁已损坏".to_string())
    }

    fn store(&self, config: AppConfig, cameras: Vec<CameraDevice>) -> Result<(), String> {
        let mut cache = self.cache()?;
        cache.config = Some(config);
        cache.cameras = cameras;
        Ok(())
    }
}

fn emit(app: &AppHandle, step: u8, label: &str, status: &str, detail: impl Into<String>) {
    let _ = app.emit(
        "init-progress",
        InitProgress {
            step,
            total: 4,
            label: label.into(),
            status: status.into(),
            detail: detail.into(),
        },
    );
}

/// Windows 下检查可执行文件同目录是否有 FFmpeg 运行库；其他平台视为就绪。
fn ffmpeg_runtime_ready() -> bool {
    #[cfg(target_os = "windows")]
    {
        let Ok(exe) = std::env::current_exe() else {
            return false;
        };
        let Some(dir) = exe.parent() else {
            return false;
        };
        std::fs::read_dir(dir)
            .ok()
            .map(|entries| {
                entries.filter_map(Result::ok).any(|entry| {
                    let name = entry.file_name().to_string_lossy().to_string();
                    name.starts_with("avcodec-") && name.ends_with(".dll")
                })
            })
            .unwrap_or(false)
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}

fn check_recording_dir(app: &AppHandle) -> Result<(), String> {
    let video_dir = app
        .path()
        .video_dir()
        .unwrap_or_else(|_| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    let output_dir = video_dir.join("LuffyWorkstation").join("recordings");
    fs::create_dir_all(&output_dir).map_err(|error| format!("创建录像目录失败：{error}"))?;
    let probe = output_dir.join(".write-test");
    fs::write(&probe, b"ok").map_err(|error| format!("录像目录不可写：{error}"))?;
    let _ = fs::remove_file(probe);
    Ok(())
}

/// 执行全部初始化步骤。必须在阻塞线程里调用：模型加载与设备枚举都可能耗时数秒。
pub fn run(
    app: &AppHandle,
    state: &ManagedInit,
    pool: &crate::monitor::ManagedModelPool,
) -> Result<InitReport, String> {
    let mut warnings: Vec<String> = Vec::new();

    // 1. 环境与依赖：录像目录可写 + FFmpeg 运行库。
    emit(app, 1, "环境与依赖自检", "running", "检查录像目录与运行库");
    if let Err(error) = check_recording_dir(app) {
        emit(app, 1, "环境与依赖自检", "error", error.clone());
        return Err(error);
    }
    if !ffmpeg_runtime_ready() {
        warnings.push("未检测到 FFmpeg 运行库（avcodec-*.dll），录制可能不可用".into());
    }
    emit(
        app,
        1,
        "环境与依赖自检",
        if warnings.is_empty() { "done" } else { "warn" },
        "录像目录可写，运行库状态已确认",
    );

    // 2. 资源预热：编码器探测 + 模型加载并常驻缓存。
    emit(app, 2, "资源预热", "running", "预热编码器并加载条码模型");
    crate::video::warm_encoder_cache();
    let mut config = AppConfig::load(app);
    let model_request = crate::monitor::MonitorRequest {
        model_path: config.model_path.clone(),
        confidence: config.confidence,
        iou: config.iou,
    };
    let model_path = crate::monitor::resolve_model_path(&config.model_path);
    let mut model_ready = false;
    if model_path.is_file() {
        match pool.prewarm(&model_request) {
            Ok((ms, device)) => {
                model_ready = true;
                let detail = match device {
                    crate::monitor::InferenceDevice::Cpu => format!(
                        "条码模型已常驻，CPU 推理（{} 线程），耗时 {ms} ms",
                        crate::monitor::cpu_threads()
                    ),
                    other => format!(
                        "条码模型已常驻，{} 推理，耗时 {ms} ms",
                        other.label()
                    ),
                };
                emit(app, 2, "资源预热", "done", detail);
            }
            Err(error) => {
                warnings.push(error);
                emit(app, 2, "资源预热", "warn", "条码模型存在但无法加载");
            }
        }
    } else {
        warnings.push(format!(
            "未找到条码模型：{}（可在页面中修改路径）",
            config.model_path
        ));
        emit(app, 2, "资源预热", "warn", "条码模型未找到，跳过预热");
    }

    // 3. 配置恢复：读取 config.json，校正非法值后回写。
    emit(app, 3, "配置恢复", "running", "读取用户配置");
    let normalized = config.normalize();
    if normalized {
        warnings.push("配置中有非法数值，已恢复为默认值".into());
    }
    if let Err(error) = config.save(app) {
        warnings.push(error);
    }
    emit(
        app,
        3,
        "配置恢复",
        if normalized { "warn" } else { "done" },
        "配置已载入",
    );

    // 4. 摄像头枚举：失败或无设备只告警，不阻塞启动（仍可用 RTSP）。
    emit(app, 4, "设备枚举", "running", "枚举本机摄像头");
    let cameras = match camera::list_cameras() {
        Ok(list) => list,
        Err(error) => {
            warnings.push(error);
            Vec::new()
        }
    };
    if cameras.is_empty() {
        warnings.push("未检测到本机摄像头，可使用 RTSP 信号源".into());
    }
    emit(
        app,
        4,
        "设备枚举",
        if cameras.is_empty() { "warn" } else { "done" },
        format!("检测到 {} 个摄像头", cameras.len()),
    );

    state.store(config.clone(), cameras.clone())?;
    state.mark_initialized();
    Ok(InitReport {
        config,
        warnings,
        cameras,
        model_ready,
    })
}
