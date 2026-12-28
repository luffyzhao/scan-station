# Luffy Workstation

Vue 3 + TypeScript + Tauri 2 多摄像头桌面应用。固定通道 `a` 负责实时预览、一维码监听与上传；录制源可动态添加/移除，每路都有独立的本机设备或网络流（RTSP/RTMP/HLS/HTTP-FLV）配置、MJPEG 预览与 H.264/fMP4 分段录制。状态采用 `channels[]` 列表和稳定 `channelId`/`role`，录制源 ID 列表持久化在 `recorderIds`。独立 YOLO 线程定位条码，zedbar 只解一维码；Track 管存在与位置，解码只更新内容与 ROI。

## 界面截图

| 主界面 | 录制源 | 运行日志 |
| --- | --- | --- |
| ![主界面：A 实时预览、1280×1280 识别区、YOLO/ROI 状态与上传链路](./static/screenshots/main-live.png) | ![录制源抽屉：独立预览、信号源配置、添加移除与多路录制](./static/screenshots/recorders-drawer.png) | ![运行日志抽屉：级别统计、毫秒时间、模块与增量日志](./static/screenshots/logs-drawer.png) |

| 监听信号源 | 上传设置 |
| --- | --- |
| ![监听信号源：A 的本机设备或网络流、采集格式与手动参数](./static/screenshots/modal-source.png) | ![上传设置：地址热更新与已上报、失败、跳过、积压、死信统计](./static/screenshots/modal-upload.png) |

## 摄像头链路

![摄像头采集与分发链路](./static/camera-pipeline.svg)

每条通道的采集回调只做 `try_send`，不解码：回调跑在设备采集线程上，NV12/YUYV → RGB24 是毫秒级 CPU 活，放进去会拖慢取帧并导致设备侧丢帧。各通道 worker 独立把 RGB 解码收敛在一处，复用缓冲互不共享；网络流帧已在对应读取线程解好，worker 直接透传。

每路预览约 5 fps 发布到该 `channelId` 的独立帧槽（本地 `127.0.0.1` 随机端口，`/preview/{channelId}.mjpeg`），前端 `<img>` 直连；缩放与 JPEG 编码在每个客户端自己的推送线程里完成，无人连接时不编码。`camera-preview` 事件携带 `channelId`、尺寸和时间戳。只有 recorder 通道创建常驻 `video-encoder`；只有 monitor 通道向容量为 1 的 YOLO 队列提交采样。检测框由 A 的 `camera-detections` 事件交给前端 SVG 叠加，预览流本身始终是纯画面，MP4 也不写入检测框。

网络流支持 RTSP(S)、RTMP 全家与 HTTP(S)（涵盖 HLS 与 HTTP-FLV），按协议自动选择 avformat 选项；RTSP 传输可选 TCP（默认，兼容性最好）/UDP/UDP 组播，`rtsps://` 强制 TCP。解码优先尝试硬解（cuvid → qsv → amf），候选打不开或运行出错都自动回退软解。读取线程带 interrupt callback 可立即打断，断线按 3→30 秒退避最多自动重连五次（重新出流后重置次数与退避），五次均失败则停止自动重连并提示手动操作，日志记录每次实际开始的重连序号；每次重连首帧前有 15 秒 interrupt 看门狗，卡在建连或流信息探测也会中止后继续。地址中的密码与查询串取值（token 等）在日志和界面状态里都会脱敏。分辨率取自码流，界面上的"录制帧率基准"只决定编码器的帧率参数，录像时间戳使用实际采集时刻。网络断连会通过 `camera-connection` 事件立即显示“重新连接 / 关闭”，恢复首帧同时刷新预览；本机摄像头以连续 5 秒无有效帧作为断连兜底，手动重连沿用原信号源参数。

后端位于 `src-tauri/src`：

