//! MJPEG 预览流服务：本地 HTTP 服务器按 multipart/x-mixed-replace 推送 JPEG 帧。
//! 图像数据不再走 IPC/base64：前端 `<img>` 直连本服务，IPC 事件只带元数据。
//! 帧槽存原始 RGB（与录制路径共享 `Arc<[u8]>`），缩放与 JPEG 编码都在
//! 每个客户端各自的推送线程里完成——采集线程零编码开销，无人连接时不编码。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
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
/// 客户端闲置断开阈值：预览正常时 200ms 一帧，30 秒无新帧说明采集已停止。
const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);
const JPEG_QUALITY: u8 = 72;

/// 帧槽里的一帧原始 RGB：采集线程只放 `Arc`，编码延迟到消费侧。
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
}

struct Shared {
    slot: Mutex<Slot>,
    changed: Condvar,
    port: u16,
    /// 目标预览宽度：0 表示不缩放（原图直出）。
    preview_width: u32,
}

/// 预览帧分发中心：worker 线程 publish 原始帧，每个 HTTP 连接一个推送线程。
#[derive(Clone)]
pub struct PreviewHub {
    shared: Arc<Shared>,
}

impl PreviewHub {
    /// 绑定 127.0.0.1 随机端口并启动接受线程，应用生命周期内只调用一次。
    /// `preview_width` 为 0 时不缩放，直接按采集分辨率编码。
    pub fn start(preview_width: u32) -> Result<Self, String> {
        let listener = TcpListener::bind("127.0.0.1:0")
            .map_err(|error| format!("启动预览流服务失败：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("读取预览流服务端口失败：{error}"))?
            .port();
        let shared = Arc::new(Shared {
            slot: Mutex::new(Slot::default()),
            changed: Condvar::new(),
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
                                eprintln!("启动预览流客户端线程失败：{error}");
                            }
                        }
                        Err(error) => eprintln!("接受预览流连接失败：{error}"),
                    }
                }
            })
            .map_err(|error| format!("启动预览流接受线程失败：{error}"))?;

        Ok(Self { shared })
    }

    /// 前端 `<img>` 直连的流地址。
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/preview.mjpeg", self.shared.port)
    }

    /// 发布一帧原始 RGB：只保留最新帧，慢客户端自动跟帧而不是排队积压。
    pub fn publish(&self, rgb: Arc<[u8]>, width: u32, height: u32) {
        if let Ok(mut slot) = self.shared.slot.lock() {
            slot.seq += 1;
            slot.frame = Some(RawFrame { rgb, width, height });
            self.shared.changed.notify_all();
        }
    }
}

fn serve_client(mut stream: TcpStream, shared: Arc<Shared>) {
    let _ = stream.set_nodelay(true);
    // 消费请求头（img 标签的请求无需解析）；读不到也照常按流响应。
    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
    let mut request = [0u8; 1024];
    let _ = stream.read(&mut request);
    let _ = stream.set_read_timeout(None);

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
            let Ok(mut slot) = shared.slot.lock() else {
                return;
            };
            loop {
                if slot.seq != last_seq
                    && let Some(frame) = slot.frame.clone()
                {
                    last_seq = slot.seq;
                    break frame;
                }
                let (guard, timeout) = match shared.changed.wait_timeout(slot, CLIENT_IDLE_TIMEOUT)
                {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                slot = guard;
                // 长时间无新帧（摄像头已关）主动断开，前端 <img> 结束加载。
                if timeout.timed_out() {
                    return;
                }
            }
        };

        // 编码在持锁区之外进行：1080p 编码 20-70ms，不能阻塞 worker 发布新帧。
        let Some(jpeg) = encoder.encode(&frame) else {
            // 编码失败跳过这一帧，等下一帧再试，不断开连接。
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
            // 客户端断开（前端清空 src 或窗口关闭）。
            return;
        }
    }
}

/// 每个客户端线程独占的缩放 + JPEG 编码器：swscale 上下文按输入/输出尺寸缓存复用。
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

    /// 编码一帧；失败时打日志并返回 None，由调用方跳过该帧。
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
                        eprintln!("缩放预览帧失败：{error}");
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
            eprintln!("编码预览帧失败：{error}");
            return None;
        }
        Some(jpeg)
    }

    /// swscale 的 SIMD 缩放：1080p→1280x720 约 2-4ms，远快于 image::imageops::resize。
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

/// 目标预览尺寸：preview_width 为 0 或不小于原图时保持原尺寸，否则等比缩放。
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
    use std::time::{Duration, Instant};

    #[test]
    fn streams_published_frames_to_connected_client() {
        let hub = PreviewHub::start(0).unwrap();
        let addr = hub.url().replace("http://", "");
        let addr = addr.split('/').next().unwrap().to_string();
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(b"GET /preview.mjpeg HTTP/1.1\r\n\r\n")
            .unwrap();

        let rgb: Vec<u8> = (0..8 * 8 * 3).map(|index| (index % 251) as u8).collect();
        hub.publish(Arc::from(rgb.into_boxed_slice()), 8, 8);

        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut received = Vec::new();
        let mut chunk = [0u8; 4096];
        // JPEG 以 FF D8 开头、FF D9 结尾，收到完整一帧即停止读取。
        loop {
            let n = client.read(&mut chunk).unwrap();
            received.extend_from_slice(&chunk[..n]);
            if received.windows(2).any(|w| w == [0xFF, 0xD9]) {
                break;
            }
        }
        let text = String::from_utf8_lossy(&received);
        assert!(text.contains("multipart/x-mixed-replace"));
        assert!(received.windows(2).any(|w| w == [0xFF, 0xD8]));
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
        eprintln!("nv12->rgb 1080p 平均: {:?}", decode_total / rounds);

        let frame = RawFrame {
            rgb: Arc::from(rgb.into_boxed_slice()),
            width,
            height,
        };
        let mut encoder = FrameEncoder::new(1280);
        let started = Instant::now();
        let jpeg = encoder.encode(&frame).unwrap();
        eprintln!(
            "缩放+JPEG 1080p->1280x720: {:?}（{} KB）",
            started.elapsed(),
            jpeg.len() / 1024
        );

        let mut unscaled = FrameEncoder::new(0);
        let started = Instant::now();
        let jpeg = unscaled.encode(&frame).unwrap();
        eprintln!(
            "JPEG 1080p 原图直出: {:?}（{} KB）",
            started.elapsed(),
            jpeg.len() / 1024
        );
    }
}
