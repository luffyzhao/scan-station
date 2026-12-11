use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorRequest {
    #[serde(default = "default_model_path")]
    pub model_path: String,
    #[serde(default = "default_confidence")]
    pub confidence: f32,
    #[serde(default = "default_iou")]
    pub iou: f32,
    /// 预先配置的固定扫码子窗口（相对比例），None 表示整幅画面送入 YOLO。
    #[serde(default)]
    pub scan_window: Option<ScanWindow>,
}

/// 固定扫码子窗口，坐标基于原图相对比例（0.0 ~ 1.0）定义，适配任意分辨率。
#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanWindow {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl ScanWindow {
    /// 按当前帧真实分辨率换算为像素窗口 (x, y, width, height)，并夹取到帧范围内。
    pub fn resolve(&self, frame_width: u32, frame_height: u32) -> (u32, u32, u32, u32) {
        let max_x = frame_width as f32;
        let max_y = frame_height as f32;
        let x1 = (self.x * max_x).floor().clamp(0.0, max_x);
        let y1 = (self.y * max_y).floor().clamp(0.0, max_y);
        let x2 = ((self.x + self.width) * max_x).ceil().clamp(x1, max_x);
        let y2 = ((self.y + self.height) * max_y).ceil().clamp(y1, max_y);
        (
            x1 as u32,
            y1 as u32,
            (x2 - x1).max(1.0) as u32,
            (y2 - y1).max(1.0) as u32,
        )
    }
}

fn default_model_path() -> String {
    "models/barcode-yolo.onnx".into()
}

const fn default_confidence() -> f32 {
    0.6
}

const fn default_iou() -> f32 {
    0.45
}

