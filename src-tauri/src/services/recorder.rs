//! 常驻编码线程：随摄像头会话启动待命。录制只是线程内开关 muxer，
//! worker 全程不参与开始/停止，因此初始化与收尾都不会阻塞采集造成丢帧。

use super::camera_session::SharedStatus;
use crate::data::camera_types::{CameraState, RecordingResult};
use crate::data::encoder::{EncoderConfig, FfmpegEncoder, VideoEncoder, warm_encoder_cache};
use crossbeam_channel::{Receiver, Sender, select};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

pub(super) const ENCODER_QUEUE_SIZE: usize = 8;

pub(super) type CommandResponse = Sender<Result<RecordingResult, String>>;

pub(super) struct EncoderFrame {
    pub data: Arc<[u8]>,
    pub captured_at: Instant,
}

/// 发往常驻编码线程的命令。
pub(super) enum EncoderCommand {
    Start {
        config: EncoderConfig,
        response: CommandResponse,
    },
    Stop {
        response: CommandResponse,
    },
}

/// worker 与常驻编码线程的共享状态：已编码帧数（供 HUD）与是否录制中。
#[derive(Default)]
pub(super) struct RecordingShared {
    pub encoded_frames: AtomicU64,
    pub recording: AtomicBool,
}

/// 编码线程内的活动录制。
struct ActiveEncoder {
    encoder: FfmpegEncoder,
    path: PathBuf,
    started_at: Instant,
    encoded_frames: u64,
    dropped_at_start: u64,
}

pub(super) fn run_resident_encoder(
    frame_rx: Receiver<EncoderFrame>,
    command_rx: Receiver<EncoderCommand>,
    shared: Arc<RecordingShared>,
    status: SharedStatus,
    dropped_frames: Arc<AtomicU64>,
) {
    warm_encoder_cache();
    let mut active: Option<ActiveEncoder> = None;
    loop {
        select! {
            recv(frame_rx) -> message => {
                let Ok(frame) = message else { break };
                let Some(recording) = active.as_mut() else { continue };
                match recording.encoder.write_rgb24(&frame.data, frame.captured_at) {
                    Ok(()) => {
                        recording.encoded_frames += 1;
                        shared
                            .encoded_frames
                            .store(recording.encoded_frames, Ordering::Relaxed);
                    }
                    Err(error) => {
                        // 写帧出错：尽力收尾保留已编码内容，状态置为错误。
                        shared.recording.store(false, Ordering::Relaxed);
                        let recording = active.take().expect("活动录制必须存在");
                        let _ = finish_active(
                            recording,
                            &status,
                            &dropped_frames,
                            Some(error.to_string()),
                        );
                    }
                }
            }
            recv(command_rx) -> message => {
                let Ok(command) = message else { break };
                match command {
                    EncoderCommand::Start { config, response } => {
                        if active.is_some() {
                            let _ = response.send(Err("已经在录制中".into()));
                            continue;
                        }
                        let path = config.output_dir.clone();
                        match FfmpegEncoder::new(config) {
                            Ok(encoder) => {
                                shared.encoded_frames.store(0, Ordering::Relaxed);
                                active = Some(ActiveEncoder {
                                    encoder,
                                    path: path.clone(),
                                    started_at: Instant::now(),
                                    encoded_frames: 0,
                                    dropped_at_start: dropped_frames.load(Ordering::Relaxed),
                                });
                                // 置标志后 worker 才开始送帧，此前的帧不属于本次录制。
                                shared.recording.store(true, Ordering::Relaxed);
                                if let Ok(mut current) = status.write() {
                                    current.state = CameraState::Recording;
                                    current.encoded_frames = 0;
                                    current.output_path = Some(path.clone());
                                    current.recording_started_at_ms = Some(now_millis().unwrap_or_default());
                                    current.last_error = None;
                                }
                                let _ = response.send(Ok(RecordingResult::started(path)));
                            }
                            Err(error) => {
                                let message = format!("启动 FFmpeg 失败：{error}");
                                if let Ok(mut current) = status.write() {
                                    current.set_error(message.clone());
                                }
                                let _ = response.send(Err(message));
                            }
                        }
                    }
                    EncoderCommand::Stop { response } => {
                        let Some(mut recording) = active.take() else {
                            let _ = response.send(Err("当前没有正在进行的录制".into()));
                            continue;
                        };
                        // 先清标志让 worker 停止送帧，再把已入队的帧写完收尾。
                        shared.recording.store(false, Ordering::Relaxed);
                        if let Ok(mut current) = status.write() {
                            current.state = CameraState::Stopping;
                        }
                        let mut drain_error = None;
                        while let Ok(frame) = frame_rx.try_recv() {
                            if drain_error.is_some() {
                                continue;
                            }
                            match recording.encoder.write_rgb24(&frame.data, frame.captured_at) {
                                Ok(()) => recording.encoded_frames += 1,
                                Err(error) => drain_error = Some(error.to_string()),
                            }
                        }
                        let _ = response.send(finish_active(
                            recording,
                            &status,
                            &dropped_frames,
                            drain_error,
                        ));
                    }
                }
            }
        }
    }
    // worker 或会话退出：尽力收尾未完成的录制。
    if let Some(recording) = active.take() {
        shared.recording.store(false, Ordering::Relaxed);
        let _ = finish_active(recording, &status, &dropped_frames, None);
    }
}

fn finish_active(
    recording: ActiveEncoder,
    status: &SharedStatus,
    dropped_frames: &AtomicU64,
    write_error: Option<String>,
) -> Result<RecordingResult, String> {
    let dropped = dropped_frames.load(Ordering::Relaxed);
    let segment_count = recording.encoder.segment_count() as u64;
    let finish_result = Box::new(recording.encoder)
        .finish()
        .map_err(|error| format!("完成 MP4 封装失败：{error}"));
    let outcome = match (write_error, finish_result) {
        (Some(error), _) => Err(error),
        (None, Err(error)) => Err(error),
        (None, Ok(())) => Ok(()),
    };
    let result = RecordingResult {
        path: recording.path,
        encoded_frames: recording.encoded_frames,
        dropped_frames: dropped.saturating_sub(recording.dropped_at_start),
        duration_ms: recording.started_at.elapsed().as_millis() as u64,
        segment_count,
    };
    if let Ok(mut current) = status.write() {
        current.encoded_frames = result.encoded_frames;
        current.dropped_frames = dropped;
        current.output_path = Some(result.path.clone());
        current.recording_started_at_ms = None;
        match &outcome {
            Ok(()) => {
                current.state = CameraState::Capturing;
                if !current.disconnected {
                    current.last_error = None;
                }
            }
            Err(error) => current.set_error(error.clone()),
        }
    }
    outcome.map(|()| result)
}

pub(super) fn recording_directory_name(channel_id: &str, timestamp_ms: u64) -> String {
    format!("recording-{channel_id}-{timestamp_ms}")
}

pub(super) fn now_millis() -> Result<u64, String> {
    let duration = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| format!("系统时间无效：{error}"))?;
    Ok(duration.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recording_name_contains_channel_and_timestamp() {
        assert_eq!(recording_directory_name("b", 1234), "recording-b-1234");
        assert_eq!(
            recording_directory_name("record-c", 1234),
            "recording-record-c-1234"
        );
    }
}
