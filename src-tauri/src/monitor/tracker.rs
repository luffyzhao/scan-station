use super::decoder::{
    COLD_PADDING_RATIO, QUIET_ZONE_RATIO, RETRY_PADDING_RATIO, RoiDecoder, TIGHT_MARGIN_RATIO,
    TextDeduplicator,
};
use super::types::{BarcodeDetection, RgbFrame};
use std::time::Instant;

/// YOLO 轮连续未命中达到该次数，判定目标已消失（删除 Track 只看 YOLO 关联）。
pub const DROP_MISS_STREAK: u32 = 3;
/// 中心点连续位于识别区外达到该次数，判定目标已离开识别区。
pub const DROP_WINDOW_STREAK: u32 = 3;
/// 连续解码失败达到该次数，置"需要 YOLO 重定位"请求（不删 Track：
/// 画面糊、静区不够、角度斜都是解码问题，不代表条码消失）。
pub const RELOCATE_FAIL_STREAK: u32 = 2;

/// 单个条码目标的独立跟踪状态：位置和存在性由 YOLO 关联决定（建/删 Track），
/// ROI 解码只更新内容字段（text/format/stale/decode_error）与 ROI 收紧。
#[derive(Debug, Clone)]
pub struct Track {
    pub id: u64,
    /// 当前对外展示的检测状态；bbox 来自最近一次 YOLO 关联，解码不回写。
    pub detection: BarcodeDetection,
    /// 解码成功后 zedbar 返回的码体边界（原图坐标），只用于收紧下一帧 ROI。
    pub tight_bounds: Option<[f32; 4]>,
    /// ROI 弹性级别：0 = 收紧/冷启动 15%，1 = 外扩 30%，2 = 回到原 bbox 冷启动。
    pub roi_level: u8,
    /// 连续解码失败次数：驱动 ROI 放大与重定位请求，不作为删除条件。
    pub fail_streak: u32,
    /// YOLO 轮连续未命中次数：达到 DROP_MISS_STREAK 才删除。
    pub miss_streak: u32,
    /// 中心点连续越出识别区次数：达到 DROP_WINDOW_STREAK 才删除。
    pub window_out_streak: u32,
    pub age: u64,
}

impl Track {
    pub fn new(id: u64, detection: BarcodeDetection) -> Self {
        Self {
            id,
            detection,
            tight_bounds: None,
            roi_level: 0,
            fail_streak: 0,
            miss_streak: 0,
            window_out_streak: 0,
            age: 0,
        }
    }

    /// 连续解码失败达到阈值：请求 YOLO 重定位，但不删除本 Track。
    pub fn wants_relocate(&self) -> bool {
        self.fail_streak >= RELOCATE_FAIL_STREAK
    }
}

pub fn intersection_over_union(left: &BarcodeDetection, right: &BarcodeDetection) -> f32 {
    let left_x2 = left.x + left.width;
    let left_y2 = left.y + left.height;
    let right_x2 = right.x + right.width;
    let right_y2 = right.y + right.height;

    let intersection_width = (left_x2.min(right_x2) - left.x.max(right.x)).max(0.0);
    let intersection_height = (left_y2.min(right_y2) - left.y.max(right.y)).max(0.0);
    let intersection = intersection_width * intersection_height;
    let left_area = left.width.max(0.0) * left.height.max(0.0);
    let right_area = right.width.max(0.0) * right.height.max(0.0);
    let union = left_area + right_area - intersection;
    if union > 0.0 {
        intersection / union
    } else {
        0.0
    }
}

