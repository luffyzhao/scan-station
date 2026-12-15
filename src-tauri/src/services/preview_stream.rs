//! MJPEG 预览流服务：本地 HTTP 服务器按 multipart/x-mixed-replace 推送 JPEG 帧。
//! 图像数据不再走 IPC/base64：前端 `<img>` 直连本服务，IPC 事件只带元数据。

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::Duration;

const BOUNDARY: &str = "frame";
/// 客户端闲置断开阈值：预览正常时 200ms 一帧，30 秒无新帧说明采集已停止。
const CLIENT_IDLE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Default)]
struct Slot {
    seq: u64,
    jpeg: Option<Arc<[u8]>>,
}

struct Shared {
    slot: Mutex<Slot>,
    changed: Condvar,
    port: u16,
}

/// 预览帧分发中心：worker 线程 publish，每个 HTTP 连接一个推送线程。
#[derive(Clone)]
pub struct PreviewHub {
    shared: Arc<Shared>,
}

impl PreviewHub {
    /// 绑定 127.0.0.1 随机端口并启动接受线程，应用生命周期内只调用一次。
    pub fn start() -> Result<Self, String> {
        let listener =
            TcpListener::bind("127.0.0.1:0").map_err(|error| format!("启动预览流服务失败：{error}"))?;
        let port = listener
            .local_addr()
            .map_err(|error| format!("读取预览流服务端口失败：{error}"))?
            .port();
        let shared = Arc::new(Shared {
            slot: Mutex::new(Slot::default()),
            changed: Condvar::new(),
            port,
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

    /// 发布一帧 JPEG：只保留最新帧，慢客户端自动跟帧而不是排队积压。
    pub fn publish(&self, jpeg: Vec<u8>) {
        if let Ok(mut slot) = self.shared.slot.lock() {
            slot.seq += 1;
            slot.jpeg = Some(Arc::from(jpeg.into_boxed_slice()));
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
    loop {
        let frame = {
            let Ok(mut slot) = shared.slot.lock() else {
                return;
            };
            loop {
                if slot.seq != last_seq
                    && let Some(jpeg) = slot.jpeg.clone()
                {
                    last_seq = slot.seq;
                    break jpeg;
                }
                let (guard, timeout) =
                    match shared.changed.wait_timeout(slot, CLIENT_IDLE_TIMEOUT) {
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

        let part_header =
            format!("--{BOUNDARY}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\n\r\n", frame.len());
        if stream.write_all(part_header.as_bytes()).is_err()
            || stream.write_all(&frame).is_err()
            || stream.write_all(b"\r\n").is_err()
        {
            // 客户端断开（前端清空 src 或窗口关闭）。
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streams_published_frames_to_connected_client() {
        let hub = PreviewHub::start().unwrap();
        let addr = hub.url().replace("http://", "");
        let addr = addr.split('/').next().unwrap().to_string();
        let mut client = TcpStream::connect(addr).unwrap();
        client
            .write_all(b"GET /preview.mjpeg HTTP/1.1\r\n\r\n")
            .unwrap();

        hub.publish(vec![1, 2, 3]);

        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let mut received = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = client.read(&mut chunk).unwrap();
            received.extend_from_slice(&chunk[..n]);
            if received.windows(3).any(|w| w == [1, 2, 3]) {
                break;
            }
        }
        let text = String::from_utf8_lossy(&received);
        assert!(text.contains("multipart/x-mixed-replace"));
        assert!(text.contains("Content-Length: 3"));
    }
}
