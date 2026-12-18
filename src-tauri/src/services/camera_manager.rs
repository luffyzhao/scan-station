//! 摄像头生命周期门面：单会话管理，外加 Tauri 托管状态包装。

use super::camera_session::{CameraSession, SharedStatus};
use super::preview_stream::PreviewHub;
use crate::data::camera_types::{CameraStatus, OpenCameraRequest, RecordingResult};
use crate::data::model_pool::SharedYoloModel;
use crate::data::monitor_types::{MonitorRequest, MonitorStatus};
use crate::data::upload::UploadProducer;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, RwLock};
use tauri::AppHandle;

pub struct CameraManager {
    session: Option<CameraSession>,
    status: SharedStatus,
    output_dir: PathBuf,
    preview_hub: PreviewHub,
}

impl CameraManager {
    pub fn new(output_dir: PathBuf, preview_hub: PreviewHub) -> Self {
        Self {
            session: None,
            status: Arc::new(RwLock::new(CameraStatus::default())),
            output_dir,
            preview_hub,
        }
    }

    pub fn open(
        &mut self,
        app: AppHandle,
        request: OpenCameraRequest,
    ) -> Result<CameraStatus, String> {
        if self.session.is_some() {
            return Err("已有摄像头在运行，请先关闭".into());
        }
        match CameraSession::open(
            app,
            &request,
            Arc::clone(&self.status),
            self.preview_hub.clone(),
        ) {
            Ok(session) => {
                let status = session.status();
                self.session = Some(session);
                Ok(status)
            }
            Err(error) => {
                if let Ok(mut status) = self.status.write() {
                    *status = CameraStatus::default();
                    status.set_error(error.clone());
                }
                Err(error)
            }
        }
    }

    pub fn close(&mut self) -> Result<(), String> {
        let Some(session) = self.session.take() else {
            if let Ok(mut status) = self.status.write() {
                *status = CameraStatus::default();
            }
            return Ok(());
        };

        if session.status().recording() {
            session.stop_recording()?;
        }
        drop(session);
        if let Ok(mut status) = self.status.write() {
            *status = CameraStatus::default();
        }
        Ok(())
    }

    pub fn start_recording(&self) -> Result<RecordingResult, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .start_recording(&self.output_dir)
    }

    pub fn stop_recording(&self) -> Result<RecordingResult, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .stop_recording()
    }

    pub fn start_monitoring(
        &self,
        request: MonitorRequest,
        model: SharedYoloModel,
        upload: Option<UploadProducer>,
    ) -> Result<MonitorStatus, String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .start_monitoring(request, model, upload)
    }

    pub fn stop_monitoring(&self) -> Result<(), String> {
        self.session
            .as_ref()
            .ok_or_else(|| "请先打开摄像头".to_string())?
            .stop_monitoring()
    }

    pub fn status(&self) -> CameraStatus {
        self.session.as_ref().map_or_else(
            || {
                self.status
                    .read()
                    .map(|value| value.clone())
                    .unwrap_or_default()
            },
            CameraSession::status,
        )
    }
}

/// Tauri 托管的摄像头门面：命令层通过 State<ManagedCamera> 访问。
#[derive(Clone)]
pub struct ManagedCamera(pub Arc<Mutex<CameraManager>>);

impl ManagedCamera {
    pub fn new(manager: CameraManager) -> Self {
        Self(Arc::new(Mutex::new(manager)))
    }
}
