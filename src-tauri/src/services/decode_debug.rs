//! 解码调试图落盘：成功/失败帧从原帧截 RGB 彩色图保存。
//! 仅在 debug_dir 启用时生效（默认 debug 构建开、release 关）。

use super::roi_decoder::{DecodedBarcode, RoiDecoder};
use crate::core::rotation::{crop_obb, expand_obb};
use crate::data::frame::RgbFrame;
use image::RgbImage;
use std::path::PathBuf;

/// OBB 调试截图沿四个方向各外扩的原图像素数。
const DEBUG_OBB_PADDING_PX: f32 = 10.0;

/// 调试图像保存目录：环境变量 SCAN_STATION_DEBUG_DIR 指定路径（置空则强制关闭）；
/// 未设置时 debug 构建默认保存到 target/debug-decodes/（不能放 src-tauri 根目录下：
/// tauri dev 的文件监视器会把每张新图当成代码变更触发重编译），release 构建默认关闭。
pub(crate) fn debug_dir_from_env() -> Option<PathBuf> {
    let dir = match std::env::var("SCAN_STATION_DEBUG_DIR") {
        Ok(dir) if dir.is_empty() => return None,
        Ok(dir) => PathBuf::from(dir),
        Err(_) if cfg!(debug_assertions) => PathBuf::from("target/debug-decodes"),
        Err(_) => return None,
    };
    // 监听启动时就建好目录并打印绝对路径：让"保存到哪"在终端可观测，
    // 避免惰性创建导致用户分不清"没触发保存"和"存到了别处"。
    match std::fs::create_dir_all(&dir) {
        Ok(()) => {
            let absolute = std::env::current_dir()
                .map(|cwd| cwd.join(&dir))
                .unwrap_or_else(|_| dir.clone());
            tracing::info!("条码调试图像保存目录：{}", absolute.display());
            Some(dir)
        }
        Err(error) => {
            tracing::error!("创建调试图像目录 {} 失败：{error}", dir.display());
            None
        }
    }
}

impl RoiDecoder {
    /// 开发调试：保存 YOLO 检测区域的原帧彩色图。
    /// OBB 使用四角点旋转裁剪，与前端 polygon 一致；普通框保留原矩形 ROI。
    /// 解码输入不受此影响，仍保留一维码静区与失败重试边距。
    /// 仅在 debug_dir 启用时生效；文件名带自增序号，排序即时间序。
    pub(crate) fn save_debug_roi(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        decoded: &DecodedBarcode,
        corners: Option<[[f32; 2]; 4]>,
    ) {
        let text: String = decoded
            .text
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                    c
                } else {
                    '_'
                }
            })
            .take(40)
            .collect();
        self.write_debug_crop(
            frame,
            roi,
            format!("t{track_id}_{}_{text}", decoded.format),
            corners,
        );
    }

    /// 解码失败帧落盘：t{id}_FAIL-{tag}.png；OBB 同样按四角点旋转裁剪。
    pub(super) fn save_debug_failure(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        track_id: u64,
        tag: &str,
        corners: Option<[[f32; 2]; 4]>,
    ) {
        self.write_debug_crop(frame, roi, format!("t{track_id}_FAIL-{tag}"), corners);
    }

    /// 从原帧截 RGB 彩色图落盘；OBB 四角先外扩 10px，再旋转裁剪。
    fn write_debug_crop(
        &mut self,
        frame: &RgbFrame,
        roi: (u32, u32, u32, u32),
        name: String,
        corners: Option<[[f32; 2]; 4]>,
    ) {
        let Some(dir) = &self.debug_dir else {
            return;
        };
        let corners =
            corners.map(|corners| expand_obb(corners, DEBUG_OBB_PADDING_PX).unwrap_or(corners));
        let (x, y, width, height) = if let Some(corners) = corners {
            // 保存图只服从 OBB，不复用可能已收紧或外扩的解码 ROI。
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
            let x = min(0)
                .floor()
                .clamp(0.0, frame.width.saturating_sub(1) as f32) as u32;
            let y = min(1)
                .floor()
                .clamp(0.0, frame.height.saturating_sub(1) as f32) as u32;
            let right = max(0).ceil().clamp((x + 1) as f32, frame.width as f32) as u32;
            let bottom = max(1).ceil().clamp((y + 1) as f32, frame.height as f32) as u32;
            (
                x,
                y,
                right.saturating_sub(x).max(1),
                bottom.saturating_sub(y).max(1),
            )
        } else {
            roi
        };
        let stride = frame.width as usize * 3;
        let mut pixels = Vec::with_capacity((width * height * 3) as usize);
        for row in y..y + height {
            let base = row as usize * stride + x as usize * 3;
            pixels.extend_from_slice(&frame.data[base..base + width as usize * 3]);
        }
        let Some(image) = RgbImage::from_raw(width, height, pixels) else {
            return;
        };
        let image = image::DynamicImage::ImageRgb8(image);
        let image = if let Some(corners) = corners {
            let local_corners = corners.map(|point| [point[0] - x as f32, point[1] - y as f32]);
            let rgba = image.to_rgba8();
            crop_obb(&rgba, local_corners).map_or(image, image::DynamicImage::ImageRgba8)
        } else {
            image
        };
        let path = dir.join(format!("{:05}_{name}.png", self.debug_seq));
        self.debug_seq += 1;
        if let Err(error) = image.save(&path) {
            tracing::error!("保存调试图像失败：{error}");
        }
    }
}