/// 计算本帧 Track 的解码 ROI（像素坐标，夹取到帧内）。
/// ROI 弹性收缩：成功后用 bounds 收紧；失败后逐级放大。
/// 一维码的静区在左右：横向 padding 始终不低于 QUIET_ZONE_RATIO，纵向按级别收紧。
pub fn track_roi(track: &Track, frame_width: u32, frame_height: u32) -> (u32, u32, u32, u32) {
    let (base, padding_ratio) = match (track.roi_level, track.tight_bounds) {
        (0, Some(bounds)) => (
            [
                bounds[0],
                bounds[1],
                bounds[2] - bounds[0],
                bounds[3] - bounds[1],
            ],
            TIGHT_MARGIN_RATIO,
        ),
        (0, None) => (
            [
                track.detection.x,
                track.detection.y,
                track.detection.width,
                track.detection.height,
            ],
            COLD_PADDING_RATIO,
        ),
        (1, _) => (
            [
                track.detection.x,
                track.detection.y,
                track.detection.width,
                track.detection.height,
            ],
            RETRY_PADDING_RATIO,
        ),
        // 连续失败后回到原 bbox 的冷启动状态，仍失败则放弃本 Track。
        _ => (
            [
                track.detection.x,
                track.detection.y,
                track.detection.width,
                track.detection.height,
            ],
            COLD_PADDING_RATIO,
        ),
    };
    let padding_x = base[2] * padding_ratio.max(QUIET_ZONE_RATIO);
    let padding_y = base[3] * padding_ratio;
    let frame_width = frame_width as f32;
    let frame_height = frame_height as f32;
    let x1 = (base[0] - padding_x).floor().clamp(0.0, frame_width);
    let y1 = (base[1] - padding_y).floor().clamp(0.0, frame_height);
    let x2 = (base[0] + base[2] + padding_x)
        .ceil()
        .clamp(x1, frame_width);
    let y2 = (base[1] + base[3] + padding_y)
        .ceil()
        .clamp(y1, frame_height);
    (
        x1 as u32,
        y1 as u32,
        (x2 - x1).max(1.0) as u32,
        (y2 - y1).max(1.0) as u32,
    )
}

/// 对单个 Track 做 ROI 解码并原地更新内容字段；与其它 Track 完全独立。
/// 解码只负责"读出内容"，永远不影响 Track 存亡：成功写 text/format 并按
/// bounds 收紧 ROI；失败保留 bbox 与旧文本、标记 stale，并逐级放大 ROI。
pub fn track_decode(
    decoder: &mut RoiDecoder,
    frame: &RgbFrame,
    track: &mut Track,
    deduplicator: &mut TextDeduplicator,
    now: Instant,
) {
    track.age = track.age.saturating_add(1);
    let roi = track_roi(track, frame.width, frame.height);
    let decode_started = Instant::now();
    match decoder.decode_roi_with_debug_corners(frame, roi, track.id, track.detection.corners) {
        Ok(decoded) => {
            track.fail_streak = 0;
            track.roi_level = 0;
            // 一维码信任 zedbar bounds：直接收紧 ROI，不做二维码残留的
            // 面积突变/2D IoU 审核（扁长码与 YOLO 框形状差异大，必被误杀）。
            // bounds 只进 tight_bounds 驱动 ROI，不回写对外 bbox（位置归 YOLO 管）。
            if decoded.bounds.is_some() {
                track.tight_bounds = decoded.bounds;
            }
            let duplicate = deduplicator.is_duplicate(track.id, &decoded, now);
            // 开发调试：每次新识别保存一张 YOLO 框处的原帧彩色截图；
            // 1 秒去重窗口内的重复识别不重复落盘。
            if !duplicate {
                decoder.save_debug_roi(frame, roi, track.id, &decoded, track.detection.corners);
            }
            track.detection.duplicate = duplicate;
            track.detection.text = Some(decoded.text);
            track.detection.format = Some(decoded.format);
            track.detection.stale = false;
            track.detection.decode_error = None;
        }
        Err(error) => {
            track.fail_streak += 1;
            // 失败逐级放大 ROI：30% → 回原 bbox 冷启动；Track 本身不删。
            track.roi_level = track.fail_streak.min(2) as u8;
            // 保留上一帧成功文本并标记 stale，不直接清空。
            track.detection.stale = track.detection.text.is_some();
            track.detection.decode_error = Some(error);
        }
    }
    track.detection.decode_latency_ms = Some(decode_started.elapsed().as_millis() as u64);
}

