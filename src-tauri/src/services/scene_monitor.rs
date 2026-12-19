//! 场景变化检测：小尺寸灰度帧差，供 YOLO 门控打断冷却与静态锁定。

use crate::data::frame::RgbFrame;
use crate::data::monitor_types::centered_scan_window;

/// 小尺寸灰度帧差，用于场景变化门控。
pub(super) struct SceneMonitor {
    previous: Option<Vec<u8>>,
}

const SCENE_WIDTH: usize = 64;
const SCENE_HEIGHT: usize = 36;
/// 分块统计：全帧平均会被大片静止背景稀释，条码出现在识别区一角时
/// 也可能触发不了门控。按 8×6 块取局部平均，任一块超阈值即判变化。
const BLOCK_COLS: usize = 8;
const BLOCK_ROWS: usize = 6;
/// 平均绝对灰度差阈值：任一局部块超过则判定画面发生变化。
const SCENE_DIFF_THRESHOLD: f32 = 6.0;

impl SceneMonitor {
    pub(super) fn new() -> Self {
        Self { previous: None }
    }

    pub(super) fn changed(&mut self, frame: &RgbFrame) -> bool {
        if frame.width == 0 || frame.height == 0 {
            return false;
        }
        let sample = scene_sample(frame);
        let changed = match &self.previous {
            Some(previous) => block_diff_exceeds(previous, &sample),
            None => false,
        };
        self.previous = Some(sample);
        changed
    }
}

/// 按局部块统计灰度差：任一块超阈值即视为场景变化。
fn block_diff_exceeds(previous: &[u8], sample: &[u8]) -> bool {
    if previous.len() != sample.len() || sample.len() != SCENE_WIDTH * SCENE_HEIGHT {
        return false;
    }
    let block_width = SCENE_WIDTH / BLOCK_COLS;
    let block_height = SCENE_HEIGHT / BLOCK_ROWS;
    for block_row in 0..BLOCK_ROWS {
        for block_col in 0..BLOCK_COLS {
            let mut total = 0u64;
            let mut count = 0u64;
            for row in block_row * block_height..(block_row + 1) * block_height {
                let base = row * SCENE_WIDTH;
                for column in block_col * block_width..(block_col + 1) * block_width {
                    let index = base + column;
                    total += (previous[index] as i32 - sample[index] as i32).unsigned_abs() as u64;
                    count += 1;
                }
            }
            if count > 0 && total as f32 / count as f32 > SCENE_DIFF_THRESHOLD {
                return true;
            }
        }
    }
    false
}

/// 最近邻下采样出小尺寸灰度图，只采样 YOLO 实际识别的居中窗口：
/// 画面边缘的风吹草动不该打断门控，识别区里的码体出现/移动也不该被全帧平均稀释。
fn scene_sample(frame: &RgbFrame) -> Vec<u8> {
    let (offset_x, offset_y, width, height) = centered_scan_window(frame.width, frame.height)
        .unwrap_or((0, 0, frame.width, frame.height));
    let (offset_x, offset_y) = (offset_x as usize, offset_y as usize);
    let (width, height) = (width as usize, height as usize);
    let stride = frame.width as usize * 3;
    let mut sample = Vec::with_capacity(SCENE_WIDTH * SCENE_HEIGHT);
    for row in 0..SCENE_HEIGHT {
        let y = offset_y + (row * height / SCENE_HEIGHT).min(height - 1);
        for column in 0..SCENE_WIDTH {
            let x = offset_x + (column * width / SCENE_WIDTH).min(width - 1);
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

    #[test]
    fn scene_monitor_samples_yolo_window_not_whole_frame() {
        // 1920×1080 的 YOLO 窗口是居中 1280×1080；边缘变化不该唤醒 YOLO。
        let mut scene = SceneMonitor::new();
        let mut base = vec![0u8; 1920 * 1080 * 3];
        let frame_from = |data: &[u8]| RgbFrame {
            width: 1920,
            height: 1080,
            data: data.into(),
        };
        assert!(!scene.changed(&frame_from(&base)));

        // 只改画面最左边一条：在整帧平均里几乎看不见，但也不在识别区内。
        for y in 0..1080 {
            let index = (y * 1920 + 2) * 3;
            base[index] = 255;
        }
        assert!(!scene.changed(&frame_from(&base)));

        // 在识别区中央出现一块亮区：局部块差应触发。
        for y in 500..600 {
            for x in 900..1000 {
                let index = (y * 1920 + x) * 3;
                base[index] = 255;
            }
        }
        assert!(scene.changed(&frame_from(&base)));
    }
}
