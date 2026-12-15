//! 预览帧管线：缩放 → 画检测框 → JPEG → MJPEG 流推送 + IPC 元数据事件。

use super::preview_stream::PreviewHub;
use super::recorder::now_millis;
use crate::data::camera_types::PreviewEvent;
use crate::data::monitor_types::BarcodeDetection;
use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame;
use ffmpeg_next::software::scaling::{
    context::Context as ScalingContext, flag::Flags as ScalingFlags,
};
use image::codecs::jpeg::JpegEncoder;
use image::{Rgb, RgbImage};
use imageproc::drawing::{draw_hollow_polygon_mut, draw_hollow_rect_mut};
use imageproc::point::Point;
use imageproc::rect::Rect;
use tauri::{AppHandle, Emitter};

// HUD 预览缩到 640 宽：像素量约为 1080p 的 1/9，JPEG 编码开销同比例下降。
const PREVIEW_MAX_WIDTH: u32 = 640;

/// 图像经 MJPEG 流直连前端 `<img>`，IPC 事件只带尺寸与时间戳供 HUD 展示。
pub(super) fn publish_preview(
    hub: &PreviewHub,
    app: &AppHandle,
    rgb: &[u8],
    width: u32,
    height: u32,
    detections: &[BarcodeDetection],
) {
    let scale = if width > PREVIEW_MAX_WIDTH {
        PREVIEW_MAX_WIDTH as f32 / width as f32
    } else {
        1.0
    };
    let preview_width = ((width as f32 * scale).round() as u32).max(1);
    let preview_height = ((height as f32 * scale).round() as u32).max(1);
    // image::imageops::resize 的 Triangle 采样在 1080p→640x360 下约 78ms，
    // swscale 的 SIMD 路径约 1-2ms，周期性预览不应占满帧预算。
    let mut preview = if scale < 1.0 {
        match downscale_rgb24(rgb, width, height, preview_width, preview_height) {
            Ok(image) => image,
            Err(error) => {
                eprintln!("缩放摄像头预览失败：{error}");
                return;
            }
        }
    } else {
        RgbImage::from_raw(width, height, rgb.to_vec()).expect("RGB 预览缓冲区大小必须匹配分辨率")
    };
    for detection in detections {
        draw_detection_outline(&mut preview, detection, scale);
    }
    let mut jpeg = Vec::with_capacity(preview_width as usize * preview_height as usize / 2);
    let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 72);
    if let Err(error) = encoder.encode(
        preview.as_raw(),
        preview_width,
        preview_height,
        image::ExtendedColorType::Rgb8,
    ) {
        eprintln!("生成摄像头预览失败：{error}");
        return;
    }
    let event = PreviewEvent {
        width: preview_width,
        height: preview_height,
        captured_at_ms: now_millis().unwrap_or_default(),
    };
    hub.publish(jpeg);
    if let Err(error) = app.emit("camera-preview", event) {
        eprintln!("发送预览元数据失败：{error}");
    }
}

/// 实时预览是后端绘制的 JPEG：OBB 必须在这里按四角点画多边形，
/// 普通 Detect/Pose 才回退为轴对齐矩形。
fn draw_detection_outline(preview: &mut RgbImage, detection: &BarcodeDetection, scale: f32) {
    if detection.width < 1.0 || detection.height < 1.0 {
        return;
    }
    let color = Rgb([255, 59, 48]);
    if let Some(corners) = detection.corners {
        let points = corners.map(|point| Point::new(point[0] * scale, point[1] * scale));
        draw_hollow_polygon_mut(preview, &points, color);
    } else {
        draw_hollow_rect_mut(
            preview,
            Rect::at(
                (detection.x * scale).round() as i32,
                (detection.y * scale).round() as i32,
            )
            .of_size(
                ((detection.width * scale).round() as u32).max(1),
                ((detection.height * scale).round() as u32).max(1),
            ),
            color,
        );
    }
}