/// 越窗计数：中心点在识别区（帧像素坐标 (x, y, width, height)）外才累计，回到窗内清零。
pub fn update_window_streak(track: &mut Track, window: Option<(u32, u32, u32, u32)>) {
    let Some((x, y, width, height)) = window else {
        track.window_out_streak = 0;
        return;
    };
    let center_x = track.detection.x + track.detection.width / 2.0;
    let center_y = track.detection.y + track.detection.height / 2.0;
    let inside = center_x >= x as f32
        && center_x <= (x + width) as f32
        && center_y >= y as f32
        && center_y <= (y + height) as f32;
    if inside {
        track.window_out_streak = 0;
    } else {
        track.window_out_streak += 1;
    }
}

/// 判断 Track 是否应被删除；返回删除原因。
/// 只有 YOLO 关联层面的证据才删 Track：连续 miss 或连续越窗。
/// 解码问题（糊/静区/角度）永不删 Track，只会触发重定位请求。
pub fn lost_reason(track: &Track) -> Option<&'static str> {
    if track.miss_streak >= DROP_MISS_STREAK {
        return Some("yolo_miss");
    }
    if track.window_out_streak >= DROP_WINDOW_STREAK {
        return Some("out_of_window");
    }
    None
}

#[cfg(test)]
mod tests {
    use super::super::decoder::test_util::{frame_from_rgb, i25_image};
    use super::*;
    use image::RgbImage;

    fn detection(xyxy: [f32; 4], width: u32, height: u32) -> BarcodeDetection {
        BarcodeDetection::from_xyxy(xyxy, 0.8, 7, "i25".into(), width, height)
    }

    /// 256x128 帧：左半放 I25 条码（16,16 起，约 185x80），右半留白。
    fn i25_left_blank_right_frame() -> RgbFrame {
        let mut rgb = RgbImage::from_pixel(256, 128, image::Rgb([255, 255, 255]));
        image::imageops::overlay(&mut rgb, &i25_image("12345670", 2, 64), 16, 16);
        frame_from_rgb(rgb)
    }

    #[test]
    fn iou_for_identical_boxes_is_one() {
        let left = detection([10.0, 10.0, 50.0, 50.0], 100, 100);
        let right = detection([10.0, 10.0, 50.0, 50.0], 100, 100);
        assert_eq!(intersection_over_union(&left, &right), 1.0);
    }

    #[test]
    fn iou_for_partial_overlap() {
        let left = detection([0.0, 0.0, 10.0, 10.0], 100, 100);
        let right = detection([5.0, 0.0, 15.0, 10.0], 100, 100);
        assert!((intersection_over_union(&left, &right) - 1.0 / 3.0).abs() < 1e-6);
    }

    #[test]
    fn iou_for_disjoint_boxes_is_zero() {
        let left = detection([0.0, 0.0, 10.0, 10.0], 100, 100);
        let right = detection([20.0, 20.0, 30.0, 30.0], 100, 100);
        assert_eq!(intersection_over_union(&left, &right), 0.0);
    }

    #[test]
    fn single_track_failure_does_not_affect_others() {
        let frame = i25_left_blank_right_frame();
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        let mut good = Track::new(1, detection([8.0, 8.0, 208.0, 104.0], 256, 128));
        let mut bad = Track::new(2, detection([216.0, 32.0, 248.0, 96.0], 256, 128));

        track_decode(
            &mut decoder,
            &frame,
            &mut good,
            &mut deduplicator,
            Instant::now(),
        );
        track_decode(
            &mut decoder,
            &frame,
            &mut bad,
            &mut deduplicator,
            Instant::now(),
        );

        // 好的 Track 正常解码，坏的 Track 失败但互不影响。
        assert_eq!(good.detection.text.as_deref(), Some("12345670"));
        assert!(!good.detection.stale);
        assert_eq!(good.fail_streak, 0);
        assert!(lost_reason(&good).is_none());

        assert_eq!(bad.fail_streak, 1);
        assert_eq!(bad.roi_level, 1);
        assert!(bad.detection.decode_error.is_some());
        // 解码失败永远不会成为删除条件。
        assert!(lost_reason(&bad).is_none());
    }

