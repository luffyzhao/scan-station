//! 按 channelId 管理多路摄像头会话。默认 a=monitor、b=recorder，
//! 后续可注册新的 recorder；全局锁不覆盖打开、收尾或线程 join。

use super::camera_session::{CameraSession, SharedStatus};
use super::monitor_worker::SharedMonitorStatus;
use super::preview_stream::PreviewHub;
use crate::data::camera_types::{
    CameraRole, CameraSource, CameraStatus, OpenCameraRequest, RecordingResult,
};
use crate::data::model_pool::SharedYoloModel;
use crate::data::monitor_types::{MonitorRequest, MonitorStatus};
use crate::data::upload::UploadProducer;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use tauri::AppHandle;

struct ChannelHandle {
    id: String,
    role: CameraRole,
    status: SharedStatus,
    monitor_status: SharedMonitorStatus,
    dropped_frames: Arc<AtomicU64>,
    session: Mutex<Option<CameraSession>>,
    operation: Mutex<()>,
}

pub struct CameraManager {
    channels: RwLock<HashMap<String, Arc<ChannelHandle>>>,
    /// 本机设备占用覆盖正在打开与已打开会话，避免并发 open 竞态。
    claims: Mutex<HashMap<String, CameraSource>>,
    recorder_mutation: Mutex<()>,
    output_dir: PathBuf,
    preview_hub: PreviewHub,
}

impl CameraManager {
    pub fn new(output_dir: PathBuf, preview_hub: PreviewHub, recorder_ids: &[String]) -> Self {
        let manager = Self {
            channels: RwLock::new(HashMap::new()),
            claims: Mutex::new(HashMap::new()),
            recorder_mutation: Mutex::new(()),
            output_dir,
            preview_hub,
        };
        manager
            .register_channel("a", CameraRole::Monitor)
            .expect("默认监听通道注册失败");
        for channel_id in recorder_ids {
            manager
                .register_channel(channel_id, CameraRole::Recorder)
                .unwrap_or_else(|error| panic!("录制通道 {channel_id} 注册失败：{error}"));
        }
        manager
    }

    pub fn register_channel(&self, channel_id: &str, role: CameraRole) -> Result<(), String> {
        self.preview_hub.register_channel(channel_id)?;
        let mut channels = self
            .channels
            .write()
            .map_err(|_| "通道注册表锁已损坏".to_string())?;
        if channels.contains_key(channel_id) {
            return Ok(());
        }
        channels.insert(
            channel_id.to_string(),
            Arc::new(ChannelHandle {
                id: channel_id.to_string(),
                role,
                status: Arc::new(RwLock::new(CameraStatus::for_channel(channel_id, role))),
                monitor_status: Arc::new(RwLock::new(MonitorStatus::default())),
                dropped_frames: Arc::new(AtomicU64::new(0)),
                session: Mutex::new(None),
                operation: Mutex::new(()),
            }),
        );
        Ok(())
    }

    /// 串行分配并注册录制通道；b…z 用完后使用 recorder-27 等稳定 ID。
    pub fn add_recorder(&self) -> Result<String, String> {
        let _mutation = self
            .recorder_mutation
            .lock()
            .map_err(|_| "录制源管理锁已损坏".to_string())?;
        let existing = self
            .channels
            .read()
            .map_err(|_| "通道注册表锁已损坏".to_string())?
            .keys()
            .cloned()
            .collect::<Vec<_>>();
        let mut sequence = 2u32;
        let channel_id = loop {
            let candidate = if sequence <= 26 {
                char::from_u32(96 + sequence).unwrap().to_string()
            } else {
                format!("recorder-{sequence}")
            };
            if !existing.contains(&candidate) {
                break candidate;
            }
            sequence += 1;
        };
        self.register_channel(&channel_id, CameraRole::Recorder)?;
        Ok(channel_id)
    }