impl MonitorRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.model_path.trim().is_empty() {
            return Err("请提供条码 ONNX 模型路径".into());
        }
        if !(0.0..=1.0).contains(&self.confidence) || !self.confidence.is_finite() {
            return Err("置信度必须在 0 到 1 之间".into());
        }
        if !(0.0..=1.0).contains(&self.iou) || !self.iou.is_finite() {
            return Err("IoU 必须在 0 到 1 之间".into());
        }
        if let Some(window) = &self.scan_window {
            let ratios_valid = [window.x, window.y, window.width, window.height]
                .iter()
                .all(|value| value.is_finite() && (0.0..=1.0).contains(value));
            if !ratios_valid
                || window.width <= 0.0
                || window.height <= 0.0
                || window.x + window.width > 1.0
                || window.y + window.height > 1.0
            {
                return Err("扫码子窗口必须为 0 到 1 的相对比例，且完整落在画面内".into());
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct BarcodeDetection {
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
    pub confidence: f32,
    pub class_id: usize,
    pub class_name: String,
    pub text: Option<String>,
    pub format: Option<String>,
    pub decode_latency_ms: Option<u64>,
    pub decode_error: Option<String>,
    pub duplicate: bool,
    /// 解码暂时失败时保留上一帧成功文本的标记：true 表示 text 是旧结果而非本帧解码所得。
    #[serde(default)]
    pub stale: bool,
}

impl BarcodeDetection {
    #[allow(clippy::too_many_arguments)]
    pub fn from_xyxy(
        xyxy: [f32; 4],
        confidence: f32,
        class_id: usize,
        class_name: String,
        frame_width: u32,
        frame_height: u32,
    ) -> Self {
        let max_x = frame_width as f32;
        let max_y = frame_height as f32;
        let x1 = clamp_coordinate(xyxy[0], max_x);
        let y1 = clamp_coordinate(xyxy[1], max_y);
        let x2 = clamp_coordinate(xyxy[2], max_x).max(x1);
        let y2 = clamp_coordinate(xyxy[3], max_y).max(y1);
        Self {
            x: x1,
            y: y1,
            width: x2 - x1,
            height: y2 - y1,
            confidence,
            class_id,
            class_name,
            text: None,
            format: None,
            decode_latency_ms: None,
            decode_error: None,
            duplicate: false,
            stale: false,
        }
    }
}

fn clamp_coordinate(value: f32, maximum: f32) -> f32 {
    if value.is_finite() {
        value.clamp(0.0, maximum)
    } else {
        0.0
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum MonitorMode {
    #[default]
    Yolo,
    Roi,
}

#[derive(Debug, Clone, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonitorStatus {
    pub running: bool,
    pub inference_frames: u64,
    pub roi_frames: u64,
    pub mode: MonitorMode,
    pub last_inference_ms: Option<u64>,
    pub last_error: Option<String>,
    pub detections: Vec<BarcodeDetection>,
    /// 最近一次 YOLO 触发原因（startup/track_lost/idle_probe/scene_change），便于验证门控是否生效。
    pub trigger_reason: Option<String>,
    /// 因冷却或预算保护被跳过的 YOLO 触发次数。
    pub yolo_skipped: u64,
}

#[derive(Debug, Clone)]
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    /// 帧像素共享所有权，避免在解码/推理路径上整帧拷贝。
    pub data: Arc<[u8]>,
}

pub fn resolve_model_path(value: &str) -> PathBuf {
    let input = Path::new(value.trim());
    if input.is_absolute() || input.is_file() {
        return input.to_path_buf();
    }

    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let project_dir = manifest_dir.parent().unwrap_or(manifest_dir);
    for candidate in [
        project_dir.join(input),
        project_dir.join("models").join(input),
        manifest_dir.join(input),
        manifest_dir.join("models").join(input),
    ] {
        if candidate.is_file() {
            return candidate;
        }
    }

    // 官方模型名仍交给 ultralytics-inference 自动下载。
    input.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clamps_boxes_to_frame() {
        let detection = BarcodeDetection::from_xyxy(
            [-10.0, 20.0, 700.0, 520.0],
            0.9,
            0,
            "barcode".into(),
            640,
            480,
        );
        assert_eq!(detection.x, 0.0);
        assert_eq!(detection.y, 20.0);
        assert_eq!(detection.width, 640.0);
        assert_eq!(detection.height, 460.0);
    }

    #[test]
    fn validates_monitor_configuration() {
        let valid = MonitorRequest {
            model_path: default_model_path(),
            confidence: 0.6,
            iou: 0.45,
            scan_window: None,
        };
        assert!(valid.validate().is_ok());
        assert!(
            MonitorRequest {
                model_path: String::new(),
                ..valid.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            MonitorRequest {
                confidence: 1.1,
                ..valid
            }
            .validate()
            .is_err()
        );
    }

    #[test]
    fn scan_window_resolves_against_actual_frame_size() {
        let window = ScanWindow {
            x: 0.25,
            y: 0.5,
            width: 0.5,
            height: 0.5,
        };
        // 高分辨率
        assert_eq!(window.resolve(3840, 2160), (960, 1080, 1920, 1080));
        // 低分辨率
        assert_eq!(window.resolve(640, 480), (160, 240, 320, 240));
    }

    #[test]
    fn scan_window_must_stay_inside_frame() {
        let valid = MonitorRequest {
            model_path: default_model_path(),
            confidence: 0.6,
            iou: 0.45,
            scan_window: Some(ScanWindow {
                x: 0.5,
                y: 0.0,
                width: 0.5,
                height: 1.0,
            }),
        };
        assert!(valid.validate().is_ok());
        assert!(
            MonitorRequest {
                scan_window: Some(ScanWindow {
                    x: 0.6,
                    width: 0.5,
                    ..valid.scan_window.unwrap()
                }),
                ..valid.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            MonitorRequest {
                scan_window: Some(ScanWindow {
                    width: 0.0,
                    ..valid.scan_window.unwrap()
                }),
                ..valid
            }
            .validate()
            .is_err()
        );
    }
}