    #[test]
    fn consecutive_failures_request_relocation_without_dropping() {
        let frame = frame_from_rgb(RgbImage::from_pixel(128, 128, image::Rgb([255, 255, 255])));
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        let mut track = Track::new(1, detection([16.0, 16.0, 112.0, 112.0], 128, 128));
        track.detection.text = Some("OLD-TEXT".into());

        track_decode(
            &mut decoder,
            &frame,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        assert!(!track.wants_relocate());
        assert!(lost_reason(&track).is_none());
        track_decode(
            &mut decoder,
            &frame,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        // 连续 2 次失败：只请求 YOLO 重定位，不删 Track；保留旧文本并标记 stale。
        assert!(track.wants_relocate());
        assert!(lost_reason(&track).is_none());
        assert_eq!(track.detection.text.as_deref(), Some("OLD-TEXT"));
        assert!(track.detection.stale);
    }

    #[test]
    fn roi_tightens_after_successful_decode() {
        let frame = i25_left_blank_right_frame();
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        let mut track = Track::new(1, detection([8.0, 8.0, 208.0, 104.0], 256, 128));

        let cold_roi = track_roi(&track, frame.width, frame.height);
        track_decode(
            &mut decoder,
            &frame,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        assert!(track.tight_bounds.is_some());
        let tight_roi = track_roi(&track, frame.width, frame.height);
        // 成功收紧：横向 10% 静区 + 纵向 4% 仍小于冷启动 15% 外扩的 ROI。
        assert!(tight_roi.2 < cold_roi.2);
        assert!(tight_roi.3 < cold_roi.3);

        // 失败一次后 ROI 放大到 30%。
        let blank = frame_from_rgb(RgbImage::from_pixel(256, 128, image::Rgb([255, 255, 255])));
        track_decode(
            &mut decoder,
            &blank,
            &mut track,
            &mut deduplicator,
            Instant::now(),
        );
        let retry_roi = track_roi(&track, blank.width, blank.height);
        assert!(retry_roi.2 >= tight_roi.2);
    }

    #[test]
    fn leaving_scan_window_three_times_drops_track() {
        // 200×200 帧的左半识别区（像素坐标）。
        let window = Some((0, 0, 100, 200));
        let mut track = Track::new(1, detection([150.0, 50.0, 190.0, 90.0], 200, 200));
        // 越窗一两次不删，连续第三次才删。
        update_window_streak(&mut track, window);
        update_window_streak(&mut track, window);
        assert!(lost_reason(&track).is_none());
        update_window_streak(&mut track, window);
        assert_eq!(lost_reason(&track), Some("out_of_window"));

        // 回到窗内计数清零；整幅送检（无识别区）时不计越窗。
        let mut track = Track::new(1, detection([150.0, 50.0, 190.0, 90.0], 200, 200));
        track.detection.x = 10.0;
        update_window_streak(&mut track, window);
        assert_eq!(track.window_out_streak, 0);
        track.detection.x = 150.0;
        update_window_streak(&mut track, None);
        assert_eq!(track.window_out_streak, 0);
        assert!(lost_reason(&track).is_none());
    }

    #[test]
    fn yolo_miss_streak_drops_track() {
        let mut track = Track::new(1, detection([10.0, 10.0, 110.0, 110.0], 200, 200));
        track.miss_streak = DROP_MISS_STREAK - 1;
        assert!(lost_reason(&track).is_none());
        track.miss_streak = DROP_MISS_STREAK;
        assert_eq!(lost_reason(&track), Some("yolo_miss"));
    }

    /// 回归：条码不动、YOLO 框比码体松得多时，外框不应消失。
    /// 解码问题（bounds 与 YOLO 框尺度差异）不影响 Track 存亡。
    #[test]
    fn loose_yolo_box_first_decode_is_accepted() {
        let frame = i25_left_blank_right_frame();
        let mut decoder = RoiDecoder::for_test();
        let mut deduplicator = TextDeduplicator::default();
        // 松垮的 YOLO 框：256x128 全幅，码体 bounds 面积不到它的 30%。
        let mut track = Track::new(1, detection([0.0, 0.0, 256.0, 128.0], 256, 128));

        let start = Instant::now();
        for i in 0..10u64 {
            let now = start + std::time::Duration::from_millis(i * 33);
            track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now);
            assert!(
                lost_reason(&track).is_none(),
                "iter {i}: Track 被误杀，detection={:?}",
                track.detection
            );
        }
        assert!(track.tight_bounds.is_some());
    }
}