    /// 先收尾并关闭会话，再移除状态与预览帧槽；监听通道不可通过此接口删除。
    pub fn remove_recorder(&self, channel_id: &str) -> Result<(), String> {
        let _mutation = self
            .recorder_mutation
            .lock()
            .map_err(|_| "录制源管理锁已损坏".to_string())?;
        self.require_role(channel_id, CameraRole::Recorder)?;
        self.close(channel_id)?;
        self.channels
            .write()
            .map_err(|_| "通道注册表锁已损坏".to_string())?
            .remove(channel_id);
        self.preview_hub.unregister_channel(channel_id);
        Ok(())
    }

    fn channel(&self, channel_id: &str) -> Result<Arc<ChannelHandle>, String> {
        self.channels
            .read()
            .map_err(|_| "通道注册表锁已损坏".to_string())?
            .get(channel_id)
            .cloned()
            .ok_or_else(|| format!("通道 {channel_id} 未注册"))
    }

    pub fn require_role(&self, channel_id: &str, role: CameraRole) -> Result<(), String> {
        let channel = self.channel(channel_id)?;
        if channel.role != role {
            let expected = match role {
                CameraRole::Monitor => "监听",
                CameraRole::Recorder => "录制",
            };
            return Err(format!("通道 {channel_id} 不是{expected}通道"));
        }
        Ok(())
    }

    fn reserve_source(&self, channel_id: &str, source: &CameraSource) -> Result<(), String> {
        let mut claims = self
            .claims
            .lock()
            .map_err(|_| "设备占用表锁已损坏".to_string())?;
        if let CameraSource::Device { index } = source
            && let Some((owner, _)) = claims.iter().find(|(owner, claimed)| {
                owner.as_str() != channel_id
                    && matches!(claimed, CameraSource::Device { index: claimed } if claimed == index)
            })
        {
            return Err(format!("本机设备 {index} 已被通道 {owner} 占用"));
        }
        claims.insert(channel_id.to_string(), source.clone());
        Ok(())
    }

    fn release_source(&self, channel_id: &str) {
        if let Ok(mut claims) = self.claims.lock() {
            claims.remove(channel_id);
        }
    }

    pub fn open(
        &self,
        app: AppHandle,
        channel_id: &str,
        request: OpenCameraRequest,
    ) -> Result<CameraStatus, String> {
        request.validate()?;
        let channel = self.channel(channel_id)?;
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        self.open_channel(app, &channel, request)
    }

