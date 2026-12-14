use super::decoder::{RoiDecoder, TextDeduplicator};
use super::tracker::{
    DROP_MISS_STREAK, Track, intersection_over_union, lost_reason, track_decode,
    update_window_streak,
};
use super::types::{
    BarcodeDetection, ImageScanResult, MonitorMode, MonitorRequest, MonitorStatus, RgbFrame,
    centered_scan_window, resolve_model_path,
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

/// 静态图片一次性扫描：整图 YOLO 检出 → 逐检出建临时 Track → ROI 解码。
/// 与视频流监听复用同一条检测/解码路径（predict_frame / track_decode），
/// 但没有调度门控、关联匹配与跨帧状态：
/// - 上传图片不做识别区裁剪：整幅送入 YOLO，角落的条码也不能漏；
/// - 静态图没有"下一帧"，解码失败时原地走完 ROI 弹性阶梯
///   （冷启动 15% → 外扩 30% → 回冷启动），等价于视频里连续失败后的重试；
/// - 多帧平均降噪不适用：同一帧平均 N 次噪声不变，无收益。
/// 每次扫描独立加载模型：一次性流程不做常驻缓存，避免与监听线程争抢模型。
pub fn scan_still_image(
    request: &MonitorRequest,
    image_bytes: &[u8],
) -> Result<ImageScanResult, String> {
    request.validate()?;
    let model_path = resolve_model_path(&request.model_path);
    if !model_path.is_file() {
        return Err(format!(
            "模型文件不存在：{}（已检查项目根目录、models 和 src-tauri）",
            request.model_path
        ));
    }
    let rgb = image::load_from_memory(image_bytes)
        .map_err(|error| format!("图片解码失败（请上传 JPEG/PNG 图片）：{error}"))?
        .to_rgb8();
    let (width, height) = rgb.dimensions();
    let frame = RgbFrame {
        width,
        height,
        data: rgb.into_raw().into(),
    };

    let config = InferenceConfig::new()
        .with_confidence(request.confidence)
        .with_iou(request.iou);
    let mut model = YOLOModel::load_with_config(&model_path, config)
        .map_err(|error| format!("加载条码 ONNX 模型失败：{error}"))?;
    let mut decoder = RoiDecoder::new(model.names());
    let mut deduplicator = TextDeduplicator::default();

    let started = Instant::now();
    let detections = predict_frame(&mut model, &frame, None)?;
    let inference_ms = started.elapsed().as_millis() as u64;

    let now = Instant::now();
    let mut results = Vec::with_capacity(detections.len());
    for (index, detection) in detections.into_iter().enumerate() {
        let mut track = Track::new(index as u64 + 1, detection);
        // fail_streak 为 0 即解码成功；否则 track_decode 内部已把 roi_level 推到下一级。
        for _ in 0..3 {
            track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now);
            if track.fail_streak == 0 {
                break;
            }
        }
        results.push(track.detection);
    }
    Ok(ImageScanResult {
        width,
        height,
        inference_ms,
        detections: results,
    })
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
                // 固定居中的识别区（每维上限 640）：越窗判定与 YOLO 裁剪共用同一窗口。
                let scan_window = centered_scan_window(frame.width, frame.height);

                // 1) 逐 Track ROI 解码：解码只更新内容字段，失败不删 Track。
                //    删除只看 YOLO 关联层面的证据：连续 miss / 连续越出识别区。
                let mut track_lost = false;
                let mut tracked_count = 0usize;
                if !tracks.is_empty() {
                    let mut kept = Vec::with_capacity(tracks.len());
                    for mut track in tracks.drain(..) {
                        track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now);
                        update_window_streak(&mut track, scan_window);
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
                            match predict_frame(&mut model, &frame, scan_window) {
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
                track.detection.corners = detection.corners;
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

/// 对一帧做 YOLO 检出。window 为帧像素坐标 (x, y, width, height) 的识别区子窗口
/// （固定居中、每维上限 640，见 centered_scan_window）；None 表示整幅送检
/// （小分辨率视频帧与上传图片：角落的条码也不能漏）。
fn predict_frame(
    model: &mut YOLOModel,
    frame: &RgbFrame,
    window: Option<(u32, u32, u32, u32)>,
) -> Result<Vec<BarcodeDetection>, String> {
    // 在共享帧缓冲上建零拷贝视图：有识别区时只拷贝窗口大小的像素，不再 clone 整帧。
    let view = ImageBuffer::<Rgb<u8>, Arc<[u8]>>::from_raw(
        frame.width,
        frame.height,
        Arc::clone(&frame.data),
    )
    .ok_or_else(|| "RGB 帧大小与分辨率不匹配".to_string())?;

    // 高分辨率下条码像素偏小易漏检，只把识别区子窗口送入 YOLO；小分辨率整幅送检。
    let (input, origin) = match window {
        Some((x, y, width, height)) => {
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
    for result in &results {
        detections.extend(result_detections(result, origin, frame.width, frame.height));
    }
    Ok(detections)
}

/// 统一 Detect/Pose 的普通框与 OBB 的旋转框。OBB 同时保留四角点和最小轴对齐
/// 外接框：前者用于界面展示，后者供 Track 关联和 ROI 解码使用。
fn result_detections(
    result: &ultralytics_inference::Results,
    origin: [f32; 2],
    frame_width: u32,
    frame_height: u32,
) -> Vec<BarcodeDetection> {
    let class_name = |class_id: usize| {
        result
            .names
            .get(&class_id)
            .map_or("unknown", String::as_str)
            .to_string()
    };
    let mut detections = Vec::new();
    if let Some(obb) = &result.obb {
        let corners = obb.xyxyxyxy();
        let confidence = obb.conf();
        let classes = obb.cls();
        for index in 0..obb.len() {
            let class_id = classes[index] as usize;
            // 子窗口四角加裁剪原点偏移，映射回原始输入帧坐标系。
            let point = |corner: usize| {
                [
                    corners[[index, corner, 0]] + origin[0],
                    corners[[index, corner, 1]] + origin[1],
                ]
            };
            detections.push(BarcodeDetection::from_corners(
                [point(0), point(1), point(2), point(3)],
                confidence[index],
                class_id,
                class_name(class_id),
                frame_width,
                frame_height,
            ));
        }
    } else if let Some(boxes) = &result.boxes {
        let xyxy = boxes.xyxy();
        let confidence = boxes.conf();
        let classes = boxes.cls();
        for index in 0..boxes.len() {
            let class_id = classes[index] as usize;
            let coordinates = xyxy.row(index);
            // 子窗口坐标加裁剪原点偏移，映射回原始输入帧坐标系。
            detections.push(BarcodeDetection::from_xyxy(
                [
                    coordinates[0] + origin[0],
                    coordinates[1] + origin[1],
                    coordinates[2] + origin[0],
                    coordinates[3] + origin[1],
                ],
                confidence[index],
                class_id,
                class_name(class_id),
                frame_width,
                frame_height,
            ));
        }
    }
    detections
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 端到端：上传 PNG 字节 → YOLO 全图检出 → ROI 解码出文本。
    /// 依赖本地模型文件，缺失时跳过（CI 无模型环境不因此失败）。
    #[test]
    fn scan_still_image_smoke() {
        use super::super::decoder::test_util::i25_image;
        use image::ImageFormat;
        use std::io::Cursor;
        if !resolve_model_path("models/barcode-yolo.onnx").is_file() {
            eprintln!("跳过端到端扫描测试：未找到 barcode-yolo.onnx");
            return;
        }
        let mut canvas = RgbImage::from_pixel(640, 480, image::Rgb([255, 255, 255]));
        image::imageops::overlay(&mut canvas, &i25_image("12345670", 4, 96), 120, 200);
        let mut png = Vec::new();
        image::DynamicImage::ImageRgb8(canvas)
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let request = MonitorRequest {
            model_path: "models/barcode-yolo.onnx".into(),
            confidence: 0.25,
            iou: 0.45,
        };
        let result = scan_still_image(&request, &png).unwrap();
        assert_eq!((result.width, result.height), (640, 480));
        let detection = result
            .detections
            .iter()
            .find(|detection| detection.text.is_some())
            .expect("YOLO 应检出且 ROI 应解码出合成 I25 条码");
        assert_eq!(detection.text.as_deref(), Some("12345670"));
        assert_eq!(detection.format.as_deref(), Some("I25"));
    }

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

    // ---- 识别区坐标映射 ----

    fn inference_result() -> ultralytics_inference::Results {
        ultralytics_inference::Results::new(
            ndarray::Array3::zeros((480, 640, 3)),
            "test".into(),
            Arc::new(HashMap::from([(0, "barcode".to_string())])),
            ultralytics_inference::Speed::default(),
            (640, 640),
        )
    }

    #[test]
    fn obb_results_include_oriented_corners() {
        let mut result = inference_result();
        result.obb = Some(ultralytics_inference::Obb::new(
            ndarray::array![[
                100.0,
                100.0,
                80.0,
                40.0,
                std::f32::consts::FRAC_PI_2,
                0.9,
                0.0
            ]],
            (480, 640),
        ));

        let detections = result_detections(&result, [10.0, 20.0], 640, 480);
        assert_eq!(detections.len(), 1);
        let detection = &detections[0];
        assert!((detection.x - 90.0).abs() < 0.001);
        assert!((detection.y - 80.0).abs() < 0.001);
        assert!((detection.width - 40.0).abs() < 0.001);
        assert!((detection.height - 80.0).abs() < 0.001);
        let corners = detection.corners.expect("OBB 必须保留四角点");
        let expected = [[90.0, 160.0], [130.0, 160.0], [130.0, 80.0], [90.0, 80.0]];
        for (actual, expected) in corners.iter().zip(expected) {
            assert!((actual[0] - expected[0]).abs() < 0.001);
            assert!((actual[1] - expected[1]).abs() < 0.001);
        }
        assert_eq!(detection.confidence, 0.9);
        assert_eq!(detection.class_name, "barcode");
    }

    #[test]
    fn regular_box_results_remain_supported() {
        let mut result = inference_result();
        result.boxes = Some(ultralytics_inference::Boxes::new(
            ndarray::array![[10.0, 20.0, 110.0, 120.0, 0.8, 0.0]],
            (480, 640),
        ));

        let detections = result_detections(&result, [0.0, 0.0], 640, 480);
        assert_eq!(detections.len(), 1);
        assert_eq!(detections[0].x, 10.0);
        assert_eq!(detections[0].y, 20.0);
        assert_eq!(detections[0].width, 100.0);
        assert_eq!(detections[0].height, 100.0);
        assert_eq!(detections[0].corners, None);
    }

    #[test]
    fn scan_window_detection_maps_back_to_full_frame() {
        // 800×600 帧的居中识别区：宽超 640 → (80, 0, 640, 600)。
        let window = centered_scan_window(800, 600).expect("800×600 应裁剪识别区");
        assert_eq!(window, (80, 0, 640, 600));
        let origin = [window.0 as f32, window.1 as f32];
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
        assert_eq!(detection.x, 90.0);
        assert_eq!(detection.y, 20.0);
        assert_eq!(detection.width, 100.0);
        assert_eq!(detection.height, 100.0);
    }
}
