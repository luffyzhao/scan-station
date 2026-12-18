use std::process::Command;
use std::sync::OnceLock;
use ultralytics_inference::Device;

/// 推理后端选择结果，供模型池构造 InferenceConfig 与启动窗口展示。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InferenceDevice {
    Cuda(usize),
    Cpu,
}

impl InferenceDevice {
    pub fn to_library_device(self) -> Device {
        match self {
            Self::Cuda(index) => Device::Cuda(index),
            Self::Cpu => Device::Cpu,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Cuda(_) => "GPU (CUDA)",
            Self::Cpu => "CPU",
        }
    }
}

/// nvidia-smi 探测结果只跑一次：无 GPU 的机器不应每次加载模型都起进程。
static NVIDIA_GPU: OnceLock<bool> = OnceLock::new();

fn has_nvidia_gpu() -> bool {
    *NVIDIA_GPU.get_or_init(|| {
        let ok = Command::new("nvidia-smi")
            .arg("-L")
            .output()
            .map(|output| output.status.success() && !output.stdout.is_empty())
            .unwrap_or(false);
        if !ok {
            tracing::info!("未检测到 NVIDIA GPU（nvidia-smi 不可用），推理走 CPU");
        }
        ok
    })
}

/// CPU 推理线程数：逻辑线程的一半，至少 1。
/// 默认 0 会让 ONNX Runtime 占满所有逻辑线程，导致整机 CPU 100%，采集线程被饿死。
pub fn cpu_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| (n.get() / 2).max(1))
        .unwrap_or(2)
}

/// 选推理后端：有 NVIDIA GPU 走 CUDA:0，否则 CPU。
pub fn preferred() -> InferenceDevice {
    if has_nvidia_gpu() {
        InferenceDevice::Cuda(0)
    } else {
        InferenceDevice::Cpu
    }
}

/// 构造模型配置时调用：GPU 由驱动管理并行，不限制 intra threads；CPU 限制为一半逻辑线程。
pub fn apply(
    config: ultralytics_inference::InferenceConfig,
    device: InferenceDevice,
) -> ultralytics_inference::InferenceConfig {
    let config = config.with_device(device.to_library_device());
    match device {
        InferenceDevice::Cuda(_) => config,
        InferenceDevice::Cpu => config.with_threads(cpu_threads()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_threads_is_half_of_parallelism() {
        let expected = std::thread::available_parallelism()
            .map(|n| (n.get() / 2).max(1))
            .unwrap_or(2);
        assert_eq!(cpu_threads(), expected);
        assert!(cpu_threads() >= 1);
    }

    #[test]
    fn device_labels_are_stable() {
        assert_eq!(InferenceDevice::Cuda(0).label(), "GPU (CUDA)");
        assert_eq!(InferenceDevice::Cpu.label(), "CPU");
    }
}
