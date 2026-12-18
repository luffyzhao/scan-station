//! 双路 MJPEG 预览流服务：本地 HTTP 服务器按 multipart/x-mixed-replace 推送 JPEG 帧。
//! A/B 各有独立帧槽和条件变量；图像不走 IPC/base64，缩放与 JPEG 编码都在
//! 每个客户端自己的推送线程里完成，无人连接时不编码。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread;
use std::time::Duration;

use ffmpeg_next::format::Pixel;
use ffmpeg_next::frame;
use ffmpeg_next::software::scaling::{
    context::Context as ScalingContext, flag::Flags as ScalingFlags,
};
use image::RgbImage;
use image::codecs::jpeg::JpegEncoder;

const BOUNDARY: &str = "frame";
const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const JPEG_QUALITY: u8 = 72;

struct RawFrame {
    rgb: Arc<[u8]>,
    width: u32,
    height: u32,
}

impl Clone for RawFrame {
    fn clone(&self) -> Self {
        Self {
            rgb: Arc::clone(&self.rgb),
            width: self.width,
            height: self.height,
        }
    }
}

#[derive(Default)]
struct Slot {
    seq: u64,
    frame: Option<RawFrame>,
    closed: bool,
}

#[derive(Default)]
struct ChannelShared {
    slot: Mutex<Slot>,
    changed: Condvar,
}

struct Shared {
    channels: RwLock<HashMap<String, Arc<ChannelShared>>>,
    port: u16,
    preview_width: u32,
}

impl Shared {
    fn channel(&self, channel_id: &str) -> Option<Arc<ChannelShared>> {
        self.channels.read().ok()?.get(channel_id).cloned()
    }
}

#[derive(Clone)]
pub struct PreviewHub {
    shared: Arc<Shared>,
}

impl PreviewHub {
    /// 绑定 127.0.0.1 随机端口并启动接受线程，应用生命周期内只调用一次。
    pub fn start(preview_width: u32) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("启动预览流服务失败：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("读取预览流服务端口失败：{error}"))?
            .port();
        let shared = Arc::new(Shared {
            channels: RwLock::new(HashMap::new()),
            port,
            preview_width,
        });

        let accept_shared = Arc::clone(&shared);
        thread::Builder::new()
            .name("mjpeg-accept".into())
            .spawn(move || {
                for stream in listener.incoming() {
                    match stream {
                        Ok(stream) => {
                            let client_shared = Arc::clone(&accept_shared);
                            if let Err(error) = thread::Builder::new()
                                .name("mjpeg-client".into())
                                .spawn(move || serve_client(stream, client_shared))
                            {
                                tracing::error!("启动预览流客户端线程失败：{error}");
                            }
                        }
                        Err(error) => tracing::error!("接受预览流连接失败：{error}"),
                    }
                }
            })
            .map_err(|error| format!("启动预览流接受线程失败：{error}"))?;

        Ok(Self { shared })
    }

    /// 注册稳定通道 ID。重复注册保留原帧槽，避免进行中的客户端断流。
    pub fn register_channel(&self, channel_id: &str) -> Result<(), String> {
        if channel_id.is_empty()
            || !channel_id
                .chars()
                .all(|ch| ch.is_ascii_lowercase() || ch.is_ascii_digit() || ch == '-')
        {
            return Err("通道 ID 只能包含小写字母、数字和连字符".into());
        }
        let mut channels = self
            .shared
            .channels
            .write()
            .map_err(|_| "预览通道锁已损坏".to_string())?;
        channels
            .entry(channel_id.to_string())
            .or_insert_with(|| Arc::new(ChannelShared::default()));
        Ok(())
    }

    /// 注销通道并唤醒现有客户端，让旧连接立即结束而不是继续等待新帧。
    pub fn unregister_channel(&self, channel_id: &str) {
        if let Some(shared) = self.shared.channel(channel_id)
            && let Ok(mut slot) = shared.slot.lock()
        {
            slot.closed = true;
            slot.frame = None;
            slot.seq = slot.seq.wrapping_add(1);
            shared.changed.notify_all();
        }
        if let Ok(mut channels) = self.shared.channels.write() {
            channels.remove(channel_id);
        }
    }

    pub fn url(&self, channel_id: &str) -> Result<String, String> {
        if self.shared.channel(channel_id).is_none() {
            return Err(format!("预览通道 {channel_id} 未注册"));
        }
        Ok(format!(
            "http://127.0.0.1:{}/preview/{channel_id}.mjpeg",
            self.shared.port
        ))
    }

