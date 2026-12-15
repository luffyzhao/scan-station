//! 场景变化检测：小尺寸灰度帧差，供 YOLO 门控打断冷却。

use crate::data::frame::RgbFrame;

/// 小尺寸灰度帧差，用于场景变化门控。
pub(super) struct SceneMonitor {
    previous: Option<Vec<u8>>,
}

const SCENE_WIDTH: usize = 64;
const SCENE_HEIGHT: usize = 36;
/// 平均绝对灰度差阈值：超过则判定画面发生变化。
const SCENE_DIFF_THRESHOLD: f32 = 6.0;

impl SceneMonitor {
    pub(super) fn new() -> Self {
        Self { previous: None }
    }

    pub(super) fn changed(&mut self, frame: &RgbFrame) -> bool {
        let sample = scene_sample(frame);
        let changed = match &self.previous {
            Some(previous) => {
                let total: u64 = previous
                    .iter()
                    .zip(&sample)
                    .map(|(a, b)| (*a as i32 - *b as i32).unsigned_abs() as u64)
                    .sum();
                total as f32 / sample.len() as f32 > SCENE_DIFF_THRESHOLD
            }
            None => false,
        };
        self.previous = Some(sample);
        changed
    }
}

/// 最近邻下采样出小尺寸灰度图，代价与分辨率无关。
fn scene_sample(frame: &RgbFrame) -> Vec<u8> {
    let stride = frame.width as usize * 3;
    let mut sample = Vec::with_capacity(SCENE_WIDTH * SCENE_HEIGHT);
    for row in 0..SCENE_HEIGHT {
        let y = (row * frame.height as usize / SCENE_HEIGHT).min(frame.height as usize - 1);
        for column in 0..SCENE_WIDTH {
            let x = (column * frame.width as usize / SCENE_WIDTH).min(frame.width as usize - 1);
            let index = y * stride + x * 3;
            let r = frame.data[index] as u32;
            let g = frame.data[index + 1] as u32;
            let b = frame.data[index + 2] as u32;
            sample.push(((r * 299 + g * 587 + b * 114) / 1000) as u8);
        }
    }
    sample
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(size: u32, value: u8) -> RgbFrame {
        RgbFrame {
            width: size,
            height: size,
            data: vec![value; (size * size * 3) as usize].into(),
        }
    }

    #[test]
    fn scene_monitor_detects_static_and_change() {
        let mut scene = SceneMonitor::new();
        let dark = frame(64, 0);
        assert!(!scene.changed(&dark)); // 首帧只建基线
        assert!(!scene.changed(&frame(64, 1))); // 几乎静止
        assert!(scene.changed(&frame(64, 255))); // 画面突变
    }
}
