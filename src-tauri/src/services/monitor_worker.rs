//! 条码监听线程：消费采集帧，驱动 逐 Track ROI 解码 → YOLO 门控 → Track 重建 主循环。

use super::dedup::TextDeduplicator;
use super::inference::predict_frame;
use super::roi_decoder::{RoiDecoder, track_decode};
use super::scene_monitor::SceneMonitor;
use super::track_manager::rebuild_tracks;
use super::yolo_scheduler::{Gate, YoloScheduler};
use crate::core::tracker::{Track, lost_reason, update_window_streak};
use crate::data::frame::RgbFrame;
use crate::data::model_pool::SharedYoloModel;
use crate::data::monitor_types::{
    MonitorMode, MonitorRequest, MonitorStatus, centered_scan_window,
};
use crate::data::upload::{UploadCandidate, UploadProducer};
use crossbeam_channel::{Receiver, RecvTimeoutError, Sender, bounded};
use std::sync::{Arc, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub type SharedMonitorStatus = Arc<RwLock<MonitorStatus>>;

/// 上传投递上下文：候选事件的来源盖章（camera/rtsp 与设备名）在会话层确定，
/// track_decode 只产出内容字段。producer 内部只 try_send，绝不阻塞本线程。
#[derive(Clone)]
pub struct UploadContext {
    pub producer: UploadProducer,
    pub source: &'static str,
    pub device_name: Option<String>,
}

pub struct MonitorWorker {
    frame_tx: Sender<RgbFrame>,
    stop_tx: Sender<()>,
    join: Option<JoinHandle<()>>,
}

impl MonitorWorker {
    /// 模型由调用方从池里取出（可能已在启动窗口预热加载），此处绝不阻塞在模型加载上。
    pub fn start(
        request: MonitorRequest,
        status: SharedMonitorStatus,
        model: SharedYoloModel,
        upload: Option<UploadContext>,
    ) -> Result<Self, String> {
        request.validate()?;
        let (frame_tx, frame_rx) = bounded::<RgbFrame>(1);
        let (stop_tx, stop_rx) = bounded::<()>(1);
        let (ready_tx, ready_rx) = bounded::<Result<(), String>>(1);
        let join = thread::Builder::new()
            .name("barcode-yolo-monitor".into())
            .spawn(move || {
                run_inference(request, status, model, upload, frame_rx, stop_rx, ready_tx);
            })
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
            tracing::error!("条码监听线程异常退出");
        }
    }
}

impl Drop for MonitorWorker {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

fn run_inference(
    request: MonitorRequest,
    status: SharedMonitorStatus,
    model: SharedYoloModel,
    upload: Option<UploadContext>,
    frame_rx: Receiver<RgbFrame>,
    stop_rx: Receiver<()>,
    ready_tx: Sender<Result<(), String>>,
) {
    // 模型已由命令层从池中加载好并传入，监听线程只做短暂锁推理，不再阻塞在加载上。
    if let Ok(mut current) = status.write() {
        current.running = true;
        current.last_error = None;
    }
    let _ = ready_tx.send(Ok(()));

    // 按模型类别名配置解码器（只启用对应码制），整个监听周期复用。
    // names 在构造时复制到解码器，不长期持有模型锁。
    let names = match model.lock() {
        Ok(guard) => guard.names().clone(),
        Err(_) => {
            tracing::error!("条码监听：模型锁已损坏");
            return;
        }
    };
    let mut decoder = RoiDecoder::new(&names);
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
                // 固定居中的识别区（每维上限 1280）：越窗判定与 YOLO 裁剪共用同一窗口。
                let scan_window = centered_scan_window(frame.width, frame.height);

                // 1) 逐 Track ROI 解码：解码只更新内容字段，失败不删 Track。
                //    删除只看 YOLO 关联层面的证据：连续 miss / 连续越出识别区。
                //    "新解码成功"冒泡为上传候选，帧末统一投递（try_send，零阻塞）。
                let mut track_lost = false;
                let mut tracked_count = 0usize;
                let mut candidates: Vec<UploadCandidate> = Vec::new();
                if !tracks.is_empty() {
                    let mut kept = Vec::with_capacity(tracks.len());
                    for mut track in tracks.drain(..) {
                        if let Some(candidate) =
                            track_decode(&mut decoder, &frame, &mut track, &mut deduplicator, now)
                        {
                            candidates.push(candidate);
                        }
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
                            let prediction = model
                                .lock()
                                .map_err(|_| "模型锁已损坏".to_string())
                                .and_then(|mut guard| {
                                    predict_frame(&mut guard, &frame, scan_window)
                                });
                            match prediction {
                                Ok(detections) => {
                                    let inference = started.elapsed();
                                    inference_ms = Some(inference.as_millis() as u64);
                                    scheduler.record_run(!detections.is_empty(), inference, now);
                                    let rebuilt = rebuild_tracks(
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
                                    candidates.extend(rebuilt);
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

                // 4) 投递上传候选：盖章来源后 try_send 进 Q1，立即返回——
                //    不查库、不发网络，下游任何故障都不反压监听线程。
                if let Some(upload) = &upload {
                    for mut candidate in candidates {
                        candidate.source = upload.source.to_string();
                        candidate.device_name = upload.device_name.clone();
                        upload.producer.emit(candidate);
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
