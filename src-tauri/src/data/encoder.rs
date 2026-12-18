use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use ffmpeg::software::scaling::{context::Context as ScalingContext, flag::Flags as ScalingFlags};
use ffmpeg::{Dictionary, Packet, Rational, codec, format, frame};
use ffmpeg_next as ffmpeg;
use thiserror::Error;

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();
// nvenc/qsv 的 open 探测在无对应 GPU 时可耗时数百毫秒到秒级，每进程只探测一次。
static PROBED_CANDIDATE: OnceLock<&'static EncoderCandidate> = OnceLock::new();

pub const DEFAULT_SEGMENT_DURATION: Duration = Duration::from_secs(30 * 60);
const TIMESTAMP_TIME_BASE: Rational = Rational(1, 1_000);

/// H.264 编码候选：参数差异（像素格式、质量旋钮）随编码器而定。
struct EncoderCandidate {
    name: &'static str,
    pixel_format: format::Pixel,
    options: &'static [(&'static str, &'static str)],
}

// 优先尝试硬件编码器（NVIDIA nvenc / Intel qsv），open 失败（无对应 GPU/驱动）时逐级回退。
const ENCODER_CANDIDATES: &[EncoderCandidate] = &[
    EncoderCandidate {
        name: "h264_nvenc",
        pixel_format: format::Pixel::YUV420P,
        options: &[
            ("preset", "p4"),
            ("tune", "ll"),
            ("rc", "constqp"),
            ("qp", "23"),
        ],
    },
    EncoderCandidate {
        name: "h264_qsv",
        // qsv 的系统内存输入路径只接受 NV12。
        pixel_format: format::Pixel::NV12,
        options: &[
            ("preset", "veryfast"),
            ("look_ahead", "0"),
            ("global_quality", "23"),
        ],
    },
    EncoderCandidate {
        name: "libx264",
        pixel_format: format::Pixel::YUV420P,
        options: &[
            ("preset", "veryfast"),
            ("tune", "zerolatency"),
            ("crf", "23"),
        ],
    },
];

#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub output_dir: PathBuf,
    pub segment_duration: Duration,
}

#[derive(Debug, Error)]
pub enum EncoderError {
    #[error("invalid encoder configuration: {0}")]
    InvalidConfig(String),
    #[error("failed to initialize FFmpeg: {0}")]
    Initialization(String),
    #[error("failed to create output directory {path:?}: {source}")]
    CreateOutputDir {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("no usable H.264 encoder (h264_nvenc / h264_qsv / libx264 all unavailable)")]
    EncoderUnavailable,
    #[error("invalid RGB24 frame length: expected {expected} bytes, got {actual}")]
    InvalidFrameLength { expected: usize, actual: usize },
    #[error("FFmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
}

pub trait VideoEncoder {
    fn write_rgb24(&mut self, frame: &[u8], captured_at: Instant) -> Result<(), EncoderError>;
    fn finish(self: Box<Self>) -> Result<(), EncoderError>;
}

fn ensure_ffmpeg_init() -> Result<(), String> {
    FFMPEG_INIT
        .get_or_init(|| {
            ffmpeg::init().map_err(|error| error.to_string())?;
            ffmpeg::log::set_level(ffmpeg::log::Level::Error);
            Ok(())
        })
        .clone()
}

/// 一个独立可播放的 fMP4 分段。输入 PTS 使用整次录制的毫秒时间线，
/// 写入每个文件前减去本段首帧 PTS，保证每段都从零开始。
struct SegmentOutput {
    context: format::context::Output,
    stream_index: usize,
    time_base: Rational,
    first_pts: Option<i64>,
}

impl SegmentOutput {
    fn open(
        path: &Path,
        codec: ffmpeg::Codec,
        encoder: &codec::encoder::Video,
        input_time_base: Rational,
    ) -> Result<Self, EncoderError> {
        let mut context = format::output(path)?;
        let mut stream = context.add_stream(codec)?;
        let stream_index = stream.index();
        stream.set_time_base(input_time_base);
        stream.set_parameters(encoder);
        drop(stream);

        let mut options = Dictionary::new();
        // 初始 moov 在打开文件时写入，每个编码包都完成一个独立 fragment。
        // 不依赖编码器的 GOP 行为，异常退出时已完成 fragment 无需最终 trailer 即可读取。
        options.set("movflags", "+frag_every_frame+empty_moov+default_base_moof");
        context.write_header_with(options)?;
        let time_base = context
            .stream(stream_index)
            .ok_or(ffmpeg::Error::StreamNotFound)?
            .time_base();

        Ok(Self {
            context,
            stream_index,
            time_base,
            first_pts: None,
        })
    }

