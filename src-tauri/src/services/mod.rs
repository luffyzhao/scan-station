//! Services 层：业务编排。可依赖 data 与 core，不依赖 commands。

pub mod bootstrap;
pub mod camera_manager;
pub mod camera_session;
pub mod decode_debug;
pub mod dedup;
mod inference;
pub mod logging;
pub mod monitor_worker;
mod preview;
pub mod preview_stream;
mod recorder;
pub mod roi_decoder;
mod scene_monitor;
mod track_manager;
pub mod upload_worker;
pub mod voice;
mod yolo_scheduler;
