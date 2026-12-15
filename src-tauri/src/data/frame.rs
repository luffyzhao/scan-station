//! 帧数据：采集管线内统一使用 Arc 共享像素，避免解码/推理路径上的整帧拷贝。

use nokhwa::Buffer;
use std::sync::Arc;

/// RGB24 帧。本机设备在采集线程解码后得到；RTSP 源在读取线程完成解码，
/// 构造时 Vec 零拷贝转为 Arc。
#[derive(Debug, Clone)]
pub struct RgbFrame {
    pub width: u32,
    pub height: u32,
    /// 帧像素共享所有权，避免在解码/推理路径上整帧拷贝。
    pub data: Arc<[u8]>,
}

/// 采集管线内的帧。本机设备保留原始 Buffer 交给 worker 解码；
/// RTSP 源已在读取线程完成解码与 RGB24 转换，避免重复解码。
pub enum SourceFrame {
    Native(Buffer),
    Network(RgbFrame),
}
