use super::decoder::{RoiDecoder, TextDeduplicator};
use super::tracker::{
    DROP_MISS_STREAK, Track, intersection_over_union, lost_reason, track_decode,
    update_window_streak,
};
use super::types::{
    BarcodeDetection, MonitorMode, MonitorRequest, MonitorStatus, RgbFrame, ScanWindow,
    resolve_model_path,
};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use image::{DynamicImage, ImageBuffer, Rgb, RgbImage};
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};
use ultralytics_inference::{InferenceConfig, YOLOModel};

pub type SharedMonitorStatus = Arc<RwLock<MonitorStatus>>;

pub struct MonitorWorker {
    frame_tx: Sender<RgbFrame>,
    stop_tx: Sender<()>,
    join: Option<JoinHandle<()>>,
}

impl MonitorWorker {
    pub fn start(request: MonitorRequest, status: SharedMonitorStatus) -> Result<Self, String> {
        request.validate()?;
        let mut request = request;
        let original_path = request.model_path.clone();
        request.model_path = resolve_model_path(&original_path)
            .to_string_lossy()
            .into_owned();
        if !Path::new(&request.model_path).is_file()
            && !Path::new(&original_path)
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("yolo"))
        {
            return Err(format!(
                "模型文件不存在：{original_path}（已检查项目根目录、models 和 src-tauri，请放置模型或填写完整路径）"
            ));
        }
        let (frame_tx, frame_rx) = bounded::<RgbFrame>(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let join = thread::Builder::new()
            .name("barcode-yolo-monitor".into())
            .spawn(move || run_inference(request, status, frame_rx, stop_rx, ready_tx))
            .map_err(|error| format!("启动条码监听线程失败：{error}"))?;

        match ready_rx.recv() {
            Ok(Ok(())) => Ok(Self {
                frame_tx,
                stop_tx,
                join: Some(join),
            }),
            Ok(Err(error)) => {
                let _ = join.join();
                Err(error)
            }
            Err(error) => {
                let _ = join.join();
                Err(format!("条码监听线程启动失败：{error}"))
            }
        }
    }

    pub fn submit(&self, width: u32, height: u32, rgb: &[u8]) {
        // 推理未取走上帧时直接丢弃本次采样：先判满再拷贝，避免无谓的整帧分配。
        if self.frame_tx.is_full() {
            return;
        }
        let frame = RgbFrame {
            width,
            height,
            data: Arc::from(rgb),
        };
        let _ = self.frame_tx.try_send(frame);
    }

    fn stop_inner(&mut self) {
        let _ = self.stop_tx.try_send(());
        if let Some(join) = self.join.take()
            && join.join().is_err()
        {
            eprintln!("条码监听线程异常退出");
        }
    }
}

impl Drop for MonitorWorker {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

/// YOLO 触发门控：时间冷却 + 空检测退避 + 场景变化打断 + 预算保护。
struct YoloScheduler {
    last_yolo_at: Option<Instant>,
    interval: Duration,
    /// 连续空检出（YOLO 运行但无任何检出）次数。
    empty_streak: u32,
    /// 最近一次 YOLO 推理耗时。
    last_inference: Duration,
}

/// 门控判定结果：Run 携带触发原因（写入状态指标 trigger_reason）。
enum Gate {
    Run(&'static str),
    Skip,
}

impl YoloScheduler {
    fn new() -> Self {
        Self {
            last_yolo_at: None,
            interval: Duration::from_millis(100),
            empty_streak: 0,
            last_inference: Duration::ZERO,
        }
    }

    fn check(
        &mut self,
        now: Instant,
        tracks_empty: bool,
        urgent_reason: Option<&'static str>,
        scene_changed: bool,
    ) -> Gate {
        let Some(last) = self.last_yolo_at else {
            return Gate::Run("startup");
        };
        // 预算保护：推理比冷却还慢时跳过本轮，并逐步拉长冷却避免持续丢帧。
        if !self.last_inference.is_zero() && self.last_inference > self.interval {
            self.interval = (self.interval + self.interval / 2).min(Duration::from_millis(2000));
            return Gate::Skip;
        }
        // 时间门控：previous 为空也禁止下一帧立刻重试 YOLO。
        if now.duration_since(last) >= self.interval {
            return Gate::Run(urgent_reason.unwrap_or("idle_probe"));
        }
        // 场景变化门控：画面突变且无 Track 可跟随时打断冷却，立即检测一次。
        if scene_changed && tracks_empty {
            return Gate::Run("scene_change");
        }
        Gate::Skip
    }

