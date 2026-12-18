//! YOLO 触发门控：时间冷却 + 空检测退避 + 场景变化打断 + 静态锁定 + 预算保护。

use std::time::{Duration, Instant};

/// 连续多少帧场景无变化后进入静态锁定：锁定期间不再做 idle_probe，
/// 只有场景变化或 Track 重定位/丢失才唤醒 YOLO。
const STATIC_FRAMES_TO_LOCK: u32 = 15;

/// YOLO 触发门控：时间冷却 + 空检测退避 + 场景变化打断 + 静态锁定 + 预算保护。
pub(super) struct YoloScheduler {
    last_yolo_at: Option<Instant>,
    interval: Duration,
    /// 连续空检出（YOLO 运行但无任何检出）次数。
    empty_streak: u32,
    /// 最近一次 YOLO 推理耗时。
    last_inference: Duration,
    /// 连续无场景变化的帧数。
    static_frames: u32,
    /// 画面已确认静态：禁止空闲探测，等场景变化或 Track 事件唤醒。
    static_locked: bool,
}

/// 门控判定结果：Run 携带触发原因（写入状态指标 trigger_reason）。
pub(super) enum Gate {
    Run(&'static str),
    Skip,
}

impl YoloScheduler {
    pub(super) fn new() -> Self {
        Self {
            last_yolo_at: None,
            interval: Duration::from_millis(100),
            empty_streak: 0,
            last_inference: Duration::ZERO,
            static_frames: 0,
            static_locked: false,
        }
    }

    pub(super) fn check(
        &mut self,
        now: Instant,
        tracks_empty: bool,
        urgent_reason: Option<&'static str>,
        scene_changed: bool,
    ) -> Gate {
        // 静态锁定：连续若干帧场景无变化后停掉空闲探测；一有变化立刻解锁。
        if scene_changed {
            self.static_frames = 0;
            self.static_locked = false;
        } else {
            self.static_frames = self.static_frames.saturating_add(1);
            if self.static_frames >= STATIC_FRAMES_TO_LOCK {
                self.static_locked = true;
            }
        }

        let Some(last) = self.last_yolo_at else {
            return Gate::Run("startup");
        };
        // 预算保护：推理比冷却还慢时跳过本轮，并逐步拉长冷却避免持续丢帧。
        if !self.last_inference.is_zero() && self.last_inference > self.interval {
            self.interval = (self.interval + self.interval / 2).min(Duration::from_millis(2000));
            return Gate::Skip;
        }
        // 场景变化门控：画面突变且无 Track 可跟随时打断冷却，立即检测一次。
        if scene_changed && tracks_empty {
            return Gate::Run("scene_change");
        }
        // 静态锁定期间不再 idle_probe；Track 丢失/重定位仍按冷却唤醒。
        if self.static_locked && urgent_reason.is_none() {
            return Gate::Skip;
        }
        // 时间门控：previous 为空也禁止下一帧立刻重试 YOLO。
        if now.duration_since(last) >= self.interval {
            return Gate::Run(urgent_reason.unwrap_or("idle_probe"));
        }
        Gate::Skip
    }

    pub(super) fn record_run(&mut self, found: bool, inference: Duration, now: Instant) {
        self.last_yolo_at = Some(now);
        self.last_inference = inference;
        if found {
            self.empty_streak = 0;
            // 有检出后恢复 200–400ms：结合最近一次推理耗时，忙时拉长、闲时缩短。
            let millis = (150 + inference.as_millis() as u64).clamp(200, 400);
            self.interval = Duration::from_millis(millis);
        } else {
            // 空检测退避：100 → 200 → 400 → 800ms，且不低于 1.5 倍推理耗时。
            self.empty_streak = self.empty_streak.saturating_add(1);
            const LADDER: [u64; 4] = [100, 200, 400, 800];
            let base = LADDER[(self.empty_streak as usize - 1).min(LADDER.len() - 1)];
            self.interval = Duration::from_millis(base).max(inference + inference / 2);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_detection_backoff_ladder() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        let inference = Duration::from_millis(20);
        scheduler.record_run(false, inference, now);
        assert_eq!(scheduler.interval, Duration::from_millis(100));
        scheduler.record_run(false, inference, now);
        assert_eq!(scheduler.interval, Duration::from_millis(200));
        scheduler.record_run(false, inference, now);
        assert_eq!(scheduler.interval, Duration::from_millis(400));
        scheduler.record_run(false, inference, now);
        assert_eq!(scheduler.interval, Duration::from_millis(800));
        scheduler.record_run(false, inference, now);
        assert_eq!(scheduler.interval, Duration::from_millis(800));
    }

    #[test]
    fn detection_found_restores_200_to_400ms_interval() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        scheduler.record_run(false, Duration::from_millis(20), now);
        scheduler.record_run(false, Duration::from_millis(20), now);
        assert_eq!(scheduler.interval, Duration::from_millis(200));
        // 快推理：回落到下限 200ms。
        scheduler.record_run(true, Duration::from_millis(20), now);
        assert_eq!(scheduler.interval, Duration::from_millis(200));
        // 慢推理：拉长但不超过 400ms。
        scheduler.record_run(true, Duration::from_millis(500), now);
        assert_eq!(scheduler.interval, Duration::from_millis(400));
        scheduler.record_run(true, Duration::from_millis(100), now);
        assert_eq!(scheduler.interval, Duration::from_millis(250));
    }