/// swscale 的 SIMD 缩放：1080p→640x360 约 1-2ms，替代 image::imageops::resize（约 78ms）。
fn downscale_rgb24(
    rgb: &[u8],
    width: u32,
    height: u32,
    preview_width: u32,
    preview_height: u32,
) -> Result<RgbImage, ffmpeg_next::Error> {
    let mut scaler = ScalingContext::get(
        Pixel::RGB24,
        width,
        height,
        Pixel::RGB24,
        preview_width,
        preview_height,
        ScalingFlags::BILINEAR,
    )?;

    let mut input = frame::Video::new(Pixel::RGB24, width, height);
    let row_len = width as usize * 3;
    let input_stride = input.stride(0);
    copy_rows(
        rgb,
        row_len,
        input.data_mut(0),
        input_stride,
        row_len,
        height as usize,
    );

    let mut output = frame::Video::new(Pixel::RGB24, preview_width, preview_height);
    scaler.run(&input, &mut output)?;

    let preview_row_len = preview_width as usize * 3;
    let mut scaled = vec![0; preview_row_len * preview_height as usize];
    copy_rows(
        output.data(0),
        output.stride(0),
        &mut scaled,
        preview_row_len,
        preview_row_len,
        preview_height as usize,
    );
    Ok(RgbImage::from_raw(preview_width, preview_height, scaled)
        .expect("缩放后的 RGB 缓冲区大小必须匹配预览分辨率"))
}

fn copy_rows(
    source: &[u8],
    source_stride: usize,
    dest: &mut [u8],
    dest_stride: usize,
    row_len: usize,
    rows: usize,
) {
    for y in 0..rows {
        dest[y * dest_stride..y * dest_stride + row_len]
            .copy_from_slice(&source[y * source_stride..y * source_stride + row_len]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    #[test]
    fn preview_draws_obb_as_polygon() {
        let detection = BarcodeDetection::from_corners(
            [[50.0, 80.0], [80.0, 50.0], [50.0, 20.0], [20.0, 50.0]],
            0.9,
            0,
            "barcode".into(),
            100,
            100,
        );
        let mut preview = RgbImage::from_pixel(50, 50, Rgb([255, 255, 255]));
        draw_detection_outline(&mut preview, &detection, 0.5);

        assert_eq!(preview.get_pixel(25, 10).0, [255, 59, 48]);
        assert_eq!(preview.get_pixel(10, 10).0, [255, 255, 255]);
        assert_eq!(preview.get_pixel(25, 25).0, [255, 255, 255]);
    }

    #[test]
    fn bench_nv12_decode_and_preview_cost() {
        use nokhwa::Buffer;
        use nokhwa::pixel_format::RgbFormat;
        use nokhwa::utils::{FrameFormat, Resolution};

        let (width, height) = (1920u32, 1080u32);
        let mut nv12 = vec![0u8; (width * height * 3 / 2) as usize];
        for (index, byte) in nv12[..(width * height) as usize].iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        nv12[(width * height) as usize..].fill(128);

        let buffer = Buffer::new(Resolution::new(width, height), &nv12, FrameFormat::NV12);
        let mut rgb = vec![0u8; (width * height * 3) as usize];
        let rounds = 5u32;
        let mut decode_total = Duration::ZERO;
        for _ in 0..rounds {
            let started = Instant::now();
            buffer
                .decode_image_to_buffer::<RgbFormat>(&mut rgb)
                .unwrap();
            decode_total += started.elapsed();
        }
        eprintln!("nv12->rgb 1080p 平均: {:?}", decode_total / rounds);

        let started = Instant::now();
        let preview = downscale_rgb24(&rgb, width, height, 640, 360).unwrap();
        eprintln!("swscale 1080p->640x360: {:?}", started.elapsed());

        let started = Instant::now();
        let mut jpeg = Vec::new();
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, 72);
        encoder
            .encode(preview.as_raw(), 640, 360, image::ExtendedColorType::Rgb8)
            .unwrap();
        eprintln!("jpeg 640x360: {:?}", started.elapsed());
    }
}
