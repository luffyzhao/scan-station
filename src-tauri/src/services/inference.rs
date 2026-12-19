//! YOLO 推理执行：识别区裁剪、整图/子窗送检、检出结果映射回原帧坐标。

use crate::data::frame::RgbFrame;
use crate::data::monitor_types::BarcodeDetection;
use image::{DynamicImage, ImageBuffer, Rgb, RgbImage};
use std::sync::Arc;
use ultralytics_inference::YOLOModel;

/// 对一帧做 YOLO 检出。window 为帧像素坐标 (x, y, width, height) 的识别区子窗口
/// （固定居中、每维上限 1280，见 centered_scan_window）；None 表示整幅送检
/// （小分辨率视频帧与上传图片：角落的条码也不能漏）。
pub(super) fn predict_frame(
    model: &mut YOLOModel,
    frame: &RgbFrame,
    window: Option<(u32, u32, u32, u32)>,
) -> Result<Vec<BarcodeDetection>, String> {
    // 在共享帧缓冲上建零拷贝视图：有识别区时只拷贝窗口大小的像素，不再 clone 整帧。
    let view = ImageBuffer::<Rgb<u8>, Arc<[u8]>>::from_raw(
        frame.width,
        frame.height,
        Arc::clone(&frame.data),
    )
    .ok_or_else(|| "RGB 帧大小与分辨率不匹配".to_string())?;

    // 高分辨率下条码像素偏小易漏检，只把识别区子窗口送入 YOLO；小分辨率整幅送检。
    let (input, origin) = match window {
        Some((x, y, width, height)) => {
            let cropped = image::imageops::crop_imm(&view, x, y, width, height).to_image();
            (DynamicImage::ImageRgb8(cropped), [x as f32, y as f32])
        }
        None => (
            DynamicImage::ImageRgb8(
                RgbImage::from_raw(frame.width, frame.height, frame.data.to_vec())
                    .ok_or_else(|| "RGB 帧大小与分辨率不匹配".to_string())?,
            ),
            [0.0, 0.0],
        ),
    };

    let results = model
        .predict_image(&input, "camera-frame".into())
        .map_err(|error| format!("条码推理失败：{error}"))?;

    let mut detections = Vec::new();
    for result in &results {
        detections.extend(result_detections(result, origin, frame.width, frame.height));
    }
    Ok(detections)
}

/// 统一 Detect/Pose 的普通框与 OBB 的旋转框。OBB 同时保留四角点和最小轴对齐
/// 外接框：前者用于界面展示，后者供 Track 关联和 ROI 解码使用。
fn result_detections(
    result: &ultralytics_inference::Results,
    origin: [f32; 2],
    frame_width: u32,
    frame_height: u32,
) -> Vec<BarcodeDetection> {
    let class_name = |class_id: usize| {
        result
            .names
            .get(&class_id)
            .map_or("unknown", String::as_str)
            .to_string()
    };
    let mut detections = Vec::new();
    if let Some(obb) = &result.obb {
        let corners = obb.xyxyxyxy();
        let confidence = obb.conf();
        let classes = obb.cls();
        for index in 0..obb.len() {
            let class_id = classes[index] as usize;
            // 子窗口四角加裁剪原点偏移，映射回原始输入帧坐标系。
            let point = |corner: usize| {
                [
                    corners[[index, corner, 0]] + origin[0],
                    corners[[index, corner, 1]] + origin[1],
                ]
            };
            detections.push(BarcodeDetection::from_corners(
                [point(0), point(1), point(2), point(3)],
                confidence[index],
                class_id,
                class_name(class_id),
                frame_width,
                frame_height,
            ));
        }
    } else if let Some(boxes) = &result.boxes {
        let xyxy = boxes.xyxy();
        let confidence = boxes.conf();
        let classes = boxes.cls();
        for index in 0..boxes.len() {
            let class_id = classes[index] as usize;
            let coordinates = xyxy.row(index);
            // 子窗口坐标加裁剪原点偏移，映射回原始输入帧坐标系。
            detections.push(BarcodeDetection::from_xyxy(
                [
                    coordinates[0] + origin[0],
                    coordinates[1] + origin[1],
                    coordinates[2] + origin[0],
                    coordinates[3] + origin[1],
                ],
                confidence[index],
                class_id,
                class_name(class_id),
                frame_width,
                frame_height,
            ));
        }
    }
    detections
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::monitor_types::centered_scan_window;
    use std::collections::HashMap;

    fn inference_result() -> ultralytics_inference::Results {
        ultralytics_inference::Results::new(
            ndarray::Array3::zeros((480, 640, 3)),
            "test".into(),
            Arc::new(HashMap::from([(0, "barcode".to_string())])),
            ultralytics_inference::Speed::default(),
            (640, 640),
        )
    }

    #[test]
    fn obb_results_include_oriented_corners() {
        let mut result = inference_result();
        result.obb = Some(ultralytics_inference::Obb::new(
            ndarray::array![[
                100.0,
                100.0,
                80.0,
                40.0,
                std::f32::consts::FRAC_PI_2,
                0.9,
                0.0
            ]],
            (480, 640),
        ));

        let detections = result_detections(&result, [10.0, 20.0], 640, 480);
        assert_eq!(detections.len(), 1);
        let detection = &detections[0];
        assert!((detection.x - 90.0).abs() < 0.001);
        assert!((detection.y - 80.0).abs() < 0.001);
        assert!((detection.width - 40.0).abs() < 0.001);
        assert!((detection.height - 80.0).abs() < 0.001);
        let corners = detection.corners.expect("OBB 必须保留四角点");
        let expected = [[90.0, 160.0], [130.0, 160.0], [130.0, 80.0], [90.0, 80.0]];
        for (actual, expected) in corners.iter().zip(expected) {
            assert!((actual[0] - expected[0]).abs() < 0.001);
            assert!((actual[1] - expected[1]).abs() < 0.001);
        }
        assert_eq!(detection.confidence, 0.9);
        assert_eq!(detection.class_name, "barcode");
    }

    #[test]
    fn regular_box_results_remain_supported() {
        let mut result = inference_result();
        result.boxes = Some(ultralytics_inference::Boxes::new(
            ndarray::array![[10.0, 20.0, 110.0, 120.0, 0.8, 0.0]],
            (480, 640),
        ));

        let detections = result_detections(&result, [0.0, 0.0], 640, 480);
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].x, 10.0);
        assert_eq!(detections[0].y, 20.0);
        assert_eq!(detections[0].width, 100.0);
        assert_eq!(detections[0].height, 100.0);
        assert_eq!(detections[0].corners, None);
    }

    #[test]
    fn scan_window_detection_maps_back_to_full_frame() {
        // 2000×600 帧的居中识别区：宽超 1280 → (360, 0, 1280, 600)。
        let window = centered_scan_window(2000, 600).expect("2000×600 应裁剪识别区");
        assert_eq!(window, (360, 0, 1280, 600));
        let origin = [window.0 as f32, window.1 as f32];
        // 窗口内检出框 (10, 20, 110, 120)，加原点偏移映射回原图。
        let detection = BarcodeDetection::from_xyxy(
            [
                10.0 + origin[0],
                20.0 + origin[1],
                110.0 + origin[0],
                120.0 + origin[1],
            ],
            0.9,
            0,
            "qr".into(),
            2000,
            600,
        );
        assert_eq!(detection.x, 370.0);
        assert_eq!(detection.y, 20.0);
        assert_eq!(detection.width, 100.0);
        assert_eq!(detection.height, 100.0);
    }
}