    fn write_packet(
        &mut self,
        mut packet: Packet,
        input_time_base: Rational,
    ) -> Result<(), EncoderError> {
        let first_pts = *self
            .first_pts
            .get_or_insert_with(|| packet.pts().or(packet.dts()).unwrap_or(0));
        packet.set_pts(packet.pts().map(|pts| pts - first_pts));
        packet.set_dts(packet.dts().map(|dts| dts - first_pts));
        packet.set_stream(self.stream_index);
        packet.rescale_ts(input_time_base, self.time_base);
        packet.write_interleaved(&mut self.context)?;
        Ok(())
    }

    fn finish(&mut self) -> Result<(), EncoderError> {
        self.context.write_trailer()?;
        Ok(())
    }
}

pub struct FfmpegEncoder {
    encoder: codec::encoder::Video,
    codec: ffmpeg::Codec,
    candidate: &'static EncoderCandidate,
    encoder_config: EncoderConfig,
    global_header: bool,
    output: SegmentOutput,
    scaler: ScalingContext,
    width: u32,
    height: u32,
    frame_len: usize,
    input_time_base: Rational,
    started_at: Instant,
    next_pts: i64,
    output_dir: PathBuf,
    segment_duration_ms: i64,
    next_segment_at: i64,
    segment_paths: Vec<PathBuf>,
}

impl FfmpegEncoder {
    pub fn new(config: EncoderConfig) -> Result<Self, EncoderError> {
        let frame_len = validate_config(&config)?;
        ensure_ffmpeg_init().map_err(EncoderError::Initialization)?;
        fs::create_dir_all(&config.output_dir).map_err(|source| EncoderError::CreateOutputDir {
            path: config.output_dir.clone(),
            source,
        })?;

        let first_path = segment_path(&config.output_dir, 1);
        // 在打开编码器前确定 MP4 是否要求 extradata 放在全局头部。
        let probe_output = format::output(&first_path)?;
        let global_header = probe_output
            .format()
            .flags()
            .contains(format::Flags::GLOBAL_HEADER);
        drop(probe_output);

        let probed = detect_candidate();
        let mut opened = None;
        for candidate in std::iter::once(probed).chain(
            ENCODER_CANDIDATES
                .iter()
                .filter(|candidate| !std::ptr::eq(*candidate, probed)),
        ) {
            match open_candidate(candidate, &config, TIMESTAMP_TIME_BASE, global_header) {
                Ok((codec, encoder)) => {
                    tracing::info!("录制编码器：{}", candidate.name);
                    opened = Some((candidate, codec, encoder));
                    break;
                }
                Err(error) => {
                    tracing::warn!("H.264 编码器 {} 不可用：{error}", candidate.name);
                }
            }
        }
        let Some((candidate, codec, encoder)) = opened else {
            return Err(EncoderError::EncoderUnavailable);
        };

        let output = SegmentOutput::open(&first_path, codec, &encoder, TIMESTAMP_TIME_BASE)?;
        let scaler = ScalingContext::get(
            format::Pixel::RGB24,
            config.width,
            config.height,
            encoder.format(),
            config.width,
            config.height,
            ScalingFlags::BILINEAR,
        )?;
        let segment_duration_ms =
            i64::try_from(config.segment_duration.as_millis()).unwrap_or(i64::MAX);

        Ok(Self {
            encoder,
            codec,
            candidate,
            encoder_config: config.clone(),
            global_header,
            output,
            scaler,
            width: config.width,
            height: config.height,
            frame_len,
            input_time_base: TIMESTAMP_TIME_BASE,
            started_at: Instant::now(),
            next_pts: 0,
            output_dir: config.output_dir,
            segment_duration_ms,
            next_segment_at: segment_duration_ms,
            segment_paths: vec![first_path],
        })
    }

