//! 静态图片一次性扫描：整图 YOLO 检出 → 逐检出建临时 Track → ROI 解码。

use super::dedup::TextDeduplicator;
use super::inference::predict_frame;
use super::roi_decoder::{RoiDecoder, track_decode};
use crate::core::tracker::Track;
use crate::data::frame::RgbFrame;
use crate::data::monitor_types::{ImageScanResult, MonitorRequest, resolve_model_path};
use std::time::Instant;
use ultralytics_inference::{InferenceConfig, YOLOModel};

/// 静态图片一次性扫描：整图 YOLO 检出 → 逐检出建临时 Track → ROI 解码。
/// 与视频流监听复用同一条检测/解码路径（predict_frame / track_decode），
/// 但没有调度门控、关联匹配与跨帧状态：
/// - 上传图片不做识别区裁剪：整幅送入 YOLO，角落的条码也不能漏；
/// - 静态图没有"下一帧"，解码失败时原地走完 ROI 弹性阶梯
///   （冷启动 15% → 外扩 30% → 回冷启动），等价于视频里连续失败后的重试；
/// - 多帧平均降噪不适用：同一帧平均 N 次噪声不变，无收益。
/// 每次扫描独立加载模型：一次性流程不做常驻缓存，避免与监听线程争抢模型。
pub fn scan_still_image(
    request: &MonitorRequest,
    image_bytes: &[u8],
) -> Result<ImageScanResult, String> {
    request.validate()?;
    let model_path = resolve_model_path(&request.model_path);
    if !model_path.is_file() {
        return Err(format!(
            "模型文件不存在：{}（已检查项目根目录、models 和 src-tauri）",
            request.model_path
        ));
    }
    let rgb = image::load_from_memory(image_bytes)
        .map_err(|error| format!("图片解码失败（请上传 JPEG/PNG 图片）：{error}"))?
        .to_rgb8();
    let (width, height) = rgb.dimensions();
    let frame = RgbFrame {
        width,
        height,
        data: rgb.into_raw().into(),
    };

    let config = InferenceConfig::new()
        .with_confidence(request.confidence)
        .with_iou(request.iou);
    let mut model = YOLOModel::load_with_config(&model_path, config)
        .map_err(|error| format!("加载条码 ONNX 模型失败：{error}"))?;
    let mut decoder = RoiDecoder::new(model.names());
    let mut deduplicator = TextDeduplicator::default();

    let started = Instant::now();
    let detections = predict_frame(&mut model, &frame, None)?;
    let inference_ms = started.elapsed().as_millis() as u64;

    let now = Instant::now();
    let mut results = Vec::with_capacity(detections.len());
    for (index, detection) in detections.into_iter().enumerate() {
        let mut track = Track::new(index as u64 + 1, detection);
        // fail_streak 为 0 即解码成功；否则 track_decode 内部已把 roi_level 推到下一级。
        for _ in 0..3 {
            track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now);
            if track.fail_streak == 0 {
                break;
            }
        }
        results.push(track.detection);
    }
    Ok(ImageScanResult {
        width,
        height,
        inference_ms,
        detections: results,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 端到端：上传 PNG 字节 → YOLO 全图检出 → ROI 解码出文本。
    /// 依赖本地模型文件，缺失时跳过（CI 无模型环境不因此失败）。
    #[test]
    fn scan_still_image_smoke() {
        use crate::test_util::i25_image;
        use image::ImageFormat;
        use image::RgbImage;
        use std::io::Cursor;
        if !resolve_model_path("models/barcode-yolo.onnx").is_file() {
            eprintln!("跳过端到端扫描测试：未找到 barcode-yolo.onnx");
            return;
        }
        let mut canvas = RgbImage::from_pixel(640, 480, image::Rgb([255, 255, 255]));
        image::imageops::overlay(&mut canvas, &i25_image("12345670", 4, 96), 120, 200);
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(canvas)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let request = MonitorRequest {
            model_path: "models/barcode-yolo.onnx".into(),
            confidence: 0.25,
            iou: 0.45,
        };
        let result = scan_still_image(&request, &png).unwrap();
        assert_eq!((result.width, result.height), (640, 480));
        let detection = result
            .detections
            .iter()
            .find(|detection| detection.text.is_some())
            .expect("YOLO 应检出且 ROI 应解码出合成 I25 条码");
        assert_eq!(detection.text.as_deref(), Some("12345670"));
        assert_eq!(detection.format.as_deref(), Some("I25"));
    }
}
