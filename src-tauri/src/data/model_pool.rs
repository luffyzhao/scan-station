use super::inference_device::{self, InferenceDevice};
use super::monitor_types::{MonitorRequest, resolve_model_path};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;
use ultralytics_inference::{InferenceConfig, YOLOModel};

/// 常驻模型句柄：池与监听线程共享同一实例，推理时短暂加锁。
/// confidence/iou 在加载时固化进 InferenceConfig，因此它们是缓存键的一部分。
pub type SharedYoloModel = Arc<Mutex<YOLOModel>>;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ModelKey {
    path: String,
    confidence_bits: u32,
    iou_bits: u32,
}

impl ModelKey {
    fn from_request(request: &MonitorRequest) -> Result<Self, String> {
        request.validate()?;
        let path = resolve_model_path(&request.model_path);
        // 与监听启动一致的判定：文件不存在时，仅允许官方可下载模型名（yolo*）交给库处理。
        if !path.is_file()
            && !Path::new(&request.model_path)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("yolo"))
        {
            return Err(format!(
                "模型文件不存在：{}（已检查项目根目录、models 和 src-tauri，请放置模型或填写完整路径）",
                request.model_path
            ));
        }
        Ok(Self {
            path: path.to_string_lossy().into_owned(),
            confidence_bits: request.confidence.to_bits(),
            iou_bits: request.iou.to_bits(),
        })
    }
}

#[derive(Default)]
struct PoolState {
    models: HashMap<ModelKey, SharedYoloModel>,
    /// 实际生效的后端（CUDA 加载失败回退 CPU 后记录于此）。
    active_device: Option<InferenceDevice>,
}

/// 全局模型池：按 (路径, confidence, iou) 缓存常驻实例。
/// 启动预热填充；监听启动命中即取、未命中由命令的阻塞线程加载，不阻塞采集 worker。
#[derive(Clone, Default)]
pub struct ManagedModelPool(Arc<Mutex<PoolState>>);

impl ManagedModelPool {
    /// 实际生效的推理后端（预热后可读），供启动窗口展示。
    pub fn active_device(&self) -> InferenceDevice {
        self.0
            .lock()
            .ok()
            .and_then(|state| state.active_device)
            .unwrap_or_else(inference_device::preferred)
    }

    /// 启动预热：加载并缓存一次，返回 (耗时毫秒, 实际后端)。须在阻塞线程调用。
    pub fn prewarm(&self, request: &MonitorRequest) -> Result<(u64, InferenceDevice), String> {
        let started = Instant::now();
        self.ensure(request)?;
        Ok((started.elapsed().as_millis() as u64, self.active_device()))
    }

    /// 取模型：命中直接返回；未命中则在**调用线程**加载（调用方须保证不在采集 worker 线程）。
    /// 优先按探测到的后端加载；CUDA 失败时自动回退 CPU 并记账，避免有 GPU 但驱动/CUDA 不匹配时启动失败。
    pub fn ensure(&self, request: &MonitorRequest) -> Result<SharedYoloModel, String> {
        let key = ModelKey::from_request(request)?;
        if let Ok(state) = self.0.lock()
            && let Some(model) = state.models.get(&key)
        {
            return Ok(Arc::clone(model));
        }

        let path = resolve_model_path(&request.model_path);
        let preferred = inference_device::preferred();
        let (model, active) = match load(&path, request, preferred) {
            Ok(model) => (model, preferred),
            Err(gpu_error) if preferred == InferenceDevice::Cuda(0) => {
                tracing::warn!("CUDA 推理加载失败，回退 CPU 推理：{gpu_error}");
                (
                    load(&path, request, InferenceDevice::Cpu)?,
                    InferenceDevice::Cpu,
                )
            }
            Err(error) => return Err(error),
        };
        let shared: SharedYoloModel = Arc::new(Mutex::new(model));

        let mut state = self.0.lock().map_err(|_| "模型池锁已损坏".to_string())?;
        state.active_device = Some(active);
        Ok(state.models.entry(key).or_insert(shared).clone())
    }
}

/// 按指定后端加载模型：confidence/iou 固化进 config，线程数由后端策略决定。
fn load(
    path: &Path,
    request: &MonitorRequest,
    device: InferenceDevice,
) -> Result<YOLOModel, String> {
    let config = InferenceConfig::new()
        .with_confidence(request.confidence)
        .with_iou(request.iou);
    let config = inference_device::apply(config, device);
    YOLOModel::load_with_config(path, config)
        .map_err(|error| format!("加载条码 ONNX 模型失败（{}）：{error}", device.label()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(path: &str, conf: f32, iou: f32) -> MonitorRequest {
        MonitorRequest {
            model_path: path.into(),
            confidence: conf,
            iou,
        }
    }

    #[test]
    fn key_distinguishes_model_path_and_thresholds() {
        let a = ModelKey::from_request(&request("yolo11n.onnx", 0.6, 0.45)).unwrap();
        let same = ModelKey::from_request(&request("yolo11n.onnx", 0.6, 0.45)).unwrap();
        let other_conf = ModelKey::from_request(&request("yolo11n.onnx", 0.5, 0.45)).unwrap();
        let other_iou = ModelKey::from_request(&request("yolo11n.onnx", 0.6, 0.3)).unwrap();
        let other_path = ModelKey::from_request(&request("yolo26n.onnx", 0.6, 0.45)).unwrap();
        assert_eq!(a, same);
        assert_ne!(a, other_conf);
        assert_ne!(a, other_iou);
        assert_ne!(a, other_path);
    }

    #[test]
    fn rejects_missing_non_downloadable_model() {
        assert!(ModelKey::from_request(&request("no-such-model.onnx", 0.6, 0.45)).is_err());
    }
}