    pub fn segment_count(&self) -> usize {
        self.segment_paths.len()
    }

    fn rotate_encoder(&mut self) -> Result<(), EncoderError> {
        self.encoder.send_eof()?;
        self.drain_packets()?;
        self.output.finish()?;

        // 部分硬编会忽略 GOP/输入帧关键帧标记。重建编码上下文可确保新段首包是关键帧；
        // 采集与编码线程都保持运行，只有封装和编码上下文在分段边界重建。
        let (_, next_encoder) = open_candidate(
            self.candidate,
            &self.encoder_config,
            self.input_time_base,
            self.global_header,
        )?;
        let next_path = segment_path(&self.output_dir, self.segment_paths.len() + 1);
        let next_output =
            SegmentOutput::open(&next_path, self.codec, &next_encoder, self.input_time_base)?;
        self.encoder = next_encoder;
        self.output = next_output;
        self.segment_paths.push(next_path);
        Ok(())
    }

    fn drain_packets(&mut self) -> Result<(), EncoderError> {
        loop {
            let mut packet = Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => self.output.write_packet(packet, self.input_time_base)?,
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

impl VideoEncoder for FfmpegEncoder {
    fn write_rgb24(&mut self, rgb: &[u8], captured_at: Instant) -> Result<(), EncoderError> {
        validate_frame_length(rgb.len(), self.frame_len)?;

        let mut input = frame::Video::new(format::Pixel::RGB24, self.width, self.height);
        let row_len = self.width as usize * 3;
        let stride = input.stride(0);
        let data = input.data_mut(0);
        for y in 0..self.height as usize {
            let source_start = y * row_len;
            let destination_start = y * stride;
            data[destination_start..destination_start + row_len]
                .copy_from_slice(&rgb[source_start..source_start + row_len]);
        }

        let mut converted = frame::Video::empty();
        self.scaler.run(&input, &mut converted)?;
        // 按采集时刻而不是成功编码的帧数计时：丢帧只造成画面停顿，不压缩录像时长。
        let elapsed_ms = captured_at
            .saturating_duration_since(self.started_at)
            .as_millis() as i64;
        let pts = elapsed_ms.max(self.next_pts);
        if self.next_pts > 0 && pts >= self.next_segment_at {
            self.rotate_encoder()?;
            self.next_segment_at = pts.saturating_add(self.segment_duration_ms);
        }
        converted.set_pts(Some(pts));
        self.next_pts = pts.saturating_add(1);
        self.encoder.send_frame(&converted)?;
        self.drain_packets()
    }

    fn finish(mut self: Box<Self>) -> Result<(), EncoderError> {
        self.encoder.send_eof()?;
        self.drain_packets()?;
        self.output.finish()?;
        Ok(())
    }
}

/// 提前探测可用的 H.264 编码器（在打开摄像头时后台调用），
/// 避免点击"开始录制"时才探测，阻塞 worker 造成一批丢帧。
pub fn warm_encoder_cache() {
    detect_candidate();
}

/// 找到 FFmpeg 构建里存在 ≠ 硬件可用，必须真正 open 一次来探测。
/// 用小分辨率（128x128）只验证编码器上下文能否打开，不创建输出文件。
fn detect_candidate() -> &'static EncoderCandidate {
    PROBED_CANDIDATE.get_or_init(|| {
        if ensure_ffmpeg_init().is_err() {
            return &ENCODER_CANDIDATES[ENCODER_CANDIDATES.len() - 1];
        }
        let config = EncoderConfig {
            width: 128,
            height: 128,
            fps: 30,
            output_dir: PathBuf::new(),
            segment_duration: DEFAULT_SEGMENT_DURATION,
        };
        for candidate in ENCODER_CANDIDATES {
            if open_candidate(candidate, &config, TIMESTAMP_TIME_BASE, false).is_ok() {
                tracing::info!("H.264 编码器探测结果：{}", candidate.name);
                return candidate;
            }
        }
        // 全失败时退回 libx264，让真正的初始化走完整探测链并报出准确错误。
        &ENCODER_CANDIDATES[ENCODER_CANDIDATES.len() - 1]
    })
}

fn open_candidate(
    candidate: &EncoderCandidate,
    config: &EncoderConfig,
    input_time_base: Rational,
    global_header: bool,
) -> Result<(ffmpeg::Codec, codec::encoder::Video), EncoderError> {
    let codec =
        ffmpeg::encoder::find_by_name(candidate.name).ok_or(ffmpeg::Error::EncoderNotFound)?;
    let mut encoder = codec::context::Context::new_with_codec(codec)
        .encoder()
        .video()?;
    encoder.set_width(config.width);
    encoder.set_height(config.height);
    encoder.set_format(candidate.pixel_format);
    encoder.set_time_base(input_time_base);
    encoder.set_frame_rate(Some(Rational(config.fps as i32, 1)));
    encoder.set_max_b_frames(0);
    encoder.set_gop(config.fps.saturating_mul(2));
    if global_header {
        encoder.set_flags(codec::Flags::GLOBAL_HEADER);
    }

    let mut options = Dictionary::new();
    for (key, value) in candidate.options {
        options.set(key, value);
    }
    let encoder = encoder.open_with(options)?;
    Ok((codec, encoder))
}

fn segment_path(output_dir: &Path, index: usize) -> PathBuf {
    output_dir.join(format!("segment-{index:04}.mp4"))
}

fn validate_config(config: &EncoderConfig) -> Result<usize, EncoderError> {
    if config.width == 0 || config.height == 0 {
        return Err(EncoderError::InvalidConfig(
            "width and height must be greater than zero".to_owned(),
        ));
    }
    if config.width % 2 != 0 || config.height % 2 != 0 {
        return Err(EncoderError::InvalidConfig(
            "width and height must be even for yuv420p".to_owned(),
        ));
    }
    if config.fps == 0 || config.fps > i32::MAX as u32 {
        return Err(EncoderError::InvalidConfig(
            "fps must be between 1 and i32::MAX".to_owned(),
        ));
    }
    if config.segment_duration.is_zero() {
        return Err(EncoderError::InvalidConfig(
            "segment duration must be greater than zero".to_owned(),
        ));
    }

    expected_frame_len(config)
        .ok_or_else(|| EncoderError::InvalidConfig("RGB24 frame length overflows usize".to_owned()))
}

fn expected_frame_len(config: &EncoderConfig) -> Option<usize> {
    (config.width as usize)
        .checked_mul(config.height as usize)
        .and_then(|pixels| pixels.checked_mul(3))
}

fn validate_frame_length(actual: usize, expected: usize) -> Result<(), EncoderError> {
    if actual != expected {
        return Err(EncoderError::InvalidFrameLength { expected, actual });
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ffmpeg::media;

    fn config() -> EncoderConfig {
        EncoderConfig {
            // 128x128：探测缓存可能选中硬编，部分硬编不接受 64x64 这样的小分辨率。
            width: 128,
            height: 128,
            fps: 30,
            output_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/test-output/synthetic-fmp4"),
            segment_duration: DEFAULT_SEGMENT_DURATION,
        }
    }

    fn synthetic_frame(frame_len: usize, frame_index: u8) -> Vec<u8> {
        (0..frame_len)
            .map(|index| {
                let channel = (index % 3) as u8;
                frame_index.wrapping_mul(13).wrapping_add(channel * 47)
            })
            .collect()
    }

    fn assert_readable_h264(path: &Path) {
        let input = format::input(path).unwrap();
        let stream = input
            .streams()
            .best(media::Type::Video)
            .expect("MP4 must contain a video stream");
        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        assert_eq!(decoder.id(), codec::Id::H264);
        assert_eq!(decoder.width(), 128);
        assert_eq!(decoder.height(), 128);
        assert!(fs::metadata(path).unwrap().len() > 0);
    }

    #[test]
    fn computes_rgb24_frame_length() {
        assert_eq!(expected_frame_len(&config()), Some(128 * 128 * 3));
    }

    #[test]
    fn validates_frame_length() {
        assert!(validate_frame_length(12, 12).is_ok());
        for actual in [11, 13] {
            assert!(matches!(
                validate_frame_length(actual, 12),
                Err(EncoderError::InvalidFrameLength {
                    expected: 12,
                    actual: found
                }) if found == actual
            ));
        }
    }

    #[test]
    fn rejects_invalid_dimensions_frame_rate_and_segment_duration() {
        for invalid in [
            EncoderConfig {
                width: 0,
                ..config()
            },
            EncoderConfig {
                width: 65,
                ..config()
            },
            EncoderConfig { fps: 0, ..config() },
            EncoderConfig {
                segment_duration: Duration::ZERO,
                ..config()
            },
        ] {
            assert!(matches!(
                validate_config(&invalid),
                Err(EncoderError::InvalidConfig(_))
            ));
        }
    }

    #[test]
    fn writes_readable_fragmented_h264_mp4() {
        let config = config();
        let _ = fs::remove_dir_all(&config.output_dir);
        let frame_len = expected_frame_len(&config).unwrap();
        let mut encoder = FfmpegEncoder::new(config.clone()).unwrap();
        let started_at = encoder.started_at;
        for frame_index in 0..12u8 {
            let rgb = synthetic_frame(frame_len, frame_index);
            let captured_at = started_at + Duration::from_millis(frame_index as u64 * 1000 / 30);
            encoder.write_rgb24(&rgb, captured_at).unwrap();
        }
        assert_eq!(encoder.segment_count(), 1);
        let path = encoder.segment_paths[0].clone();
        Box::new(encoder).finish().unwrap();
        assert_readable_h264(&path);
    }

    #[test]
    fn fragmented_file_is_readable_without_final_trailer() {
        let config = EncoderConfig {
            output_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/test-output/unfinished-fmp4"),
            ..config()
        };
        let _ = fs::remove_dir_all(&config.output_dir);
        let frame_len = expected_frame_len(&config).unwrap();
        let mut encoder = FfmpegEncoder::new(config).unwrap();
        let started_at = encoder.started_at;
        for frame_index in 0..12u8 {
            let rgb = synthetic_frame(frame_len, frame_index);
            let captured_at = started_at + Duration::from_millis(frame_index as u64 * 1000 / 30);
            encoder.write_rgb24(&rgb, captured_at).unwrap();
        }
        let path = encoder.segment_paths[0].clone();
        // 不调用 finish/write_trailer，模拟进程在录制中途退出后的文件状态。
        drop(encoder);

        assert_readable_h264(&path);
        let mut input = format::input(&path).unwrap();
        let video_index = input.streams().best(media::Type::Video).unwrap().index();
        let packet_count = input
            .packets()
            .filter(|(stream, _)| stream.index() == video_index)
            .count();
        assert!(packet_count > 0, "completed fragments must remain readable");
    }

    #[test]
    fn rotates_at_keyframes_and_rebases_each_segment() {
        let config = EncoderConfig {
            output_dir: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/test-output/rotating-fmp4"),
            segment_duration: Duration::from_secs(1),
            ..config()
        };
        let _ = fs::remove_dir_all(&config.output_dir);
        let frame_len = expected_frame_len(&config).unwrap();
        let mut encoder = FfmpegEncoder::new(config).unwrap();
        let started_at = encoder.started_at;
        // 第 31 帧达到分段时长，旧段收尾后由新编码上下文写入新段。
        for frame_index in 0..60u8 {
            let rgb = synthetic_frame(frame_len, frame_index);
            encoder
                .write_rgb24(
                    &rgb,
                    started_at + Duration::from_millis(frame_index as u64 * 1000 / 30),
                )
                .unwrap();
        }
        assert_eq!(encoder.segment_count(), 2);
        let paths = encoder.segment_paths.clone();
        Box::new(encoder).finish().unwrap();

        for path in paths {
            assert_readable_h264(&path);
            let mut input = format::input(&path).unwrap();
            let video_index = input.streams().best(media::Type::Video).unwrap().index();
            let first_packet = input
                .packets()
                .find_map(|(stream, packet)| (stream.index() == video_index).then_some(packet))
                .expect("segment must contain a video packet");
            assert!(
                first_packet.is_key(),
                "each segment must start with a keyframe"
            );
            assert_eq!(first_packet.pts(), Some(0));
        }
    }
}
