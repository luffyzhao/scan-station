use crate::monitor::MonitorStatus;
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

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OpenCameraRequest {
    pub index: u32,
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
        if !(16..=7680).contains(&self.width) || !(16..=4320).contains(&self.height) {
            return Err("分辨率必须在 16x16 到 7680x4320 之间".into());
        }
        if self.width % 2 != 0 || self.height % 2 != 0 {
            return Err("H.264/yuv420p 要求宽和高都是偶数".into());
        }
        if !(1..=120).contains(&self.fps) {
            return Err("帧率必须在 1 到 120 之间".into());
        }
        Ok(())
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
            index: 0,
            width,
            height,
            fps,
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
