use super::monitor_types::MonitorStatus;
use crate::data::upload::UploadSnapshot;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// 通道角色决定能力边界；通道 ID 使用独立字符串，新增录制路不需要修改枚举。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum CameraRole {
    Monitor,
    Recorder,
}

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
    #[serde(default = "default_width")]
    pub width: u32,
    #[serde(default = "default_height")]
    pub height: u32,
    #[serde(default = "default_fps")]
    pub fps: u32,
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
    /// 稳定通道 ID，例如 a/b；前端不能把它当数组下标。
    pub channel_id: String,
    pub role: CameraRole,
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
    pub recording_started_at_ms: Option<u64>,
    pub last_error: Option<String>,
}

impl CameraStatus {
    pub fn for_channel(channel_id: impl Into<String>, role: CameraRole) -> Self {
        Self {
            channel_id: channel_id.into(),
            role,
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
            recording_started_at_ms: None,
            last_error: None,
        }
    }

    pub fn recording(&self) -> bool {
        self.state == CameraState::Recording
    }

    pub fn set_error(&mut self, error: impl Into<String>) {
        self.state = CameraState::Error;
        self.last_error = Some(error.into());
    }
}

impl Default for CameraStatus {
    fn default() -> Self {
        Self::for_channel("a", CameraRole::Monitor)
    }
}

/// 列表模型允许后续增加录制通道；V4 默认注册 a=monitor、b=recorder。
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkbenchStatus {
    pub channels: Vec<CameraStatus>,
    pub upload: UploadSnapshot,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingResult {
    pub path: PathBuf,
    pub encoded_frames: u64,
    pub dropped_frames: u64,
    pub duration_ms: u64,
    pub segment_count: u64,
}

impl RecordingResult {
    pub fn started(path: PathBuf) -> Self {
        Self {
            path,
            encoded_frames: 0,
            dropped_frames: 0,
            duration_ms: 0,
            segment_count: 1,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PreviewEvent {
    pub channel_id: String,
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
        assert!(
            rtsp_request("rtsp://192.168.1.10:8554/live")
                .validate()
                .is_ok()
        );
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
        assert_eq!((rtsp.width, rtsp.height), (640, 480));
    }

    #[test]
    fn channel_ids_are_not_limited_to_an_enum() {
        let status = CameraStatus::for_channel("record-c", CameraRole::Recorder);
        let value = serde_json::to_value(status).unwrap();
        assert_eq!(value["channelId"], "record-c");
        assert_eq!(value["role"], "recorder");
        assert_eq!(value["state"], "idle");
        assert!(value.get("recordingStartedAtMs").is_some());
    }

    #[test]
    fn role_uses_stable_lowercase_wire_values() {
        assert_eq!(
            serde_json::to_string(&CameraRole::Monitor).unwrap(),
            "\"monitor\""
        );
        assert_eq!(
            serde_json::to_string(&CameraRole::Recorder).unwrap(),
            "\"recorder\""
        );
        assert_eq!(
            serde_json::from_str::<CameraRole>("\"recorder\"").unwrap(),
            CameraRole::Recorder
        );
    }
}