    /// 关闭或重开时释放旧 RGB 帧，并唤醒等待中的客户端。
    pub fn clear_channel(&self, channel_id: &str) {
        let Some(shared) = self.shared.channel(channel_id) else {
            return;
        };
        if let Ok(mut slot) = shared.slot.lock() {
            slot.seq = slot.seq.wrapping_add(1);
            slot.frame = None;
            shared.changed.notify_all();
        }
    }

    /// 每通道只保留最新帧；一路发布不会唤醒或覆盖另一路客户端。
    pub fn publish(&self, channel_id: &str, rgb: Arc<[u8]>, width: u32, height: u32) {
        let Some(shared) = self.shared.channel(channel_id) else {
            tracing::error!("预览通道 {channel_id} 未注册，丢弃发布");
            return;
        };
        if let Ok(mut slot) = shared.slot.lock() {
            if slot.closed {
                return;
            }
            slot.seq += 1;
            slot.frame = Some(RawFrame { rgb, width, height });
            shared.changed.notify_all();
        }
    }
}

fn read_http_request(stream: &mut TcpStream) -> String {
    let mut request = [0u8; 1024];
    let mut used = 0;
    while used < request.len() {
        match stream.read(&mut request[used..]) {
            Ok(0) | Err(_) => break,
            Ok(read) => {
                used += read;
                if request[..used].contains(&b'\n') {
                    break;
                }
            }
        }
    }
    String::from_utf8_lossy(&request[..used]).into_owned()
}