    /// 调用方必须持有通道 operation 锁。
    fn open_channel(
        &self,
        app: AppHandle,
        channel: &ChannelHandle,
        request: OpenCameraRequest,
    ) -> Result<CameraStatus, String> {
        let channel_id = channel.id.as_str();
        if channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .is_some()
        {
            return Err(format!("通道 {channel_id} 已在运行，请先关闭"));
        }
        self.reserve_source(channel_id, &request.source)?;
        self.preview_hub.clear_channel(channel_id);

        let opened = CameraSession::open(
            app,
            channel_id.to_string(),
            channel.role,
            &request,
            Arc::clone(&channel.status),
            Arc::clone(&channel.monitor_status),
            Arc::clone(&channel.dropped_frames),
            self.preview_hub.clone(),
        );
        match opened {
            Ok(session) => {
                let status = session.status();
                *channel
                    .session
                    .lock()
                    .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))? = Some(session);
                Ok(status)
            }
            Err(error) => {
                self.release_source(channel_id);
                if let Ok(mut status) = channel.status.write() {
                    *status = CameraStatus::for_channel(channel_id, channel.role);
                    status.set_error(error.clone());
                }
                Err(error)
            }
        }
    }

    /// 在同一把操作锁内收尾并按原请求重开，WebView 刷新后也不依赖前端保存源配置。
    pub fn restart(&self, app: AppHandle, channel_id: &str) -> Result<CameraStatus, String> {
        let channel = self.channel(channel_id)?;
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        let request = channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .as_ref()
            .ok_or_else(|| format!("通道 {channel_id} 没有可重连的会话"))?
            .request()
            .clone();
        if let Err(error) = self.close_channel(&channel) {
            // Drop 已尽力收尾；继续重开，不能让收尾错误把设备永久留在关闭状态。
            tracing::warn!("通道 {channel_id} 重连前收尾异常：{error}");
        }
        self.open_channel(app, &channel, request)
    }

    pub fn close(&self, channel_id: &str) -> Result<(), String> {
        let channel = self.channel(channel_id)?;
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        self.close_channel(&channel)
    }

    /// 调用方必须持有通道 operation 锁。
    fn close_channel(&self, channel: &ChannelHandle) -> Result<(), String> {
        let channel_id = channel.id.as_str();
        let session = channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .take();

        let result = if let Some(session) = session {
            // 不持会话表锁执行 drain 和 Drop::join，其他通道仍可打开、关闭和读取状态。
            let stop_result = if session.status().recording() {
                session.stop_recording().map(|_| ())
            } else {
                Ok(())
            };
            drop(session);
            stop_result
        } else {
            Ok(())
        };

        if let Ok(mut status) = channel.status.write() {
            *status = CameraStatus::for_channel(channel_id, channel.role);
        }
        if let Ok(mut monitor) = channel.monitor_status.write() {
            *monitor = MonitorStatus::default();
        }
        channel.dropped_frames.store(0, Ordering::Relaxed);
        self.preview_hub.clear_channel(channel_id);
        self.release_source(channel_id);
        result
    }

    pub fn close_all(&self) {
        let ids = self
            .channels
            .read()
            .map(|channels| channels.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        for channel_id in ids {
            if let Err(error) = self.close(&channel_id) {
                tracing::error!("关闭通道 {channel_id} 失败：{error}");
            }
        }
    }

    pub fn start_recording(&self, channel_id: &str) -> Result<RecordingResult, String> {
        let channel = self.channel(channel_id)?;
        if channel.role != CameraRole::Recorder {
            return Err(format!("通道 {channel_id} 不是录制通道"));
        }
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .as_ref()
            .ok_or_else(|| format!("请先打开通道 {channel_id}"))?
            .start_recording(&self.output_dir)
    }

    pub fn stop_recording(&self, channel_id: &str) -> Result<RecordingResult, String> {
        let channel = self.channel(channel_id)?;
        if channel.role != CameraRole::Recorder {
            return Err(format!("通道 {channel_id} 不是录制通道"));
        }
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .as_ref()
            .ok_or_else(|| format!("请先打开通道 {channel_id}"))?
            .stop_recording()
    }

    pub fn start_monitoring(
        &self,
        channel_id: &str,
        request: MonitorRequest,
        model: SharedYoloModel,
        upload: Option<UploadProducer>,
    ) -> Result<MonitorStatus, String> {
        let channel = self.channel(channel_id)?;
        if channel.role != CameraRole::Monitor {
            return Err(format!("通道 {channel_id} 不是监听通道"));
        }
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .as_ref()
            .ok_or_else(|| format!("请先打开通道 {channel_id}"))?
            .start_monitoring(request, model, upload)
    }

    pub fn stop_monitoring(&self, channel_id: &str) -> Result<(), String> {
        let channel = self.channel(channel_id)?;
        if channel.role != CameraRole::Monitor {
            return Err(format!("通道 {channel_id} 不是监听通道"));
        }
        let _operation = channel
            .operation
            .lock()
            .map_err(|_| format!("通道 {channel_id} 操作锁已损坏"))?;
        let result = channel
            .session
            .lock()
            .map_err(|_| format!("通道 {channel_id} 会话锁已损坏"))?
            .as_ref()
            .ok_or_else(|| format!("请先打开通道 {channel_id}"))?
            .stop_monitoring();
        if result.is_ok()
            && let Ok(mut monitor) = channel.monitor_status.write()
        {
            *monitor = MonitorStatus::default();
        }
        result
    }

    pub fn status(&self, channel_id: &str) -> Result<CameraStatus, String> {
        let channel = self.channel(channel_id)?;
        let mut status = channel
            .status
            .read()
            .map(|value| value.clone())
            .unwrap_or_else(|_| CameraStatus::for_channel(&channel.id, channel.role));
        status.dropped_frames = channel.dropped_frames.load(Ordering::Relaxed);
        status.monitor = channel
            .monitor_status
            .read()
            .map(|value| value.clone())
            .unwrap_or_default();
        Ok(status)
    }

    pub fn statuses(&self) -> Vec<CameraStatus> {
        let mut ids = self
            .channels
            .read()
            .map(|channels| channels.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default();
        ids.sort();
        ids.iter()
            .filter_map(|channel_id| self.status(channel_id).ok())
            .collect()
    }
}

/// Tauri 托管状态只克隆 Arc；命令层不再用一个全局 Mutex 包住所有通道操作。
#[derive(Clone)]
pub struct ManagedCamera(pub Arc<CameraManager>);

impl ManagedCamera {
    pub fn new(manager: CameraManager) -> Self {
        Self(Arc::new(manager))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn manager() -> CameraManager {
        CameraManager::new(
            PathBuf::from("."),
            PreviewHub::start(0).unwrap(),
            &["b".to_string()],
        )
    }

    #[test]
    fn default_channels_have_distinct_roles_and_ids() {
        let manager = manager();
        let statuses = manager.statuses();
        assert_eq!(statuses.len(), 2);
        assert_eq!(statuses[0].channel_id, "a");
        assert_eq!(statuses[0].role, CameraRole::Monitor);
        assert_eq!(statuses[1].channel_id, "b");
        assert_eq!(statuses[1].role, CameraRole::Recorder);
    }

    #[test]
    fn additional_recorder_uses_the_same_list_contract() {
        let manager = manager();
        manager
            .register_channel("record-c", CameraRole::Recorder)
            .unwrap();
        let status = manager.status("record-c").unwrap();
        assert_eq!(status.channel_id, "record-c");
        assert_eq!(status.role, CameraRole::Recorder);
        assert_eq!(manager.statuses().len(), 3);
    }

    #[test]
    fn recorder_add_and_remove_update_status_and_preview_registration() {
        let manager = manager();
        let id = manager.add_recorder().unwrap();
        assert_eq!(id, "c");
        assert_eq!(manager.statuses().len(), 3);
        assert!(manager.preview_hub.url(&id).is_ok());

        manager.remove_recorder(&id).unwrap();
        assert_eq!(manager.statuses().len(), 2);
        assert!(manager.status(&id).is_err());
        assert!(manager.preview_hub.url(&id).is_err());
        assert_eq!(manager.add_recorder().unwrap(), "c");
    }

    #[test]
    fn recorder_removal_rejects_monitor_channel() {
        let manager = manager();
        assert!(manager.remove_recorder("a").is_err());
        assert_eq!(manager.status("a").unwrap().role, CameraRole::Monitor);
    }

    #[test]
    fn role_is_checked_before_session_availability() {
        let manager = manager();
        assert!(
            manager
                .start_recording("a")
                .unwrap_err()
                .contains("不是录制通道")
        );
        assert!(
            manager
                .stop_monitoring("b")
                .unwrap_err()
                .contains("不是监听通道")
        );
    }

    #[test]
    fn native_device_claims_cover_both_channels() {
        let manager = manager();
        manager
            .reserve_source("a", &CameraSource::Device { index: 2 })
            .unwrap();
        assert!(
            manager
                .reserve_source("b", &CameraSource::Device { index: 2 })
                .is_err()
        );
        manager
            .reserve_source("b", &CameraSource::Device { index: 3 })
            .unwrap();
        manager.release_source("a");
        manager
            .reserve_source("b", &CameraSource::Device { index: 2 })
            .unwrap();
    }
}
