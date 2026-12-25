use crate::data::camera_device::list_cameras;
use crate::data::camera_types::CameraDevice;
use crate::data::config::AppConfig;
use crate::data::encoder::warm_encoder_cache;
use crate::data::inference_device::{InferenceDevice, cpu_threads};
use crate::data::model_pool::ManagedModelPool;
use crate::data::monitor_types::{MonitorRequest, resolve_model_path};
use crate::data::rtsp::hw_support;
use crate::data::state::ManagedInit;
use serde::Serialize;
use std::fs;
use tauri::{AppHandle, Emitter};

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

/// 初始化报告，成功时随 command 返回值交给前端。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitReport {
    pub config: AppConfig,
    pub warnings: Vec<String>,
    pub cameras: Vec<CameraDevice>,
    pub model_ready: bool,
}

fn emit(app: &AppHandle, step: u8, label: &str, status: &str, detail: impl Into<String>) {
    let _ = app.emit(
        "init-progress",
        InitProgress {
            step,
            total: 5,
            label: label.into(),
            status: status.into(),
            detail: detail.into(),
        },
    );
}

/// Windows 下检查可执行文件同目录是否有 FFmpeg 运行库；其他平台视为就绪。
/// 开发与安装布局一致：DLL 都放在 exe 同级（build.rs 复制 / bundle.resources 映射）。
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
    let output_dir = crate::data::paths::recording_output_dir(app);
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
    pool: &ManagedModelPool,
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
    warm_encoder_cache();
    let mut config = AppConfig::load(app);
    let model_request = MonitorRequest::from(&config);
    let model_path = resolve_model_path(&config.model_path);
    let mut model_ready = false;
    if model_path.is_file() {
        match pool.prewarm(&model_request) {
            Ok((ms, device)) => {
                model_ready = true;
                let detail = match device {
                    InferenceDevice::Cpu => format!(
                        "条码模型已常驻，CPU 推理（{} 线程），耗时 {ms} ms",
                        cpu_threads()
                    ),
                    other => format!("条码模型已常驻，{} 推理，耗时 {ms} ms", other.label()),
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
            "未找到条码模型：{}（可编辑 config.json 修改路径）",
            config.model_path
        ));
        emit(app, 2, "资源预热", "warn", "条码模型未找到，跳过预热");
    }

    // 3. 解码能力探测：GPU 厂商只跟硬件和驱动有关，进程内探测一次并缓存。
    // 网络流据此决定硬解/软解——探测通过的厂商优先硬解，全无时直接软解，
    // 把数秒级的驱动初始化成本从首帧窗口挪到启动进度里。
    emit(app, 3, "解码能力探测", "running", "检测 GPU 硬件解码能力");
    let detail = hw_support().summary();
    emit(app, 3, "解码能力探测", "done", detail);

    // 4. 配置恢复：读取 config.json，校正非法值后回写。
    emit(app, 4, "配置恢复", "running", "读取用户配置");
    let normalized = config.normalize();
    if normalized {
        warnings.push("配置中有非法数值，已恢复为默认值".into());
    }
    if let Err(error) = config.save(app) {
        warnings.push(error);
    }
    emit(
        app,
        4,
        "配置恢复",
        if normalized { "warn" } else { "done" },
        "配置已载入",
    );

    // 5. 摄像头枚举：失败或无设备只告警，不阻塞启动（仍可用 RTSP）。
    emit(app, 5, "设备枚举", "running", "枚举本机摄像头");
    let cameras = match list_cameras() {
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
        5,
        "设备枚举",
        if cameras.is_empty() { "warn" } else { "done" },
        format!("检测到 {} 个摄像头", cameras.len()),
    );

    state.store(config.clone(), cameras.clone())?;
    state.mark_initialized();
    Ok(InitReport {
        // 脱敏：uploadToken 与 uploadDeviceSecret 绝不离开后端进程（state 缓存保留完整配置供内部使用）。
        config: config.redacted(),
        warnings,
        cameras,
        model_ready,
    })
}
