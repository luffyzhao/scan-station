//! 全局托管状态：初始化完成标记 + 配置/设备列表缓存。

use super::camera_types::CameraDevice;
use super::config::AppConfig;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

#[derive(Default)]
struct InitCache {
    initialized: AtomicBool,
    config: Option<AppConfig>,
    cameras: Vec<CameraDevice>,
}

/// 全局初始化状态：标记是否完成，并缓存配置与设备列表供主窗口直接取用。
#[derive(Clone, Default)]
pub struct ManagedInit(Arc<Mutex<InitCache>>);

impl ManagedInit {
    pub fn is_initialized(&self) -> bool {
        self.0
            .lock()
            .map(|cache| cache.initialized.load(Ordering::Acquire))
            .unwrap_or(false)
    }

    pub fn mark_initialized(&self) {
        if let Ok(cache) = self.0.lock() {
            cache.initialized.store(true, Ordering::Release);
        }
    }

    pub fn config(&self) -> Option<AppConfig> {
        self.0.lock().ok().and_then(|cache| cache.config.clone())
    }

    pub fn cameras(&self) -> Vec<CameraDevice> {
        self.0
            .lock()
            .map(|cache| cache.cameras.clone())
            .unwrap_or_default()
    }

    fn cache(&self) -> Result<MutexGuard<'_, InitCache>, String> {
        self.0.lock().map_err(|_| "初始化状态锁已损坏".to_string())
    }

    pub fn store(&self, config: AppConfig, cameras: Vec<CameraDevice>) -> Result<(), String> {
        let mut cache = self.cache()?;
        cache.config = Some(config);
        cache.cameras = cameras;
        Ok(())
    }
}
