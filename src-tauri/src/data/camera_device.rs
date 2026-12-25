use super::camera_types::{CameraDevice, CameraFormatDto, OpenCameraRequest};
use nokhwa::pixel_format::RgbFormat;
use nokhwa::utils::{CameraFormat, CameraIndex, FrameFormat, RequestedFormat, RequestedFormatType};
use nokhwa::{Camera, native_api_backend, query};
use std::collections::HashSet;

pub fn list_cameras() -> Result<Vec<CameraDevice>, String> {
    let backend =
        native_api_backend().ok_or_else(|| "当前平台没有可用的原生摄像头后端".to_string())?;
    let devices = query(backend).map_err(|error| format!("枚举摄像头失败：{error}"))?;

    Ok(devices
        .into_iter()
        .enumerate()
        .map(|(position, info)| {
            let index = info.index().as_index().unwrap_or(position as u32);
            let formats = compatible_formats(index).unwrap_or_default();
            CameraDevice {
                index,
                name: info.human_name(),
                description: info.description().to_string(),
                backend: format!("{backend:?}"),
                formats,
            }
        })
        .collect())
}

fn native_compatible_formats(index: u32) -> Result<Vec<CameraFormat>, String> {
    let requested = RequestedFormat::new::<RgbFormat>(RequestedFormatType::None);
    let mut camera = Camera::new(CameraIndex::Index(index), requested)
        .map_err(|error| format!("打开摄像头 {index} 以查询格式失败：{error}"))?;
    camera
        .compatible_camera_formats()
        .map_err(|error| format!("查询摄像头 {index} 格式失败：{error}"))
}

fn compatible_formats(index: u32) -> Result<Vec<CameraFormatDto>, String> {
    let mut formats = native_compatible_formats(index)?
        .into_iter()
        .map(|format| CameraFormatDto {
            width: format.resolution().width(),
            height: format.resolution().height(),
            fps: format.frame_rate(),
            format: format!("{:?}", format.format()),
        })
        .collect::<Vec<_>>();

    let mut seen = HashSet::new();
    formats.retain(|format| {
        seen.insert((
            format.width,
            format.height,
            format.fps,
            format.format.clone(),
        ))
    });
    formats.sort_by(|left, right| {
        (left.width * left.height, left.fps, &left.format).cmp(&(
            right.width * right.height,
            right.fps,
            &right.format,
        ))
    });
    Ok(formats)
}

/// 按请求参数从设备真实格式里挑选采集格式；`index` 来自 `CameraSource::Device`。
pub fn requested_format(
    request: &OpenCameraRequest,
    index: u32,
) -> (RequestedFormat<'static>, Option<CameraFormat>) {
    // nokhwa 的 Closest 会先匹配 FrameFormat；摄像头不支持 MJPEG 时会直接失败。
    // 因此先从设备真实格式中选取，再使用 Exact，查询失败时才交给后端选择默认格式。
    let selected = native_compatible_formats(index)
        .map_err(|error| tracing::warn!("{error}，将使用摄像头默认格式"))
        .ok()
        .and_then(|formats| select_best_format(&formats, request));

    let requested = match selected {
        Some(format) => RequestedFormat::new::<RgbFormat>(RequestedFormatType::Exact(format)),
        None => RequestedFormat::new::<RgbFormat>(RequestedFormatType::None),
    };
    (requested, selected)
}

fn select_best_format(
    formats: &[CameraFormat],
    request: &OpenCameraRequest,
) -> Option<CameraFormat> {
    formats
        .iter()
        .filter(|format| {
            format.resolution().width() % 2 == 0 && format.resolution().height() % 2 == 0
        })
        .min_by_key(|format| {
            let resolution = format.resolution();
            (
                abs_diff(resolution.width(), request.width)
                    + abs_diff(resolution.height(), request.height),
                abs_diff(format.frame_rate(), request.fps),
                frame_format_rank(format.format()),
            )
        })
        .cloned()
}

const fn abs_diff(left: u32, right: u32) -> u64 {
    left.abs_diff(right) as u64
}

const fn frame_format_rank(format: FrameFormat) -> u8 {
    match format {
        FrameFormat::MJPEG => 0,
        FrameFormat::YUYV => 1,
        FrameFormat::NV12 => 2,
        FrameFormat::RAWRGB | FrameFormat::RAWBGR => 3,
        FrameFormat::GRAY => 4,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::camera_types::{CameraSource, RtspTransport};
    use nokhwa::utils::Resolution;

    fn request() -> OpenCameraRequest {
        OpenCameraRequest {
            source: CameraSource::Device { index: 0 },
            width: 640,
            height: 480,
            fps: 30,
            rtsp_transport: RtspTransport::default(),
        }
    }

    fn format(width: u32, height: u32, fps: u32, frame_format: FrameFormat) -> CameraFormat {
        CameraFormat::new(Resolution::new(width, height), frame_format, fps)
    }

    #[test]
    fn selects_non_mjpeg_format_when_mjpeg_is_unavailable() {
        let formats = vec![
            format(1280, 720, 30, FrameFormat::YUYV),
            format(640, 480, 30, FrameFormat::YUYV),
            format(640, 480, 15, FrameFormat::NV12),
        ];
        let selected = select_best_format(&formats, &request()).unwrap();
        assert_eq!(selected.resolution().width(), 640);
        assert_eq!(selected.resolution().height(), 480);
        assert_eq!(selected.frame_rate(), 30);
        assert_eq!(selected.format(), FrameFormat::YUYV);
    }

    #[test]
    fn prefers_requested_resolution_before_compression_format() {
        let formats = vec![
            format(1280, 720, 30, FrameFormat::MJPEG),
            format(640, 480, 30, FrameFormat::YUYV),
        ];
        let selected = select_best_format(&formats, &request()).unwrap();
        assert_eq!(selected.format(), FrameFormat::YUYV);
        assert_eq!(selected.resolution().width(), 640);
    }

    #[test]
    fn ignores_odd_dimensions_for_yuv420p() {
        let formats = vec![format(641, 480, 30, FrameFormat::MJPEG)];
        assert!(select_best_format(&formats, &request()).is_none());
    }
}
