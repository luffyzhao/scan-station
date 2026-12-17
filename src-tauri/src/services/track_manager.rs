//! YOLO 检出后的 Track 重建：IoU 关联、置信度滞回、miss 累计。

use super::dedup::TextDeduplicator;
use super::roi_decoder::{RoiDecoder, track_decode};
use crate::core::tracker::{DROP_MISS_STREAK, Track, intersection_over_union};
use crate::data::frame::RgbFrame;
use crate::data::monitor_types::BarcodeDetection;
use crate::data::upload::UploadCandidate;
use std::collections::HashMap;
use std::time::Instant;

/// YOLO 检出帧后重建 Track 集合：命中更新、未命中高置信新建、旧 Track 累计 miss。
/// 返回本轮冷启动解码产生的上传候选（冒泡给监听线程投递）。
#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_tracks(
    detections: Vec<BarcodeDetection>,
    tracks: &mut Vec<Track>,
    next_track_id: &mut u64,
    decoder: &mut RoiDecoder,
    deduplicator: &mut TextDeduplicator,
    frame: &RgbFrame,
    follow_confidence: f32,
    new_confidence: f32,
    now: Instant,
) -> Vec<UploadCandidate> {
    let associated = associate_detections(detections, tracks, follow_confidence, new_confidence);
    let mut previous: HashMap<u64, Track> =
        tracks.drain(..).map(|track| (track.id, track)).collect();
    let mut rebuilt = Vec::with_capacity(associated.len() + previous.len());
    let mut candidates = Vec::new();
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
        if let Some(candidate) = track_decode(decoder, frame, &mut track, deduplicator, now) {
            candidates.push(candidate);
        }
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
    candidates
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
}