fn serve_client(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let request = read_http_request(&mut stream);
    let _ = stream.set_read_timeout(None);
    let path = request
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .unwrap_or("")
        .split('?')
        .next()
        .unwrap_or("");
    let channel_id = path
        .strip_prefix("/preview/")
        .and_then(|value| value.strip_suffix(".mjpeg"))
        .filter(|value| !value.is_empty() && !value.contains('/'));
    let channel_shared = channel_id.and_then(|id| shared.channel(id));
    let Some(channel_shared) = channel_shared else {
        let body = "Not Found";
        let _ = stream.write_all(
            format!(
                "HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        );
        return;
    };

    let header = format!(
        "HTTP/1.1 200 OK\r\n\
         Content-Type: multipart/x-mixed-replace; boundary={BOUNDARY}\r\n\
         Cache-Control: no-cache, no-store\r\n\
         Connection: close\r\n\r\n"
    );
    if stream.write_all(header.as_bytes()).is_err() {
        return;
    }

    let mut last_seq = 0u64;
    let mut encoder = FrameEncoder::new(shared.preview_width);
    loop {
        let frame = {
            let Ok(mut slot) = channel_shared.slot.lock() else {
                return;
            };
            loop {
                if slot.closed {
                    return;
                }
                if slot.seq != last_seq
                    && let Some(frame) = slot.frame.clone()
                {
                    last_seq = slot.seq;
                    break frame;
                }
                let (guard, timeout) = match channel_shared
                    .changed
                    .wait_timeout(slot, CLIENT_IDLE_TIMEOUT)
                {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                slot = guard;
                if timeout.timed_out() {
                    return;
                }
            }
        };

        // 编码在持锁区之外进行，慢客户端不能阻塞采集 worker 发布新帧。
        let Some(jpeg) = encoder.encode(&frame) else {
            continue;
        };
        let part_header = format!(
            "--{BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n",
            jpeg.len()
        );
        if stream.write_all(part_header.as_bytes()).is_err()
            || stream.write_all(&jpeg).is_err()
            || stream.write_all(b"\r\n").is_err()
        {
            return;
        }
    }
}

struct FrameEncoder {
    preview_width: u32,
    scaler: Option<ScalingContext>,
    scaler_dims: (u32, u32, u32, u32),
}

impl FrameEncoder {
    fn new(preview_width: u32) -> Self {
        Self {
            preview_width,
            scaler: None,
            scaler_dims: (0, 0, 0, 0),
        }
    }

    fn encode(&mut self, frame: &RawFrame) -> Option<Vec<u8>> {
        let (target_width, target_height) =
            target_dims(frame.width, frame.height, self.preview_width);
        let pixels: &[u8] = &frame.rgb;
        let scaled;
        let (jpeg_width, jpeg_height, jpeg_pixels) =
            if (target_width, target_height) != (frame.width, frame.height) {
                match self.downscale(frame, target_width, target_height) {
                    Ok(image) => {
                        scaled = image;
                        (target_width, target_height, scaled.as_raw().as_slice())
                    }
                    Err(error) => {
                        tracing::error!("缩放预览帧失败：{error}");
                        return None;
                    }
                }
            } else {
                (frame.width, frame.height, pixels)
            };

        let mut jpeg = Vec::with_capacity(jpeg_width as usize * jpeg_height as usize / 2);
        let mut encoder = JpegEncoder::new_with_quality(&mut jpeg, JPEG_QUALITY);
        if let Err(error) = encoder.encode(
            jpeg_pixels,
            jpeg_width,
            jpeg_height,
            image::ExtendedColorType::Rgb8,
        ) {
            tracing::error!("编码预览帧失败：{error}");
            return None;
        }
        Some(jpeg)
    }

    fn downscale(
        &mut self,
        frame: &RawFrame,
        target_width: u32,
        target_height: u32,
    ) -> Result<RgbImage, ffmpeg_next::Error> {
        let dims = (frame.width, frame.height, target_width, target_height);
        if self.scaler_dims != dims {
            self.scaler = Some(ScalingContext::get(
                Pixel::RGB24,
                frame.width,
                frame.height,
                Pixel::RGB24,
                target_width,
                target_height,
                ScalingFlags::BILINEAR,
            )?);
            self.scaler_dims = dims;
        }
        let scaler = self.scaler.as_mut().expect("缩放上下文刚创建");

        let mut input = frame::Video::new(Pixel::RGB24, frame.width, frame.height);
        let row_len = frame.width as usize * 3;
        let input_stride = input.stride(0);
        copy_rows(
            &frame.rgb,
            row_len,
            input.data_mut(0),
            input_stride,
            row_len,
            frame.height as usize,
        );

        let mut output = frame::Video::new(Pixel::RGB24, target_width, target_height);
        scaler.run(&input, &mut output)?;

        let target_row_len = target_width as usize * 3;
        let mut scaled = vec![0; target_row_len * target_height as usize];
        copy_rows(
            output.data(0),
            output.stride(0),
            &mut scaled,
            target_row_len,
            target_row_len,
            target_height as usize,
        );
        Ok(RgbImage::from_raw(target_width, target_height, scaled)
            .expect("缩放后的 RGB 缓冲区大小必须匹配预览分辨率"))
    }
}

fn target_dims(width: u32, height: u32, preview_width: u32) -> (u32, u32) {
    if preview_width == 0 || width <= preview_width {
        return (width, height);
    }
    let scale = preview_width as f32 / width as f32;
    let target_width = ((width as f32 * scale).round() as u32).max(1);
    let target_height = ((height as f32 * scale).round() as u32).max(1);
    (target_width, target_height)
}

fn copy_rows(
    source: &[u8],
    source_stride: usize,
    dest: &mut [u8],
    dest_stride: usize,
    row_len: usize,
    rows: usize,
) {
    for y in 0..rows {
        dest[y * dest_stride..y * dest_stride + row_len]
            .copy_from_slice(&source[y * source_stride..y * source_stride + row_len]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    fn connect(hub: &PreviewHub, channel_id: &str) -> TcpStream {
        hub.register_channel(channel_id).unwrap();
        let url = hub.url(channel_id).unwrap();
        let addr = url
            .trim_start_matches("http://")
            .split('/')
            .next()
            .unwrap()
            .to_string();
        let path = url.split("://").nth(1).unwrap()[addr.len()..].to_string();
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(format!("GET {path} HTTP/1.1\r\n\r\n").as_bytes())
            .unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        client
    }

    fn solid_frame(value: u8) -> Arc<[u8]> {
        Arc::from(vec![value; 8 * 8 * 3].into_boxed_slice())
    }

    fn read_first_jpeg(client: &mut TcpStream) -> Vec<u8> {
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let n = client.read(&mut chunk).unwrap();
            assert!(n > 0, "预览连接在首帧前关闭");
            received.extend_from_slice(&chunk[..n]);
            if received.windows(2).any(|window| window == [0xFF, 0xD9]) {
                break;
            }
        }
        assert!(String::from_utf8_lossy(&received).contains("multipart/x-mixed-replace"));
        let start = received
            .windows(2)
            .position(|window| window == [0xFF, 0xD8])
            .unwrap();
        let end = received[start..]
            .windows(2)
            .position(|window| window == [0xFF, 0xD9])
            .unwrap()
            + start
            + 2;
        received[start..end].to_vec()
    }

    #[test]
    fn streams_published_frames_to_connected_client() {
        let hub = PreviewHub::start(0).unwrap();
        let mut client = connect(&hub, "a");
        hub.publish("a", solid_frame(127), 8, 8);
        let jpeg = read_first_jpeg(&mut client);
        assert!(jpeg.starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn channels_do_not_overwrite_each_others_frames() {
        let hub = PreviewHub::start(0).unwrap();
        let mut a = connect(&hub, "a");
        let mut b = connect(&hub, "b");
        hub.publish("a", solid_frame(10), 8, 8);
        hub.publish("b", solid_frame(240), 8, 8);

        for (client, dark) in [(&mut a, true), (&mut b, false)] {
            let jpeg = read_first_jpeg(client);
            let image = image::load_from_memory(&jpeg).unwrap().to_rgb8();
            let mean = image.pixels().map(|pixel| pixel[0] as u32).sum::<u32>() / 64;
            if dark {
                assert!(mean < 50, "A 收到了其他通道的帧，均值 {mean}");
            } else {
                assert!(mean > 200, "B 收到了其他通道的帧，均值 {mean}");
            }
        }
    }

    #[test]
    fn unknown_preview_path_returns_404() {
        let hub = PreviewHub::start(0).unwrap();
        hub.register_channel("a").unwrap();
        let addr = hub
            .url("a")
            .unwrap()
            .replace("http://", "")
            .split('/')
            .next()
            .unwrap()
            .to_string();
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(b"GET /preview.mjpeg HTTP/1.1\r\n\r\n")
            .unwrap();
        let mut response = String::new();
        client.read_to_string(&mut response).unwrap();
        assert!(response.starts_with("HTTP/1.1 404"));
    }

    #[test]
    fn accepts_request_line_split_across_tcp_reads() {
        let hub = PreviewHub::start(0).unwrap();
        hub.register_channel("a").unwrap();
        let addr = hub
            .url("a")
            .unwrap()
            .replace("http://", "")
            .split('/')
            .next()
            .unwrap()
            .to_string();
        let mut client = TcpStream::connect(addr).unwrap();
        client.write_all(b"GET /pre").unwrap();
        thread::sleep(Duration::from_millis(30));
        client.write_all(b"view/a.mjpeg HTTP/1.1\r\n\r\n").unwrap();
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        hub.publish("a", solid_frame(127), 8, 8);
        assert!(read_first_jpeg(&mut client).starts_with(&[0xFF, 0xD8]));
    }

    #[test]
    fn clear_channel_releases_the_last_rgb_frame() {
        let hub = PreviewHub::start(0).unwrap();
        hub.register_channel("a").unwrap();
        hub.publish("a", solid_frame(127), 8, 8);
        let shared = hub.shared.channel("a").unwrap();
        assert!(shared.slot.lock().unwrap().frame.is_some());

        hub.clear_channel("a");
        let slot = shared.slot.lock().unwrap();
        assert!(slot.frame.is_none());
        assert_eq!(slot.seq, 2);
    }

    #[test]
    fn unregister_closes_slot_and_rejects_new_connections() {
        let hub = PreviewHub::start(0).unwrap();
        let mut client = connect(&hub, "b");
        hub.publish("b", solid_frame(127), 8, 8);
        read_first_jpeg(&mut client);

        hub.unregister_channel("b");
        assert!(hub.url("b").is_err());
        let mut rest = Vec::new();
        client.read_to_end(&mut rest).unwrap();
    }

    #[test]
    fn target_dims_only_scales_down_and_preserves_zero_as_unscaled() {
        assert_eq!(target_dims(1920, 1080, 0), (1920, 1080));
        assert_eq!(target_dims(1920, 1080, 1280), (1280, 720));
        assert_eq!(target_dims(1280, 720, 1280), (1280, 720));
        assert_eq!(target_dims(640, 480, 1280), (640, 480));
    }

    #[test]
    fn bench_nv12_decode_and_preview_cost() {
        use nokhwa::Buffer;
        use nokhwa::pixel_format::RgbFormat;
        use nokhwa::utils::{FrameFormat, Resolution};

        let (width, height) = (1920u32, 1080u32);
        let mut nv12 = vec![0u8; (width * height * 3 / 2) as usize];
        for (index, byte) in nv12[..(width * height) as usize].iter_mut().enumerate() {
            *byte = (index % 251) as u8;
        }
        nv12[(width * height) as usize..].fill(128);

        let buffer = Buffer::new(Resolution::new(width, height), &nv12, FrameFormat::NV12);
        let mut rgb = vec![0u8; (width * height * 3) as usize];
        let rounds = 5u32;
        let mut decode_total = Duration::ZERO;
        for _ in 0..rounds {
            let started = Instant::now();
            buffer
                .decode_image_to_buffer::<RgbFormat>(&mut rgb)
                .unwrap();
            decode_total += started.elapsed();
        }
        tracing::debug!("nv12->rgb 1080p 平均: {:?}", decode_total / rounds);

        let frame = RawFrame {
            rgb: Arc::from(rgb.into_boxed_slice()),
            width,
            height,
        };
        let mut encoder = FrameEncoder::new(1280);
        let started = Instant::now();
        let jpeg = encoder.encode(&frame).unwrap();
        tracing::debug!(
            "缩放+JPEG 1080p->1280x720: {:?}（{} KB）",
            started.elapsed(),
            jpeg.len() / 1024
        );
    }
}