    fn record_run(&mut self, found: bool, inference: Duration, now: Instant) {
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

/// 小尺寸灰度帧差，用于场景变化门控。
struct SceneMonitor {
    previous: Option<Vec<u8>>,
}

const SCENE_WIDTH: usize = 64;
const SCENE_HEIGHT: usize = 36;
/// 平均绝对灰度差阈值：超过则判定画面发生变化。
const SCENE_DIFF_THRESHOLD: f32 = 6.0;

impl SceneMonitor {
    fn new() -> Self {
        Self { previous: None }
    }

    fn changed(&mut self, frame: &RgbFrame) -> bool {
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

fn run_inference(
    request: MonitorRequest,
    status: SharedMonitorStatus,
    frame_rx: Receiver<RgbFrame>,
    stop_rx: Receiver<()>,
    ready_tx: Sender<Result<(), String>>,
) {
    let config = InferenceConfig::new()
        .with_confidence(request.confidence)
        .with_iou(request.iou);
    let mut model = match YOLOModel::load_with_config(&request.model_path, config) {
        Ok(model) => {
            if let Ok(mut current) = status.write() {
                current.running = true;
                current.last_error = None;
            }
            let _ = ready_tx.send(Ok(()));
            model
        }
        Err(error) => {
            let message = format!("加载条码 ONNX 模型失败：{error}");
            if let Ok(mut current) = status.write() {
                current.running = false;
                current.last_error = Some(message.clone());
            }
            let _ = ready_tx.send(Err(message));
            return;
        }
    };

    // 按模型类别名配置解码器（只启用对应码制），整个监听周期复用。
    let mut decoder = RoiDecoder::new(model.names());
    let mut deduplicator = TextDeduplicator::default();
    let mut scheduler = YoloScheduler::new();
    let mut scene = SceneMonitor::new();
    let mut tracks: Vec<Track> = Vec::new();
    let mut next_track_id = 1u64;
    // 置信度滞回：已有 Track 跟随用低阈值，新建 Track 用请求的高阈值。
    let follow_confidence = (request.confidence - 0.2).max(0.15);

    loop {
        if stop_rx.try_recv().is_ok() {
            break;
        }
        match frame_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(frame) => {
                let now = Instant::now();
                let scene_changed = scene.changed(&frame);

                // 1) 逐 Track ROI 解码：解码只更新内容字段，失败不删 Track。
                //    删除只看 YOLO 关联层面的证据：连续 miss / 连续越出 scan_window。
                let mut track_lost = false;
                let mut tracked_count = 0usize;
                if !tracks.is_empty() {
                    let mut kept = Vec::with_capacity(tracks.len());
                    for mut track in tracks.drain(..) {
                        track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now);
                        update_window_streak(&mut track, request.scan_window, &frame);
                        if lost_reason(&track).is_some() {
                            track_lost = true;
                            continue;
                        }
                        kept.push(track);
                    }
                    tracked_count = kept.len();
                    tracks = kept;
                }

                // 2) YOLO 门控：有健康 Track 时不触发 YOLO；解码连续失败的 Track
                //    只发"重定位"请求让 YOLO 刷新 bbox，Track 本身保留。
                let urgent_reason = if track_lost {
                    Some("track_lost")
                } else if tracks.iter().any(Track::wants_relocate) {
                    Some("relocate")
                } else {
                    None
                };
                let need_yolo = urgent_reason.is_some() || tracks.is_empty();
                let mut yolo_skipped = false;
                let mut trigger_reason = None;
                let mut inference_ms = None;
                let mut fatal_error = None;
                if need_yolo {
                    match scheduler.check(now, tracks.is_empty(), urgent_reason, scene_changed) {
                        Gate::Run(reason) => {
                            trigger_reason = Some(reason);
                            let started = Instant::now();
                            match predict_frame(&mut model, &frame, request.scan_window) {
                                Ok(detections) => {
                                    let inference = started.elapsed();
                                    inference_ms = Some(inference.as_millis() as u64);
                                    scheduler.record_run(!detections.is_empty(), inference, now);
                                    rebuild_tracks(
                                        detections,
                                        &mut tracks,
                                        &mut next_track_id,
                                        &mut decoder,
                                        &mut deduplicator,
                                        &frame,
                                        follow_confidence,
                                        request.confidence,
                                        now,
                                    );
                                }
                                Err(error) => {
                                    scheduler.record_run(false, started.elapsed(), now);
                                    tracks.clear();
                                    fatal_error = Some(error);
                                }
                            }
                        }
                        Gate::Skip => yolo_skipped = true,
                    }
                }

                // 3) 汇总状态。
                if let Ok(mut current) = status.write() {
                    if let Some(reason) = trigger_reason {
                        current.inference_frames += 1;
                        current.mode = MonitorMode::Yolo;
                        current.trigger_reason = Some(reason.to_string());
                        if let Some(ms) = inference_ms {
                            current.last_inference_ms = Some(ms);
                        }
                    }
                    if tracked_count > 0 {
                        current.roi_frames += 1;
                        if trigger_reason.is_none() {
                            current.mode = MonitorMode::Roi;
                        }
                    }
                    if yolo_skipped {
                        current.yolo_skipped += 1;
                    }
                    current.detections =
                        tracks.iter().map(|track| track.detection.clone()).collect();
                    match fatal_error {
                        Some(error) => current.last_error = Some(error),
                        None => current.last_error = None,
                    }
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
    }

    if let Ok(mut current) = status.write() {
        *current = MonitorStatus::default();
    }
}

/// YOLO 检出帧后重建 Track 集合：命中更新、未命中高置信新建、旧 Track 累计 miss。
#[allow(clippy::too_many_arguments)]
fn rebuild_tracks(
    detections: Vec<BarcodeDetection>,
    tracks: &mut Vec<Track>,
    next_track_id: &mut u64,
    decoder: &mut RoiDecoder,
    deduplicator: &mut TextDeduplicator,
    frame: &RgbFrame,
    follow_confidence: f32,
    new_confidence: f32,
    now: Instant,
) {
    let associated = associate_detections(detections, tracks, follow_confidence, new_confidence);
    let mut previous: HashMap<u64, Track> =
        tracks.drain(..).map(|track| (track.id, track)).collect();
    let mut rebuilt = Vec::with_capacity(associated.len() + previous.len());
    for (detection, track_id) in associated {
        let mut track = match track_id.and_then(|id| previous.remove(&id)) {
            Some(mut track) => {
                // 命中：Track bbox 更新为最新检出框（位置归 YOLO 管），跟踪状态复位（保留已解码文本）。
                track.detection.x = detection.x;
                track.detection.y = detection.y;
                track.detection.width = detection.width;
                track.detection.height = detection.height;
                track.detection.confidence = detection.confidence;
                track.fail_streak = 0;
                track.miss_streak = 0;
                track.window_out_streak = 0;
                track.roi_level = 0;
                track.tight_bounds = None;
                track
            }
            None => {
                let id = *next_track_id;
                *next_track_id += 1;
                Track::new(id, detection)
            }
        };
        // YOLO 检出帧同步做一次冷启动 ROI 解码，刷新文本并收紧 bounds。
        track_decode(decoder, frame, &mut track, deduplicator, now);
        rebuilt.push(track);
    }
    // 本轮未命中的旧 Track：累计 miss，连续未命中才删除，避免单次漏检误杀。
    for (_, mut track) in previous {
        track.miss_streak += 1;
        if track.miss_streak < DROP_MISS_STREAK {
            rebuilt.push(track);
        }
    }
    *tracks = rebuilt;
}

/// 新检测框与现有 Track 关联匹配的 IOU 阈值（严格大于）。
const YOLO_TRACK_MATCH_IOU: f32 = 0.35;

/// YOLO 检测帧专属关联逻辑：检出框（已映射回原始输入帧坐标系）与现有 Track
/// 按 IOU>0.35 做一对一匹配，并施加置信度滞回：
/// - 低于跟随阈值的检出直接丢弃；
/// - 命中 Track 的检出沿用低阈值，Track ROI 更新为最新检出框；
/// - 未命中的检出只有达到新建阈值的高置信框才新建 Track；
/// - 本轮没有匹配上的旧 Track 由调用方累计 miss_streak。
fn associate_detections(
    detections: Vec<BarcodeDetection>,
    tracks: &[Track],
    follow_confidence: f32,
    new_confidence: f32,
) -> Vec<(BarcodeDetection, Option<u64>)> {
    let mut track_matched = vec![false; tracks.len()];
    let mut associated = Vec::with_capacity(detections.len());
    for detection in detections {
        if detection.confidence < follow_confidence {
            continue;
        }
        let mut best_track = None;
        let mut best_iou = YOLO_TRACK_MATCH_IOU;
        for (index, track) in tracks.iter().enumerate() {
            if track_matched[index] {
                continue;
            }
            let iou = intersection_over_union(&detection, &track.detection);
            if iou > best_iou {
                best_track = Some(index);
                best_iou = iou;
            }
        }
        match best_track {
            Some(index) => {
                track_matched[index] = true;
                associated.push((detection, Some(tracks[index].id)));
            }
            None if detection.confidence >= new_confidence => {
                associated.push((detection, None));
            }
            None => {}
        }
    }
    associated
}

fn predict_frame(
    model: &mut YOLOModel,
    frame: &RgbFrame,
    scan_window: Option<ScanWindow>,
) -> Result<Vec<BarcodeDetection>, String> {
    // 在共享帧缓冲上建零拷贝视图：有扫码窗口时只拷贝窗口大小的像素，不再 clone 整帧。
    let view = ImageBuffer::<Rgb<u8>, Arc<[u8]>>::from_raw(
        frame.width,
        frame.height,
        Arc::clone(&frame.data),
    )
    .ok_or_else(|| "RGB 帧大小与分辨率不匹配".to_string())?;

    // 推理前裁剪预先配置的固定扫码子窗口（相对比例按当前帧真实分辨率换算），
    // 解决高分辨率下条码像素偏小漏检；未配置时整幅画面送入 YOLO。
    let (input, origin) = match scan_window {
        Some(window) => {
            let (x, y, width, height) = window.resolve(frame.width, frame.height);
            let cropped = image::imageops::crop_imm(&view, x, y, width, height).to_image();
            (DynamicImage::ImageRgb8(cropped), [x as f32, y as f32])
        }
        None => (
            DynamicImage::ImageRgb8(
                RgbImage::from_raw(frame.width, frame.height, frame.data.to_vec())
                    .ok_or_else(|| "RGB 帧大小与分辨率不匹配".to_string())?,
            ),
            [0.0, 0.0],
        ),
    };

    let results = model
        .predict_image(&input, "camera-frame".into())
        .map_err(|error| format!("条码推理失败：{error}"))?;

    let mut detections = Vec::new();
    for result in results {
        let Some(boxes) = result.boxes else {
            continue;
        };
        let xyxy = boxes.xyxy();
        for index in 0..boxes.len() {
            let class_id = boxes.cls()[index] as usize;
            let class_name = result
                .names
                .get(&class_id)
                .map_or("unknown", String::as_str)
                .to_string();
            let coordinates = xyxy.row(index);
            // 子窗口坐标加裁剪原点偏移，映射回原始输入帧坐标系；clamp 使用整帧尺寸。
            detections.push(BarcodeDetection::from_xyxy(
                [
                    coordinates[0] + origin[0],
                    coordinates[1] + origin[1],
                    coordinates[2] + origin[0],
                    coordinates[3] + origin[1],
                ],
                boxes.conf()[index],
                class_id,
                class_name,
                frame.width,
                frame.height,
            ));
        }
    }
    Ok(detections)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn detection_with_conf(xyxy: [f32; 4], confidence: f32) -> BarcodeDetection {
        BarcodeDetection::from_xyxy(xyxy, confidence, 7, "qr".into(), 200, 200)
    }

    fn detection(xyxy: [f32; 4]) -> BarcodeDetection {
        detection_with_conf(xyxy, 0.9)
    }

    fn track(id: u64, xyxy: [f32; 4]) -> Track {
        Track::new(id, detection(xyxy))
    }

    fn frame(size: u32, value: u8) -> RgbFrame {
        RgbFrame {
            width: size,
            height: size,
            data: vec![value; (size * size * 3) as usize].into(),
        }
    }

    // ---- 空检测退避 ----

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

    // ---- 场景变化检测 ----

    #[test]
    fn scene_monitor_detects_static_and_change() {
        let mut scene = SceneMonitor::new();
        let dark = frame(64, 0);
        assert!(!scene.changed(&dark)); // 首帧只建基线
        assert!(!scene.changed(&frame(64, 1))); // 几乎静止
        assert!(scene.changed(&frame(64, 255))); // 画面突变
    }

    // ---- 置信度滞回 + 关联 ----

    #[test]
    fn matched_track_roi_updates_and_unmatched_old_track_is_dropped() {
        let tracks = vec![
            track(1, [10.0, 10.0, 50.0, 50.0]),
            track(2, [150.0, 150.0, 190.0, 190.0]),
        ];
        let detections = vec![detection([12.0, 12.0, 54.0, 54.0])];
        let associated = associate_detections(detections, &tracks, 0.4, 0.6);
        // 命中 Track 1（沿用其 id），未命中的旧 Track 2 不在结果中（由调用方累计 miss）。
        assert_eq!(associated.len(), 1);
        assert_eq!(associated[0].1, Some(1));
        assert_eq!(associated[0].0.x, 12.0);
    }

    #[test]
    fn low_confidence_detection_can_follow_but_not_create_track() {
        let tracks = vec![track(1, [10.0, 10.0, 50.0, 50.0])];
        // 低置信（0.45）命中旧 Track：允许跟随。
        let follow = vec![detection_with_conf([12.0, 12.0, 54.0, 54.0], 0.45)];
        let associated = associate_detections(follow, &tracks, 0.4, 0.6);
        assert_eq!(associated.len(), 1);
        assert_eq!(associated[0].1, Some(1));
        // 低置信未命中：不新建 Track，避免抖动反复新建/丢失。
        let create = vec![detection_with_conf([100.0, 100.0, 140.0, 140.0], 0.45)];
        let associated = associate_detections(create, &tracks, 0.4, 0.6);
        assert!(associated.is_empty());
        // 低于跟随阈值的检出直接丢弃。
        let too_low = vec![detection_with_conf([12.0, 12.0, 54.0, 54.0], 0.3)];
        let associated = associate_detections(too_low, &tracks, 0.4, 0.6);
        assert!(associated.is_empty());
    }

    #[test]
    fn high_confidence_unmatched_detection_creates_new_track() {
        let tracks = vec![track(1, [10.0, 10.0, 50.0, 50.0])];
        let detections = vec![detection([100.0, 100.0, 140.0, 140.0])];
        let associated = associate_detections(detections, &tracks, 0.4, 0.6);
        assert_eq!(associated.len(), 1);
        assert_eq!(associated[0].1, None);
    }

    #[test]
    fn iou_below_threshold_does_not_match() {
        let tracks = vec![track(1, [0.0, 0.0, 50.0, 50.0])];
        let detections = vec![detection([30.0, 30.0, 80.0, 80.0])];
        let associated = associate_detections(detections, &tracks, 0.4, 0.6);
        assert_eq!(associated.len(), 1);
        assert_eq!(associated[0].1, None);
    }

    #[test]
    fn one_track_matches_at_most_one_detection() {
        let tracks = vec![track(1, [10.0, 10.0, 60.0, 60.0])];
        let detections = vec![
            detection([12.0, 12.0, 62.0, 62.0]),
            detection([14.0, 14.0, 64.0, 64.0]),
        ];
        let associated = associate_detections(detections, &tracks, 0.4, 0.6);
        // 一个命中更新，一个作为新 Track，旧 Track 只被消费一次。
        assert_eq!(associated.len(), 2);
        assert_eq!(associated[0].1, Some(1));
        assert_eq!(associated[1].1, None);
    }

    // ---- scan_window 坐标映射 ----

    #[test]
    fn scan_window_detection_maps_back_to_full_frame() {
        let window = ScanWindow {
            x: 0.25,
            y: 0.5,
            width: 0.5,
            height: 0.5,
        };
        let (x, y, width, height) = window.resolve(800, 600);
        assert_eq!((x, y, width, height), (200, 300, 400, 300));
        let origin = [x as f32, y as f32];
        // 窗口内检出框 (10, 20, 110, 120)，加原点偏移映射回原图。
        let detection = BarcodeDetection::from_xyxy(
            [
                10.0 + origin[0],
                20.0 + origin[1],
                110.0 + origin[0],
                120.0 + origin[1],
            ],
            0.9,
            0,
            "qr".into(),
            800,
            600,
        );
        assert_eq!(detection.x, 210.0);
        assert_eq!(detection.y, 320.0);
        assert_eq!(detection.width, 100.0);
        assert_eq!(detection.height, 100.0);
    }
}
