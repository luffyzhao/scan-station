use std::fs;
use std::io;
use std::path::PathBuf;
use std::sync::OnceLock;

use ffmpeg::software::scaling::{context::Context as ScalingContext, flag::Flags as ScalingFlags};
use ffmpeg::{Dictionary, Packet, Rational, codec, format, frame};
use ffmpeg_next as ffmpeg;
use thiserror::Error;

static FFMPEG_INIT: OnceLock<Result<(), String>> = OnceLock::new();

#[derive(Debug, Clone)]
pub struct EncoderConfig {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub output: PathBuf,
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
    #[error("libx264 encoder is unavailable in the linked FFmpeg build")]
    EncoderUnavailable,
    #[error("invalid RGB24 frame length: expected {expected} bytes, got {actual}")]
    InvalidFrameLength { expected: usize, actual: usize },
    #[error("FFmpeg error: {0}")]
    Ffmpeg(#[from] ffmpeg::Error),
}

pub trait VideoEncoder {
    fn write_rgb24(&mut self, frame: &[u8]) -> Result<(), EncoderError>;
    fn finish(self: Box<Self>) -> Result<(), EncoderError>;
}

pub struct FfmpegEncoder {
    encoder: codec::encoder::Video,
    output: format::context::Output,
    scaler: ScalingContext,
    width: u32,
    height: u32,
    frame_len: usize,
    stream_index: usize,
    input_time_base: Rational,
    output_time_base: Rational,
    next_pts: i64,
}

impl FfmpegEncoder {
    pub fn new(config: EncoderConfig) -> Result<Self, EncoderError> {
        let frame_len = validate_config(&config)?;
        FFMPEG_INIT
            .get_or_init(|| {
                ffmpeg::init().map_err(|error| error.to_string())?;
                ffmpeg::log::set_level(ffmpeg::log::Level::Error);
                Ok(())
            })
            .clone()
            .map_err(EncoderError::Initialization)?;

        if let Some(parent) = config
            .output
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
        {
            fs::create_dir_all(parent).map_err(|source| EncoderError::CreateOutputDir {
                path: parent.to_path_buf(),
                source,
            })?;
        }

        let mut output = format::output(&config.output)?;
        let codec =
            ffmpeg::encoder::find_by_name("libx264").ok_or(EncoderError::EncoderUnavailable)?;
        let global_header = output
            .format()
            .flags()
            .contains(format::Flags::GLOBAL_HEADER);
        let input_time_base = Rational(1, config.fps as i32);
        let mut stream = output.add_stream(codec)?;
        let stream_index = stream.index();
        stream.set_time_base(input_time_base);

        let mut encoder = codec::context::Context::new_with_codec(codec)
            .encoder()
            .video()?;
        encoder.set_width(config.width);
        encoder.set_height(config.height);
        encoder.set_format(format::Pixel::YUV420P);
        encoder.set_time_base(input_time_base);
        encoder.set_frame_rate(Some(Rational(config.fps as i32, 1)));
        encoder.set_max_b_frames(0);
        encoder.set_gop(config.fps.saturating_mul(2));
        if global_header {
            encoder.set_flags(codec::Flags::GLOBAL_HEADER);
        }

        let mut options = Dictionary::new();
        options.set("preset", "veryfast");
        options.set("tune", "zerolatency");
        options.set("crf", "23");
        let encoder = encoder.open_with(options)?;
        stream.set_parameters(&encoder);
        drop(stream);

        let mut mux_options = Dictionary::new();
        mux_options.set("movflags", "+faststart");
        output.write_header_with(mux_options)?;
        let output_time_base = output
            .stream(stream_index)
            .ok_or(ffmpeg::Error::StreamNotFound)?
            .time_base();
        let scaler = ScalingContext::get(
            format::Pixel::RGB24,
            config.width,
            config.height,
            format::Pixel::YUV420P,
            config.width,
            config.height,
            ScalingFlags::BILINEAR,
        )?;

        Ok(Self {
            encoder,
            output,
            scaler,
            width: config.width,
            height: config.height,
            frame_len,
            stream_index,
            input_time_base,
            output_time_base,
            next_pts: 0,
        })
    }

    fn drain_packets(&mut self) -> Result<(), EncoderError> {
        loop {
            let mut packet = Packet::empty();
            match self.encoder.receive_packet(&mut packet) {
                Ok(()) => {
                    packet.set_stream(self.stream_index);
                    packet.rescale_ts(self.input_time_base, self.output_time_base);
                    packet.write_interleaved(&mut self.output)?;
                }
                Err(ffmpeg::Error::Other { errno }) if errno == ffmpeg::ffi::EAGAIN => break,
                Err(ffmpeg::Error::Eof) => break,
                Err(error) => return Err(error.into()),
            }
        }
        Ok(())
    }
}

impl VideoEncoder for FfmpegEncoder {
    fn write_rgb24(&mut self, rgb: &[u8]) -> Result<(), EncoderError> {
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
        converted.set_pts(Some(self.next_pts));
        self.next_pts += 1;
        self.encoder.send_frame(&converted)?;
        self.drain_packets()
    }

    fn finish(mut self: Box<Self>) -> Result<(), EncoderError> {
        self.encoder.send_eof()?;
        self.drain_packets()?;
        self.output.write_trailer()?;
        Ok(())
    }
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

    fn config() -> EncoderConfig {
        EncoderConfig {
            width: 64,
            height: 64,
            fps: 30,
            output: PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("target/test-output/synthetic.mp4"),
        }
    }

    #[test]
    fn computes_rgb24_frame_length() {
        assert_eq!(expected_frame_len(&config()), Some(64 * 64 * 3));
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
    fn rejects_invalid_dimensions_and_frame_rate() {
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
        ] {
            assert!(matches!(
                validate_config(&invalid),
                Err(EncoderError::InvalidConfig(_))
            ));
        }
    }

    #[test]
    fn writes_readable_h264_mp4() {
        let config = config();
        if let Some(parent) = config.output.parent() {
            fs::create_dir_all(parent).unwrap();
        }
        let mut encoder = FfmpegEncoder::new(config.clone()).unwrap();
        let frame_len = expected_frame_len(&config).unwrap();
        for frame_index in 0..12u8 {
            let rgb = (0..frame_len)
                .map(|index| {
                    let channel = (index % 3) as u8;
                    frame_index.wrapping_mul(13).wrapping_add(channel * 47)
                })
                .collect::<Vec<_>>();
            encoder.write_rgb24(&rgb).unwrap();
        }
        Box::new(encoder).finish().unwrap();

        let input = format::input(&config.output).unwrap();
        let stream = input
            .streams()
            .best(ffmpeg::media::Type::Video)
            .expect("MP4 must contain a video stream");
        let decoder = codec::context::Context::from_parameters(stream.parameters())
            .unwrap()
            .decoder()
            .video()
            .unwrap();
        assert_eq!(decoder.id(), codec::Id::H264);
        assert_eq!(decoder.width(), config.width);
        assert_eq!(decoder.height(), config.height);
        assert!(fs::metadata(&config.output).unwrap().len() > 0);
    }
}