- `commands/`：Tauri command 薄适配层。
- `services/`：业务编排——`camera_manager`（通道注册与独立操作锁）、`camera_session`（单通道状态机）、`preview_stream`（按 channelId 分路 MJPEG）、`recorder`、`bootstrap`（启动自检）、`monitor_worker` / `inference` / `roi_decoder` / `track_manager` / `yolo_scheduler` 等监听子系统。
- `data/`：设备枚举、配置与 DTO、网络流读取、模型池、编码器、帧与状态访问。
- `core/`：Track 跟踪、ROI 纠偏与旋转等纯算法。

## 条码监听

模型放到 `models/barcode-yolo-1280.onnx`（输入 1280×1280）。可用 [Ultralytics Platform](https://platform.ultralytics.com/) 训练并导出目标检测 ONNX：

```bash
yolo export model=your-barcode-model.pt format=onnx
```

推理用 `ultralytics-inference`（编译期启用 `cuda` feature）：有 NVIDIA GPU 时自动走 CUDA，否则 CPU。模型在启动自检阶段预热一次并常驻缓存，监听线程直接复用。识别区固定居中，任一维超过 1280 像素才裁剪（如 2560×1440 → 居中 1280×1280），不需要额外配置。

YOLO 采用门控触发：时间冷却 + 空检出退避 + 场景变化打断 + 推理预算保护，不是固定每 N 帧全图推理。预览画面以 SVG 叠加检测框（类别、置信度、解码文本）。

解码器只启用一维码制（EAN-13/8、I25、DataBar/Expanded、Codabar、Code39/93/128），QR / SQCode 关闭。静区按左右横向留白处理。每个 Track 独立解码：

- 冷启动没有 bounds：YOLO bbox 每边外扩 15%
- 解出一次：`zedbar` 回传的 bounds 写入 `tight_bounds`，之后 ROI 用 `tight_bounds + 横向 10% 静区 + 纵向 4%`
- 失败：ROI 先放大到每边 30%，再回到冷启动；连续 2 次失败只请求 YOLO 重定位
- 一维码只横向自适应放大（1×/2×/4×，目标宽度 120px），糊帧跳过放大重试

Track 的建/删只看 YOLO 关联：连续 3 次未命中或连续 3 次越出识别区才删除；解码失败只标记 `stale` 并保留旧文本，不删 Track。去重按 `Track id + 文本 + 格式`，1 秒内重复不上报。监听与录制互不影响，可独立启停。

`ultralytics-inference` 使用 AGPL-3.0，商业部署需要评估开源义务或取得 Ultralytics 商业许可。

## 条码上传

解码成功可POST到业务系统。链路分两级：监听线程只做 `try_send` 进内存事件队列（默认容量 256，满则丢弃计数，绝不阻塞识别），常驻 `upload-worker` 线程串行消费——查 SQLite 历史表做持久幂等（同一文本只发一次）、POST、落库。SQLite 任务表（`app 配置目录/uploads.sqlite3`，WAL）负责崩溃恢复：中途杀进程，投递中的任务下次启动自动重置重投。

worker 额外做一层连续重复抑制：记住上一次提交的条码文本，新候选与之相同则直接丢弃（计入 `dropped`），不查库不 POST；仅相邻两次相同才算重复（A→B→A 的第三个 A 保留），状态重启后重置，跨重启去重仍由持久幂等负责。

- **投递语义 at-least-once**：网络/超时/5xx/429 指数退避重试（默认 3 次，含首次），HTTP 2xx 即成功——业务 `status=error` 只影响界面着色与播报，不重试；其余 4xx 直接判终态失败。重试耗尽转死信，可用 `replay_dead_uploads` 手动重放（自动生成新 `eventId`）。
- **端到端幂等**：请求头 `Idempotency-Key: base64(条码文本)`（文本可能含 GS1 控制字符，必须编码入头），客户端重试与服务端去重都靠它。
- **响应展示**：回包 `message` 截断 50 字，由 sherpa-onnx 离线 TTS（VITS 中文模型）合成、rodio 播放；独立线程串行播报，`voiceEnabled=false` 关闭。播报只在终态发生：成功播回包 `message`、幂等命中播 `uploadedMessage`、终态失败播 `uploadFailedMessage`、重试耗尽转死信播 `uploadDeadMessage`，中间次重试不播报。`data`（`Record<string,string[]>`）各数组按 key 顺序收集为 tips（最多 5 条）显示在监听面板。
- **上传地址热更新**：监听面板的「上传地址」保存后立即生效，无需重启；已入队任务发往新地址。其余高级项（deviceSecret、Token、超时、退避、容量等）只手改 `config.json`，重启生效，绝不回前端、不进日志。
- **设备加签鉴权**：见下方「设备加签鉴权」小节。
- **统计**：已上报 / 失败 / 跳过 / 积压 / 死信并入 `get_workbench_status` 的 `upload` 字段随状态轮询刷新，监听面板实时展示。

### 设备加签鉴权

把上传请求绑定到具体机器，避免静态 Bearer Token 被抄走后到处复用。启用流程：

1. 打开「上传设置」，复制**本机机器码**（`get_device_auth_info` 命令，格式 `XXXX-XXXX-XXXX-XXXX`）。Windows 取 SMBIOS UUID（`Win32_ComputerSystemProduct.UUID`）与系统盘卷序列号（`Win32_LogicalDisk` C: 的 `VolumeSerialNumber`），拼接后做 SHA-256 取前 8 字节；Linux 取 `/sys/class/dmi/id/product_uuid` + `/etc/machine-id`，macOS 取 `IOPlatformUUID`。结果缓存到 `app 配置目录/device_id`，只有哈希值，不含硬件标识明文，机器码仅作设备身份而非密钥。
2. 管理员在服务端按机器码登记，下发该机专属 `deviceSecret`。
3. 把 `deviceSecret` 写入 `config.json` 的 `uploadDeviceSecret` 并重启应用生效；弹窗会显示「设备加签已启用」或「已写入 · 重启后启用」。

启用后每次 POST 携带 `X-Device-Id`（机器码）、`X-Timestamp`（unix 毫秒）、`X-Nonce`（单请求唯一串）、`X-Signature`（64 位小写十六进制）。签名对象为实际发送的 body 字节，规范串按 `\n` 分隔：

```text
POST
<path+query>
<timestamp>
<nonce>
<Idempotency-Key>
<sha256_hex(rawBody)>
```

签名即 `HMAC-SHA256(deviceSecret, 规范串)`。服务端按 `X-Device-Id` 取出登记的 `deviceSecret` 验签，并校验设备白名单、±5 分钟时间窗、nonce 去重（防重放）；规范串绑定 `path+query`、幂等键与 body 哈希，防篡改。401/403 判终态失败，不重试。

验签示例（Python 标准库；`raw_body` 必须是请求原始字节，不能把 JSON 反序列化后再序列化）：

```python
import hashlib, hmac, time

DEVICE_SECRETS = {"B7E0-F573-DAF7-A9D6": "管理员下发的 deviceSecret"}
MAX_SKEW_MS = 5 * 60 * 1000
seen_nonces = set()  # 生产环境用 Redis SETNX / DB 唯一索引，TTL >= 10 分钟

def verify(method, path_and_query, headers, raw_body, now_ms=None):
    secret = DEVICE_SECRETS.get(headers.get("X-Device-Id", ""))
    ts, nonce, sig = headers.get("X-Timestamp", ""), headers.get("X-Nonce", ""), headers.get("X-Signature", "")
    if not secret or not ts.isdigit() or not nonce or len(sig) != 64:
        return False
    now_ms = now_ms if now_ms is not None else int(time.time() * 1000)
    if abs(now_ms - int(ts)) > MAX_SKEW_MS or nonce in seen_nonces:
        return False
    canonical = "\n".join([
        method, path_and_query, ts, nonce,
        headers.get("Idempotency-Key", ""),
        hashlib.sha256(raw_body).hexdigest(),
    ])
    expected = hmac.new(secret.encode(), canonical.encode(), hashlib.sha256).hexdigest()
    if not hmac.compare_digest(expected, sig):
        return False
    seen_nonces.add(nonce)  # 验签通过后才登记，避免伪造请求污染去重表
    return True
```

Node.js（Express，需先挂 `express.raw({ type: "application/json" })` 再取 `req.body`）：

```js
import crypto from "node:crypto";

const DEVICE_SECRETS = new Map([["B7E0-F573-DAF7-A9D6", "管理员下发的 deviceSecret"]]);
const MAX_SKEW_MS = 5 * 60 * 1000;
const seenNonces = new Set(); // 生产环境用 Redis SETNX，TTL >= 10 分钟

export function verify(req, rawBody) {
  const h = req.headers;
  const secret = DEVICE_SECRETS.get(h["x-device-id"]);
  const ts = String(h["x-timestamp"] ?? "");
  const nonce = String(h["x-nonce"] ?? "");
  const sig = String(h["x-signature"] ?? "");
  if (!secret || !/^\d+$/.test(ts) || !nonce || !/^[0-9a-f]{64}$/.test(sig)) return false;
  if (Math.abs(Date.now() - Number(ts)) > MAX_SKEW_MS || seenNonces.has(nonce)) return false;
  const canonical = [
    req.method, req.originalUrl, ts, nonce, h["idempotency-key"] ?? "",
    crypto.createHash("sha256").update(rawBody).digest("hex"),
  ].join("\n");
  const expected = crypto.createHmac("sha256", secret).update(canonical).digest("hex");
  if (!crypto.timingSafeEqual(Buffer.from(expected), Buffer.from(sig))) return false;
  seenNonces.add(nonce);
  return true;
}
```

注意：`path+query` 取客户端请求的原始路径（Python 框架如 FastAPI 可用 `request.url.path + ("?" + request.url.query if request.url.query else "")`；Express 用 `req.originalUrl`），反代改写路径时需按客户端可见路径对齐；比较签名用常量时间函数，nonce 只在验签通过后写入。

`uploadDeviceSecret` 留空时维持原有 `Authorization: Bearer <uploadToken>` 模式；两者可同时配置（Bearer 做静态粗筛、签名做设备绑定），完成设备登记后建议清空 `uploadToken` 以减少共享密钥泄露面。两个密钥只手改 `config.json`，绝不回前端、不进日志。

## 运行日志

Rust 日志统一使用 `tracing`，同时输出到控制台和文件。文件位于应用日志目录（Windows 通常为 `%APPDATA%/com.luffy.luffy-workstation/logs`），按 `workstation-YYYY-MM-DD-NNN.log` 命名；每天自动切换日期，单文件达到 10 MiB 后递增序号，应用重启也会新建序号，避免多进程追加同一文件。

顶栏「运行日志」抽屉通过 `get_logs(after)` 增量读取当前进程内存缓存，显示毫秒时间、级别、模块和消息；最多缓存 500 条，打开时每秒刷新，关闭时停止轮询。历史文件只落盘，不由前端直接读取。

## 配置

配置持久化在应用配置目录下的 `config.json`：

| 字段             | 默认                         | 说明                                                                             |
| -------------- | -------------------------- | ------------------------------------------------------------------------------ |
| `modelPath`    | `models/barcode-yolo-1280.onnx` | 模型路径；相对路径依次从项目根、`models/`、`src-tauri` 查找，找不到时交给 ultralytics-inference 按官方模型名处理 |
| `confidence`   | —                          | 检测置信度阈值                                                                        |
| `iou`          | —                          | NMS IoU 阈值                                                                     |
| `rtspUrls`      | `{}`                          | 按 `channelId` 保存各通道网络流地址；旧 `rtspUrl` 自动迁移到 `a` |
| `rtspTransports` | `{}`                         | 按 `channelId` 保存各通道 RTSP 传输方式（`tcp`/`udp`/`udp_multicast`），缺省 `tcp` |
| `recorderIds` | `["b"]` | 持久化录制源 ID 列表；显式空数组表示不配置录制源 |
| `previewWidth` | `1280`                     | MJPEG 预览宽度，`0` 为原图直出；启动时读取一次，改后重启生效                                            |
| `uploadUrl`              | 空       | 上传地址，前端「上传地址」输入框回写；空 = 关闭上传，只接受 http/https                        |
| `uploadTimeoutMs`        | `5000`   | 单次 POST 超时                                                                          |
| `uploadMaxAttempts`      | `3`      | 最大投递次数（含首次），耗尽转死信                                                             |
| `uploadRetryBaseMs`      | `1000`   | 指数退避基数                                                                              |
| `uploadRetryMaxMs`       | `60000`  | 退避上限                                                                                |
| `uploadQueueCapacity`    | `256`    | 内存事件队列容量                                                                            |
| `uploadToken`            | 空       | Bearer Token（兼容模式）；可与 `uploadDeviceSecret` 并存，完成设备登记后建议清空；只手改此文件，不回前端、不进日志 |
| `uploadDeviceSecret`     | 空       | 服务端按机器码下发的设备签名密钥；非空启用 HMAC-SHA256 请求加签，重启生效，绝不回前端、不进日志 |
| `uploadedMessage`        | `已上传`  | 幂等命中时的播报文案（≤50 字）                                                                  |
| `uploadFailedMessage`    | `上传失败` | 上传终态失败（4xx、直投失败）时的播报文案（≤50 字）                                                  |
| `uploadDeadMessage`      | `上传失败，已转死信` | 重试耗尽转死信时的播报文案（≤50 字）                                                          |
| `uploadDbFailOpen`       | `true`   | DB 写失败时是否仍照常 POST；`false` 则暂停消费等 DB 恢复                                          |
| `voiceEnabled`           | `true`   | TTS 播报开关                                                                              |
| `ttsModelDir`            | `models/sherpa-onnx-vits-zh-ll` | sherpa-onnx 中文 VITS 模型目录，需含 `model.onnx` / `tokens.txt` / `lexicon.txt` / `dict`；留空使用默认目录 |
| `ttsSid`                 | `0`      | sherpa-onnx 说话人 ID                                                                      |
| `ttsSpeed`               | `1.0`    | 语速，收敛到 `[0.5, 2.0]`                                                                   |

监听参数（模型路径/置信度/IoU）与上传高级项只认这个文件，前端不展示、不传参，改完重启生效；`uploadUrl` 例外，保存即热更新。非法数值会在启动时回退默认值并回写。机器码另缓存于同目录的 `device_id`，删除后按硬件重新派生，结果不变。

## 环境要求

- Rust 稳定版、Node.js、pnpm。
- Tauri 2 所需系统依赖（Windows 使用 WebView2 和 MSVC 构建工具）。
- Windows 首次构建由项目脚本准备 FFmpeg 8.0 GPL shared 和 libclang，不需要全局安装 FFmpeg。

执行依赖初始化：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
```

`setup-rust.ps1` 检测并安装 Rustup（stable 工具链）和 Visual Studio 2022 Build Tools 的 C++ 工作负载，已安装则跳过。`setup-ffmpeg.ps1` 将依赖放入 `.vendor` 并生成本机 `.cargo/config.toml`，优先使用现有 LLVM/libclang，没有时使用项目内 wheel 中的 libclang。`.vendor` 不入库，换机器或 CI 打包前必须重跑该脚本。FFmpeg 与 libx264 为 GPL 构建，分发时需遵守对应许可证。

构建脚本会把 FFmpeg DLL 复制到 target 目录，开发和测试无需改全局 PATH。`src-tauri/Cargo.toml` 的 build-override 优化用于避免 Windows bindgen 未优化构建脚本的栈溢出。

### Ubuntu / Debian

Linux 走同一套脚本的 `.sh` 版本，Ubuntu 24.04 及以上：

```bash
bash scripts/setup-rust.sh
bash scripts/setup-ffmpeg.sh
pnpm install
pnpm tauri dev
```

- `setup-rust.sh` 安装 rustup、Tauri 2 的 webkit2gtk 等系统依赖、rodio 需要的 `libasound2-dev`，并把当前用户加入 `video` 组（**需重新登录生效**，否则打不开摄像头）。
- `setup-ffmpeg.sh` 下载 BtbN 的 FFmpeg 8.0 linux64-gpl-shared 到 `.vendor/ffmpeg`（Ubuntu 自带的 6.1 与 `ffmpeg-next 9.1` 不兼容），并生成 `src-tauri/.cargo/config.toml`。
- 依赖按平台切分：`cuda` feature 只在 Windows 编译，无 N 卡的 Linux 机器走 CPU；`sherpa-onnx` / `rodio` 在 Windows 和 Linux 均启用，提供统一的离线中文播报。
- 打包配置按平台自动合并：`tauri.windows.conf.json`（msi + FFmpeg DLL）、`tauri.linux.conf.json`（deb / AppImage）。
- FFmpeg 与 libx264 为 GPL 构建，分发时需遵守对应许可证。

## 中文语音播报（sherpa-onnx）

Windows 和 Linux 统一使用 sherpa-onnx 离线合成、rodio 播放。默认中文 VITS 模型已放在 `models/sherpa-onnx-vits-zh-ll`，包含 `model.onnx`、`tokens.txt`、`lexicon.txt` 和 `dict/`，并随安装包分发，通常无需另行下载。

需要换模型时，在 `config.json` 设置 `ttsModelDir`（绝对路径，或相对项目根的路径）；`ttsSid` 选择多说话人音色，`ttsSpeed` 调整语速。模型缺失、初始化失败或音频设备不可用时会记录错误并禁用播报，不影响识别、上传和录制。注意：sherpa-onnx 引擎是 Apache-2.0，但**模型权重有各自许可证**；仓库内默认模型由社区贡献，商用前需另行核实其训练数据与权重授权。

## 启动与初始化

单窗口架构：无边框主窗口从启动即可见，初始化阶段由前端覆盖层（`InitOverlay`）盖住界面，不开第二个窗口。自检分四步，通过 `init-progress` 事件推送进度：

1. 环境与依赖：创建并检查录像目录可写，检测 FFmpeg 运行库（缺失只告警）。
2. 资源预热：探测可用的 H.264 编码器，加载并常驻条码模型。
3. 配置恢复：读取 `config.json`，非法数值回退默认值后回写。
4. 设备枚举：提前枚举本机摄像头并缓存，主界面装载时复用。

自检失败会停在初始化覆盖层并显示错误，可重试或跳过进入主界面；模型/设备缺失只告警，不阻塞启动。完成后覆盖层硬切到主界面，初始化阶段会展示 AGPL-3.0 / GPL 依赖许可提示。

启动命令：

```powershell
pnpm install
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
pnpm tauri dev
```

主界面用于监听通道 A 的预览、识别框和上传结果展示；「信号源」弹窗配置 A 的本机设备或网络流。顶栏「录制源」抽屉可动态添加、展开配置和移除录制源，每路独立开关摄像头、开始/停止录制并打开对应录像目录；顶栏状态会汇总已开启和正在录制的路数。「上传设置」与「运行日志」也从顶栏打开。

A 默认请求 `1280×720 @ 30 FPS`，每个录制源默认请求 `1920×1080 @ 30 FPS`，实际以摄像头返回格式为准；可直接选择设备支持的采集格式，也可手动填写参数，修改在下次开启时生效。同等条件下优先 MJPEG 再由 nokhwa 解码为 RGB24。录制源 ID、网络流地址与 RTSP 传输方式会持久化，本机设备选择和手动采集参数不跨重启恢复。

录像按通道写入独立目录，避免多个 recorder 同时开始时互相覆盖；每 30 分钟生成一个 fMP4 文件：

```text
视频/LuffyWorkstation/recordings/recording-<channelId>-<时间戳>/
├─ segment-0001.mp4
├─ segment-0002.mp4
└─ ...
```

切换分段时不退出采集和编码线程，只收尾旧文件并重建编码上下文，保证新文件从关键帧开始。每个编码包写成独立 fragment，时间戳按采集时刻生成，丢帧不会压缩录像时长。正常停止仍会 drain 剩余 packet 并写完 trailer；异常退出时已完成的 fragment 无需 trailer 即可读取，末尾尚未写完的数据仍可能丢失。

## 打包（Windows MSI）

```powershell
pnpm tauri build
```

`bundle.targets` 固定为 `msi`。安装界面使用自定义 WiX 模板 `src-tauri/wix/main.wxs`，配 `wix/images/banner.bmp` 和 `dialog.bmp`；语言 `zh-CN`，可执行文件名为中文「视觉检测工作台.exe」，安装目录固定英文 `Luffy Workstation`（路径不含中文，规避运行库兼容问题）；桌面快捷方式与开始菜单条目用产品名。安装流程含「选择附加任务」页：**桌面快捷方式**与**登录后开机自启**（HKCU `Run` 键）由用户勾选决定，默认全勾选，取消则对应组件不安装；静默/被动安装按默认全装，卸载时自动移除。完成页保留「安装完成，启动『视觉检测工作台』」复选框（中文文案、默认勾选）。图标取 `bundle.icon` 中的 `icon.ico`。升级码固定，升级安装不会重复创建条目。

主动完整卸载时提供「卸载选项」页，可分别勾选删除当前用户的资源缓存（`%LOCALAPPDATA%/com.luffy.luffy-workstation`）或用户配置与上传历史（`%APPDATA%/com.luffy.luffy-workstation`），**默认均保留**；录像目录及其他 Windows 用户的数据不受影响，升级卸载不显示该页也不清理。静默卸载默认保留，可用 `msiexec /x {产品代码} REMOVE_RESOURCES=1 REMOVE_USER_CONFIG=1` 显式开启。

`bundle.resources` 映射：

- `models/barcode-yolo-1280.onnx` → 安装目录下的 `models/`
- `models/sherpa-onnx-vits-zh-ll/` → 安装目录下的同名模型目录，供默认中文播报使用
- `.vendor/ffmpeg/bin` 下 7 个运行库 DLL → 与 exe 同级；`build.rs` 对它们加 `/DELAYLOAD`，进程启动时不做解析，首次调用才加载

## GitHub 标签发布

`.github/workflows/release.yml` 只在推送 `v*` 标签时运行，不会由普通分支提交或手动按钮触发。Windows 和 Ubuntu 24.04 并行构建，分别上传 MSI、DEB 和 AppImage 到标签对应的 GitHub Release；带连字符的标签（如 `v0.2.0-rc.1`）会标记为预发布。

模型当前不入库，需要先把所需文件打成一个 `.tar.gz` 归档：

```bash
tar -czf models.tar.gz \
  models/barcode-yolo-1280.onnx \
  models/sherpa-onnx-vits-zh-ll
```

将归档上传到构建环境无需额外认证即可访问的 HTTPS 地址，然后在仓库的 **Settings → Secrets and variables → Actions** 中配置：

- `MODELS_ARCHIVE_URL`：归档的完整 HTTPS 下载地址。
- `MODELS_ARCHIVE_SHA256`（可选）：归档的 SHA-256，用于校验下载内容。

归档根目录可以是 `models/`，也可以直接包含 `barcode-yolo-1280.onnx` 和 `sherpa-onnx-vits-zh-ll/`。若以后把这两个模型纳入版本控制，工作流会直接使用仓库文件并跳过下载。

发布前先更新 `src-tauri/tauri.conf.json` 中的 `version`，再创建并推送同版本标签：

```bash
git tag v0.1.0
git push origin v0.1.0
```

## Tauri API

| Command                  | 说明                                                   |
| ------------------------ | ---------------------------------------------------- |
| `initialize`             | 执行四步启动自检，返回告警与缓存快照                                   |
| `is_initialized`         | 查询自检是否完成                                             |
| `get_initial_snapshot`   | 取回自检阶段缓存的配置与设备列表                                     |
| `save_rtsp_url(channelId,url,transport?)` | 回写指定通道的网络流地址到 `rtspUrls`，`transport` 存在时同步写入 `rtspTransports` |
| `finish_initialization`  | 解除初始化门闩（单窗口架构；失败后"跳过检查"也走这里）                    |
| `restart_app`            | 重启应用                                                 |
| `list_cameras`           | 枚举设备和支持的格式                                           |
| `get_preview_stream_url(channelId)` | 返回该通道的独立 MJPEG 流地址                         |
| `open_camera(channelId,request)` | 打开指定通道，请求含 `source/width/height/fps`             |
| `close_camera(channelId)` | 只关闭指定通道；录制中先收尾，再释放设备与线程                       |
| `add_recorder` | 分配并注册下一个录制通道，持久化到 `recorderIds` |
| `remove_recorder(channelId)` | 收尾并关闭指定录制源，注销预览与状态通道                     |
| `start_recording(channelId)` | 在 recorder 通道开始 fMP4 分段录制，monitor 角色会被拒绝       |
| `stop_recording(channelId)` | 完成封装并返回录制目录、段数、帧数、丢帧数和时长                   |
| `get_workbench_status`   | 一次返回 `channels[]` 与全局 `upload` 聚合快照                  |
| `start_monitoring(channelId)` | 在 monitor 通道按 config.json 启动监听，recorder 角色会被拒绝 |
| `stop_monitoring(channelId)` | 停止指定监听通道并清空检测框                                |
| `get_logs(after)` | 增量读取当前进程 tracing 日志，缓存环绕时返回 `reset` |
| `save_upload_url(url)`   | 校验并回写上传地址到 config.json，热更新 worker；返回脱敏后的配置快照     |
| `replay_dead_uploads`    | 手动重放死信任务（控制消息发给 upload-worker 串行执行）                 |

事件：`init-progress`（`step/total/label/status/detail`，status 取 `running/done/warn/error`）、`init-finished`、`camera-preview`（`channelId/width/height/capturedAtMs`，图像本体走对应通道的 MJPEG 流）、`camera-connection`（`channelId/disconnected/lastError`，断连与恢复首帧即时推送）、`camera-detections`（A 的检测框数组）。

## 验证

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
pnpm build
```

单元测试不依赖真实摄像头或条码模型；合成录像测试会实际调用 ffmpeg-next 生成 fMP4，另覆盖通道注册、角色限制、本机设备占用和多路 MJPEG 帧隔离。手动验收：打开 A 与至少两路录制源，确认各路预览持续更新且时间戳不串；同时启动 A 监听与多路录制，再分别停止、关闭或移除其中一路，确认其他通道不受影响；录制 5–10 秒后停止或直接关闭录制源，打开对应目录确认时长、分段与画面，且录像不含检测框；打开运行日志抽屉确认级别统计和增量刷新；最后打一次 MSI 做发布回归。

## Linux 开机自启（可选）

deb 安装后如需登录后自启，用项目提供的 user service 模板：

```bash
cp scripts/luffy-workstation.service ~/.config/systemd/user/
# 按实际安装路径修改 ExecStart（AppImage 场景尤其要改）
systemctl --user daemon-reload
systemctl --user enable --now luffy-workstation.service
```

写 user service 而非 system service：摄像头与音频设备依赖用户图形会话。

## 当前限制

- 录制源仅保存 ID 列表、网络流地址与 RTSP 传输方式；本机设备编号和采集参数仍在当前会话草稿中。仅录制视频，不包含音频。
- 条码监听只解一维码，不识别二维码。
- 动态链接 FFmpeg（GPL 构建），DLL 随 MSI 安装，分发时需附带对应许可证文件。
- 从设备真实格式中选择最接近请求的配置，同等条件下优先 MJPEG，再由 nokhwa 解码为 RGB24。

## 开源许可证

本项目自身代码采用 [MIT](./LICENSE) 协议。第三方依赖各有自己的许可证，不因本项目采用 MIT 而改变：

- `ultralytics-inference` 为 AGPL-3.0，商业部署需评估开源义务或取得 Ultralytics 商业许可。
- FFmpeg / libx264 为 GPL 构建，动态库随包分发时需附带对应许可证文件。
- sherpa-onnx 引擎为 Apache-2.0，但模型权重有各自许可证（部分中文模型为 CC-BY-NC 禁止商用），商用前核对所用模型的 LICENSE。