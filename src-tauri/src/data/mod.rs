//! Data 层：配置、托管状态、DTO、外部资源（设备/网络流/模型/编码器）访问。
//! 不依赖 services 与 commands。

pub mod camera_device;
pub mod camera_types;
pub mod config;
pub mod device_id;
pub mod encoder;
pub mod frame;
pub mod inference_device;
pub mod model_pool;
pub mod monitor_types;
pub mod paths;
pub mod rtsp;
pub mod state;
pub mod upload;
pub mod upload_db;
pub mod upload_sign;
