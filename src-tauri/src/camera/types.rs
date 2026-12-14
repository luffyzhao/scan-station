use crate::monitor::MonitorStatus;
use nokhwa::Buffer;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraState {
    Idle,
    Capturing,
    Recording,
    Stopping,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraFormatDto {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub format: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraDevice {
    pub index: u32,
    pub name: String,
    pub description: String,
    pub backend: String,
    pub formats: Vec<CameraFormatDto>,
}

/// 采集源：本机设备按索引打开，网络源直接给 RTSP 地址。
#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", tag = "kind")]
pub enum CameraSource {
    Device { index: u32 },
    Rtsp { url: String },
}

impl Default for CameraSource {
    fn default() -> Self {
        Self::Device { index: 0 }
    }
}

impl CameraSource {
    /// 状态栏展示用名称。RTSP 地址里的账号密码会被遮掉。
    pub fn label(&self) -> String {
        match self {
            Self::Device { index } => format!("设备 {index}"),
            Self::Rtsp { url } => format!("RTSP {}", mask_credentials(url)),
        }
    }
}

/// 隐藏 `rtsp://user:pass@host` 里的密码，避免出现在日志和界面状态里。
pub(super) fn mask_credentials(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let rest = &url[scheme_end + 3..];
    let Some(at) = rest.find('@') else {
        return url.to_string();
    };
    let authority = &rest[..at];
    let Some(colon) = authority.find(':') else {
        return url.to_string();
    };
    format!(
        "{}{}:***@{}",
        &url[..scheme_end + 3],
        &authority[..colon],
        &rest[at + 1..]
    )
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCameraRequest {
    #[serde(default)]
    pub source: CameraSource,
    /// 本机设备：打开请求；RTSP：忽略（尺寸由流决定，仅做记录）。
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    /// RTSP 下作为录制时间戳基准帧率。
    #[serde(default = "default_fps")]
    pub fps: u32,
}

/// 采集管线内的帧。本机设备保留原始 Buffer 交给 worker 解码；
/// RTSP 源已在读取线程完成解码与 RGB24 转换，避免重复解码。
pub enum SourceFrame {
    Native(Buffer),
    Network(RgbFrame),
}

/// RTSP 解码后的紧凑 RGB24 帧。
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

const fn default_width() -> u32 {
    640
}

const fn default_height() -> u32 {
    480
}

const fn default_fps() -> u32 {
    30
}

impl OpenCameraRequest {
    pub fn validate(&self) -> Result<(), String> {
        if !(1..=120).contains(&self.fps) {
            return Err("帧率必须在 1 到 120 之间".into());
        }
        match &self.source {
            CameraSource::Device { .. } => {
                if !(16..=7680).contains(&self.width) || !(16..=4320).contains(&self.height) {
                    return Err("分辨率必须在 16x16 到 7680x4320 之间".into());
                }
                if self.width % 2 != 0 || self.height % 2 != 0 {
                    return Err("H.264/yuv420p 要求宽和高都是偶数".into());
                }
                Ok(())
            }
            CameraSource::Rtsp { url } => {
                let url = url.trim();
                if url.is_empty() {
                    return Err("RTSP 地址不能为空".into());
                }
                if !(url.starts_with("rtsp://") || url.starts_with("rtsps://")) {
                    return Err("RTSP 地址必须以 rtsp:// 或 rtsps:// 开头".into());
                }
                if url.chars().any(char::is_whitespace) {
                    return Err("RTSP 地址不能包含空格".into());
                }
                Ok(())
            }
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CameraStatus {
    pub state: CameraState,
    pub monitor: MonitorStatus,
    pub device_name: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<u32>,
    pub captured_frames: u64,
    pub encoded_frames: u64,
    pub dropped_frames: u64,
    pub output_path: Option<PathBuf>,
    pub last_error: Option<String>,
}

impl Default for CameraStatus {
    fn default() -> Self {
        Self {
            state: CameraState::Idle,
            monitor: MonitorStatus::default(),
            device_name: None,
            width: None,
            height: None,
            fps: None,
            captured_frames: 0,
            encoded_frames: 0,
            dropped_frames: 0,
            output_path: None,
            last_error: None,
        }
    }
}

impl CameraStatus {
    pub fn recording(&self) -> bool {
        self.state == CameraState::Recording
    }

    pub fn set_error(&mut self, error: impl Into<String>) {
        self.state = CameraState::Error;
        self.last_error = Some(error.into());
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingResult {
    pub path: PathBuf,
    pub encoded_frames: u64,
    pub dropped_frames: u64,
    pub duration_ms: u64,
}

impl RecordingResult {
    pub fn started(path: PathBuf) -> Self {
        Self {
            path,
            encoded_frames: 0,
            dropped_frames: 0,
            duration_ms: 0,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewEvent {
    pub jpeg_base64: String,
    pub width: u32,
    pub height: u32,
    pub captured_at_ms: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn request(width: u32, height: u32, fps: u32) -> OpenCameraRequest {
        OpenCameraRequest {
            source: CameraSource::Device { index: 0 },
            width,
            height,
            fps,
        }
    }

    fn rtsp_request(url: &str) -> OpenCameraRequest {
        OpenCameraRequest {
            source: CameraSource::Rtsp { url: url.into() },
            width: 640,
            height: 480,
            fps: 30,
        }
    }

    #[test]
    fn validates_h264_dimensions_and_frame_rate() {
        assert!(request(640, 480, 30).validate().is_ok());
        assert!(request(641, 480, 30).validate().is_err());
        assert!(request(640, 479, 30).validate().is_err());
        assert!(request(640, 480, 0).validate().is_err());
        assert!(request(640, 480, 121).validate().is_err());
    }

    #[test]
    fn validates_rtsp_url_without_touching_dimensions() {
        // RTSP 的尺寸来自码流，请求里的宽高不参与校验。
        assert!(rtsp_request("rtsp://192.168.1.10:8554/live").validate().is_ok());
        assert!(rtsp_request("rtsps://host/live").validate().is_ok());
        assert!(rtsp_request("http://host/live").validate().is_err());
        assert!(rtsp_request("rtsp://host/li ve").validate().is_err());
        assert!(rtsp_request("").validate().is_err());
    }

    #[test]
    fn deserializes_tagged_camera_source() {
        let device: OpenCameraRequest =
            serde_json::from_str(r#"{"source":{"kind":"device","index":2}}"#).unwrap();
        assert_eq!(device.source, CameraSource::Device { index: 2 });

        let rtsp: OpenCameraRequest =
            serde_json::from_str(r#"{"source":{"kind":"rtsp","url":"rtsp://host/live"},"fps":25}"#)
                .unwrap();
        assert_eq!(
            rtsp.source,
            CameraSource::Rtsp {
                url: "rtsp://host/live".into()
            }
        );
        assert_eq!(rtsp.fps, 25);
        // 缺省宽高按默认值补齐，fps 缺省 30。
        assert_eq!((rtsp.width, rtsp.height), (640, 480));
    }

    #[test]
    fn masks_rtsp_credentials_in_status_label() {
        let source = CameraSource::Rtsp {
            url: "rtsp://admin:secret@192.168.31.198:8554/live".into(),
        };
        assert_eq!(
            source.label(),
            "RTSP rtsp://admin:***@192.168.31.198:8554/live"
        );
        let plain = CameraSource::Rtsp {
            url: "rtsp://192.168.31.198:8554/live".into(),
        };
        assert_eq!(plain.label(), "RTSP rtsp://192.168.31.198:8554/live");
    }

    #[test]
    fn default_status_is_idle() {
        let status = CameraStatus::default();
        assert_eq!(status.state, CameraState::Idle);
        assert!(!status.recording());
        assert_eq!(status.captured_frames, 0);
    }

    #[test]
    fn status_serializes_to_frontend_contract() {
        let value = serde_json::to_value(CameraStatus::default()).unwrap();
        assert_eq!(value["state"], "idle");
        assert!(value.get("capturedFrames").is_some());
        assert!(value.get("droppedFrames").is_some());
    }
}
