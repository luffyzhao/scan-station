//! 预览帧管线：原始 RGB 进帧槽 + IPC 元数据事件。
//! 缩放与 JPEG 编码在 MJPEG 推送线程（preview_stream）完成，采集线程零编码开销。
//! 检测框不在这里画：MonitorWorker 已把结果写进 MonitorStatus.detections，
//! 由 camera_session 经 `camera-detections` 事件发给前端 SVG 叠加层。

use super::preview_stream::PreviewHub;
use super::recorder::now_millis;
use crate::data::camera_types::PreviewEvent;
use std::sync::Arc;
use tauri::{AppHandle, Emitter};

/// 图像经 MJPEG 流直连前端 `<img>`，IPC 事件只带原始尺寸与时间戳供 HUD 展示。
/// `Arc::from` 复制一份 6MB 缓冲（200ms 一次），与解码复用的 rgb 缓冲区解耦。
pub(super) fn publish_preview(
    hub: &PreviewHub,
    app: &AppHandle,
    channel_id: &str,
    rgb: &[u8],
    width: u32,
    height: u32,
) {
    hub.publish(channel_id, Arc::from(rgb), width, height);
    let event = PreviewEvent {
        channel_id: channel_id.to_string(),
        width,
        height,
        captured_at_ms: now_millis().unwrap_or_default(),
    };
    if let Err(error) = app.emit("camera-preview", event) {
        tracing::error!("发送预览元数据失败：{error}");
    }
}
