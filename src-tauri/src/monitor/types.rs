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
}

/// YOLO 识别区上限：子窗口每维最大 640 像素。
pub const MAX_SCAN_WINDOW: u32 = 640;

/// 固定居中的 YOLO 识别区：任一维超过 640 才裁剪，窗口逐维取 min(640, 帧尺寸)，
/// 如 1920×1080 → 居中 640×640，1920×360 → 居中 640×360；
/// 整幅落在 640×640 内（如 640×360）则返回 None，整帧送检。
pub fn centered_scan_window(frame_width: u32, frame_height: u32) -> Option<(u32, u32, u32, u32)> {
    if frame_width <= MAX_SCAN_WINDOW && frame_height <= MAX_SCAN_WINDOW {
        return None;
    }
    let width = frame_width.min(MAX_SCAN_WINDOW);
    let height = frame_height.min(MAX_SCAN_WINDOW);
    Some((
        (frame_width - width) / 2,
        (frame_height - height) / 2,
        width,
        height,
    ))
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
    /// OBB 四角点（原图坐标，沿边界排序）；普通 Detect/Pose 为 None。
    #[serde(skip_serializing_if = "Option::is_none")]
    pub corners: Option<[[f32; 2]; 4]>,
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
            corners: None,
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

    /// 从 OBB 四角点构造检测结果；外接框继续供 Track 关联和 ROI 解码使用。
    #[allow(clippy::too_many_arguments)]
    pub fn from_corners(
        mut corners: [[f32; 2]; 4],
        confidence: f32,
        class_id: usize,
        class_name: String,
        frame_width: u32,
        frame_height: u32,
    ) -> Self {
        for point in &mut corners {
            point[0] = clamp_coordinate(point[0], frame_width as f32);
            point[1] = clamp_coordinate(point[1], frame_height as f32);
        }
        let min = |axis: usize| {
            corners
                .iter()
                .map(|point| point[axis])
                .fold(f32::INFINITY, f32::min)
        };
        let max = |axis: usize| {
            corners
                .iter()
                .map(|point| point[axis])
                .fold(f32::NEG_INFINITY, f32::max)
        };
        let mut detection = Self::from_xyxy(
            [min(0), min(1), max(0), max(1)],
            confidence,
            class_id,
            class_name,
            frame_width,
            frame_height,
        );
        detection.corners = Some(corners);
        detection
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

/// 静态图片一次性扫描结果：整图 YOLO 检出 + 逐 ROI 解码的完整汇总。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImageScanResult {
    /// 解码后的图片真实宽高，前端据此定位检测框叠加层。
    pub width: u32,
    pub height: u32,
    /// 单次 YOLO 全图推理耗时。
    pub inference_ms: u64,
    pub detections: Vec<BarcodeDetection>,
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
    fn centered_scan_window_caps_each_dimension_at_640() {
        // 1920×1080 → 居中固定 640×640。
        assert_eq!(centered_scan_window(1920, 1080), Some((640, 220, 640, 640)));
        // 只有一维超限：另一维取整帧，如 1920×360 → 居中 640×360。
        assert_eq!(centered_scan_window(1920, 360), Some((640, 0, 640, 360)));
        // 奇数宽度居中向左取整。
        assert_eq!(centered_scan_window(641, 640), Some((0, 0, 640, 640)));
    }

    #[test]
    fn small_frame_uses_whole_image() {
        // 整幅落在 640×640 内（如 640×360）直接整帧送 YOLO。
        assert_eq!(centered_scan_window(640, 360), None);
        assert_eq!(centered_scan_window(640, 640), None);
        assert_eq!(centered_scan_window(320, 240), None);
    }
}
