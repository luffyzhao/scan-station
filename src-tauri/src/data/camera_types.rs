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
    Device {
        index: u32,
    },
    /// 网络流：rtsp/rtsps/rtmp/http(s)（HLS、HTTP-FLV）。variant 名保留 Rtsp 以兼容既有配置与前端协议。
    Rtsp {
        url: String,
    },
}

/// RTSP 传输层；仅对 rtsp:// 与 rtsps:// 生效，其他协议忽略。
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RtspTransport {
    /// 兼容性最好，走 RTSP 控制连接交织传输。
    #[default]
    Tcp,
    /// 低延迟，丢包会花屏，适合局域网专线。
    Udp,
    /// 一对多组播，需要摄像头与交换机都开通组播。
    UdpMulticast,
}

impl RtspTransport {
    /// 对应 FFmpeg `rtsp_transport` 选项的取值。
    pub fn as_ffmpeg_value(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::UdpMulticast => "udp_multicast",
        }
    }
}

impl Default for CameraSource {
    fn default() -> Self {
        Self::Device { index: 0 }
    }
}

/// 网络流支持的协议：RTSP(S)、RTMP 全家、HTTP(S)（涵盖 HLS 与 HTTP-FLV）。
const STREAM_SCHEMES: &[&str] = &[
    "rtsp", "rtsps", "rtmp", "rtmps", "rtmpe", "rtmpt", "rtmpte", "rtmpts", "http", "https",
];

/// 隐藏 `rtsp://user:pass@host` 里的密码与 http(s) 查询串里的取值（常见 token/sign 参数），
/// 避免出现在日志和界面状态里。
pub(super) fn mask_credentials(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return mask_query_values(url);
    };
    let rest = &url[scheme_end + 3..];
    let masked = match rest.find('@') {
        Some(at) => {
            let authority = &rest[..at];
            match authority.find(':') {
                Some(colon) => format!(
                    "{}{}:***@{}",
                    &url[..scheme_end + 3],
                    &authority[..colon],
                    &rest[at + 1..]
                ),
                None => url.to_string(),
            }
        }
        None => url.to_string(),
    };
    mask_query_values(&masked)
}

/// 查询串取值一律替换为 `***`：参数名保留便于排查，token/sign/key 等敏感值不外泄。
fn mask_query_values(url: &str) -> String {
    let Some(question) = url.find('?') else {
        return url.to_string();
    };
    let (base, query) = url.split_at(question);
    let masked: Vec<String> = query[1..]
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((key, _)) => format!("{key}=***"),
            None => pair.to_string(),
        })
        .collect();
    format!("{base}?{}", masked.join("&"))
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
    /// RTSP 传输层；缺省 TCP，非 RTSP 协议忽略。
    #[serde(default)]
    pub rtsp_transport: RtspTransport,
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
                    return Err("网络流地址不能为空".into());
                }
                let scheme_end = url.find("://").ok_or("网络流地址缺少协议前缀")?;
                let scheme = url[..scheme_end].to_ascii_lowercase();
                if !STREAM_SCHEMES.contains(&scheme.as_str()) {
                    return Err(
                        "网络流地址必须以 rtsp://、rtsps://、rtmp://、http:// 或 https:// 开头"
                            .into(),
                    );
                }
                if url.chars().any(char::is_whitespace) {
                    return Err("网络流地址不能包含空格".into());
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
    /// 持续无帧的连接状态；与 state 分离，断连时仍能识别并收尾活动录制。
    pub disconnected: bool,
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
            disconnected: false,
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
pub struct CameraConnectionEvent {
    pub channel_id: String,
    pub disconnected: bool,
    pub last_error: Option<String>,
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
            rtsp_transport: RtspTransport::default(),
        }
    }

    fn rtsp_request(url: &str) -> OpenCameraRequest {
        OpenCameraRequest {
            source: CameraSource::Rtsp { url: url.into() },
            width: 640,
            height: 480,
            fps: 30,
            rtsp_transport: RtspTransport::default(),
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
    fn validates_stream_url_without_touching_dimensions() {
        assert!(
            rtsp_request("rtsp://192.168.1.10:8554/live")
                .validate()
                .is_ok()
        );
        assert!(rtsp_request("rtsps://host/live").validate().is_ok());
        assert!(rtsp_request("RTSP://HOST/live").validate().is_ok());
        assert!(rtsp_request("rtmp://host/app/stream").validate().is_ok());
        assert!(rtsp_request("rtmps://host/app/stream").validate().is_ok());
        // HLS 与 HTTP-FLV 都走 http(s)。
        assert!(
            rtsp_request("https://host/live/index.m3u8")
                .validate()
                .is_ok()
        );
        assert!(rtsp_request("http://host/live.flv").validate().is_ok());
        assert!(rtsp_request("srt://host:9000").validate().is_err());
        assert!(rtsp_request("host/live").validate().is_err());
        assert!(rtsp_request("rtsp://host/li ve").validate().is_err());
        assert!(rtsp_request("").validate().is_err());
    }

    #[test]
    fn rtsp_transport_defaults_to_tcp_and_maps_ffmpeg_values() {
        let request: OpenCameraRequest =
            serde_json::from_str(r#"{"source":{"kind":"rtsp","url":"rtsp://host/live"}}"#).unwrap();
        assert_eq!(request.rtsp_transport, RtspTransport::Tcp);
        assert_eq!(RtspTransport::Tcp.as_ffmpeg_value(), "tcp");
        assert_eq!(RtspTransport::Udp.as_ffmpeg_value(), "udp");
        assert_eq!(
            RtspTransport::UdpMulticast.as_ffmpeg_value(),
            "udp_multicast"
        );

        let udp: OpenCameraRequest = serde_json::from_str(
            r#"{"source":{"kind":"rtsp","url":"rtsp://host/live"},"rtspTransport":"udp_multicast"}"#,
        )
        .unwrap();
        assert_eq!(udp.rtsp_transport, RtspTransport::UdpMulticast);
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