    #[test]
    fn no_immediate_retry_after_empty_result() {
        // previous 为空时禁止下一帧立刻重试 YOLO。
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        scheduler.record_run(false, Duration::from_millis(20), now);
        let gate = scheduler.check(now + Duration::from_millis(10), true, None, false);
        assert!(matches!(gate, Gate::Skip));
    }

    #[test]
    fn budget_protection_skips_when_inference_exceeds_interval() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        // 构造：推理耗时 500ms 但当前 interval 只有 100ms。
        scheduler.record_run(false, Duration::from_millis(20), now);
        scheduler.last_inference = Duration::from_millis(500);
        let gate = scheduler.check(now + Duration::from_secs(10), true, None, false);
        assert!(matches!(gate, Gate::Skip));
        // 跳过的同时拉长冷却，避免永久饿死。
        assert!(scheduler.interval > Duration::from_millis(100));
    }

    #[test]
    fn scene_change_breaks_cooldown_when_no_tracks() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        scheduler.record_run(false, Duration::from_millis(20), now);
        // 冷却未到时：有场景变化且无 Track → 立即触发。
        let gate = scheduler.check(now + Duration::from_millis(10), true, None, true);
        assert!(matches!(gate, Gate::Run("scene_change")));
        // 有 Track 可跟随时场景变化不打断（本例 tracks_empty=false 但 need_yolo 由外层决定）。
        let gate = scheduler.check(now + Duration::from_millis(10), false, None, true);
        assert!(matches!(gate, Gate::Skip));
    }

    #[test]
    fn track_loss_reports_reason_after_interval() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        scheduler.record_run(true, Duration::from_millis(20), now);
        let gate = scheduler.check(
            now + Duration::from_millis(500),
            false,
            Some("track_lost"),
            false,
        );
        assert!(matches!(gate, Gate::Run("track_lost")));
    }

    #[test]
    fn startup_triggers_first_run() {
        let mut scheduler = YoloScheduler::new();
        let gate = scheduler.check(Instant::now(), true, None, false);
        assert!(matches!(gate, Gate::Run("startup")));
    }

    #[test]
    fn static_scene_stops_idle_probes() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        assert!(matches!(
            scheduler.check(now, true, None, false),
            Gate::Run("startup")
        ));
        scheduler.record_run(false, Duration::from_millis(20), now);

        // 前若干帧用于确认静态；期间冷却到点仍会正常探测一次。
        for i in 0..STATIC_FRAMES_TO_LOCK {
            let frame_at = now + Duration::from_millis(33 * (i as u64 + 1));
            let _ = scheduler.check(frame_at, true, None, false);
        }
        // 静态锁定后：即便冷却早已过去，也不再空跑 YOLO。
        let after_lock = now + Duration::from_millis(33 * (STATIC_FRAMES_TO_LOCK as u64 + 1));
        assert!(
            matches!(scheduler.check(after_lock, true, None, false), Gate::Skip),
            "静态锁定后不应触发 idle_probe"
        );
        assert!(
            matches!(
                scheduler.check(now + Duration::from_secs(10), true, None, false),
                Gate::Skip
            ),
            "静态锁定后长时间也不应空跑"
        );
    }

    #[test]
    fn scene_change_or_track_event_wakes_static_lock() {
        let mut scheduler = YoloScheduler::new();
        let now = Instant::now();
        scheduler.record_run(false, Duration::from_millis(20), now);
        for _ in 0..STATIC_FRAMES_TO_LOCK {
            scheduler.check(now, true, None, false);
        }
        let later = now + Duration::from_secs(10);

        assert!(matches!(
            scheduler.check(later, true, None, true),
            Gate::Run("scene_change")
        ));
        // 场景变化解锁后，下一帧起恢复空闲探测。
        assert!(matches!(
            scheduler.check(later + Duration::from_secs(1), true, None, false),
            Gate::Run("idle_probe")
        ));

        // 重新锁定后，Track 重定位仍能唤醒。
        for _ in 0..STATIC_FRAMES_TO_LOCK {
            scheduler.check(later + Duration::from_secs(2), true, None, false);
        }
        assert!(matches!(
            scheduler.check(
                later + Duration::from_secs(20),
                false,
                Some("relocate"),
                false
            ),
            Gate::Run("relocate")
        ));
    }
}
