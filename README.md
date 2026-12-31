# Scan Station

**简体中文** · [English](./README.en.md)

[![PR Tests](https://github.com/luffyzhao/scan-station/actions/workflows/pr-tests.yml/badge.svg)](https://github.com/luffyzhao/scan-station/actions/workflows/pr-tests.yml)
[![Latest Release](https://img.shields.io/github/v/release/luffyzhao/scan-station?display_name=tag)](https://github.com/luffyzhao/scan-station/releases/latest)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20Linux-lightgrey)](#快速开始)
[![License](https://img.shields.io/badge/license-MIT-blue.svg)](./LICENSE)

基于 **Vue 3 + TypeScript + Tauri 2 + Rust** 的多摄像头视觉检测工作台，支持一维条码监听、可靠上传、多路独立录像、网络流接入与离线中文语音播报。

> 固定监听通道 `a` 负责实时预览、条码识别与上传；录制通道可动态增删，每路都有独立的信号源、预览和录制状态。监听与录制互不影响，可独立启停。

## 功能特性

- **多通道视频**：本机摄像头与 RTSP/RTMP/HLS/HTTP-FLV 网络流，独立 MJPEG 预览与连接状态。
- **一维码监听**：YOLO 定位、Track 跟踪、ROI 自适应纠偏与 zedbar 解码，支持多种常见一维码制。
- **多路分段录像**：各录制源独立输出 H.264/fMP4，每 30 分钟自动分段，异常退出后已完成片段仍可读取。
- **可靠上传**：SQLite 持久化任务、崩溃恢复、幂等键、指数退避、死信重放与连续重复抑制。
- **设备加签**：机器码登记、HMAC-SHA256 请求签名、时间窗与 nonce 防重放，兼容 Bearer Token。
- **离线语音与可观测性**：sherpa-onnx 中文 TTS，上传结果播报；内存日志抽屉与滚动文件日志。
- **桌面端交付**：Windows MSI 与 Linux DEB/AppImage，支持标签触发 GitHub Release 自动构建。

## 界面预览

| 主界面 | 录制源 | 运行日志 |
| --- | --- | --- |
| ![主界面：A 实时预览、1280×1280 识别区、YOLO/ROI 状态与上传链路](./static/screenshots/main-live.png) | ![录制源抽屉：独立预览、信号源配置、添加移除与多路录制](./static/screenshots/recorders-drawer.png) | ![运行日志抽屉：级别统计、毫秒时间、模块与增量日志](./static/screenshots/logs-drawer.png) |

| 监听信号源 | 上传设置 |
| --- | --- |
| ![监听信号源：A 的本机设备或网络流、采集格式与手动参数](./static/screenshots/modal-source.png) | ![上传设置：地址热更新与已上报、失败、跳过、积压、死信统计](./static/screenshots/modal-upload.png) |

## 目录

- [快速开始](#快速开始)
- [使用说明](#使用说明)
- [摄像头链路](#摄像头链路)
- [条码监听](#条码监听)
- [条码上传](#条码上传)
- [配置](#配置)
- [运行日志](#运行日志)
- [构建与发布](#构建与发布)
- [Tauri API](#tauri-api)
- [开发与验证](#开发与验证)
- [当前限制](#当前限制)
- [开源许可证](#开源许可证)

## 快速开始

### 环境要求

- Rust stable、Node.js 24、pnpm 10。
- Tauri 2 所需系统依赖；Windows 使用 WebView2 与 MSVC C++ 生成工具。
- Windows / Ubuntu 24.04+。Linux 其他发行版需要自行调整系统依赖。
- 条码模型与中文 TTS 模型；开发时模型缺失只告警，但打包前必须准备完整。

### Windows

在 PowerShell 中执行：

```powershell
git clone https://github.com/luffyzhao/scan-station.git
cd scan-station
pnpm install
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
pnpm tauri dev
```

`setup-rust.ps1` 检测并安装 Rustup（stable 工具链）和 Visual Studio 2022 Build Tools 的 C++ 工作负载，已安装则跳过。`setup-ffmpeg.ps1` 将 FFmpeg 8.0 GPL shared 与 libclang 准备到 `.vendor`，并生成本机 `.cargo/config.toml`；优先使用现有 LLVM/libclang，没有时使用项目内 wheel 中的 libclang。

`.vendor` 和生成的 Cargo 配置均不入库，换机器或 CI 打包前必须重跑依赖脚本。构建脚本会把 FFmpeg DLL 复制到 target 目录，开发和测试无需修改全局 `PATH`。`src-tauri/Cargo.toml` 的 build-override 优化用于避免 Windows bindgen 未优化构建脚本的栈溢出。

### Ubuntu / Debian

```bash
git clone https://github.com/luffyzhao/scan-station.git
cd scan-station
pnpm install
bash scripts/setup-rust.sh
bash scripts/setup-ffmpeg.sh
pnpm tauri dev
```

- `setup-rust.sh` 安装 Rustup、Tauri 2 的 WebKitGTK 等系统依赖、rodio 所需的 `libasound2-dev`，并将当前用户加入 `video` 组。**需要重新登录**，否则可能无法打开摄像头。
- `setup-ffmpeg.sh` 下载 BtbN 的 FFmpeg 8.0 linux64-gpl-shared 到 `.vendor/ffmpeg`，并生成 `src-tauri/.cargo/config.toml`。Ubuntu 自带的 FFmpeg 6.1 与 `ffmpeg-next 9.1` 不兼容。
- `cuda` feature 只在 Windows 编译；Linux 使用 CPU 推理。Windows 与 Linux 均启用 sherpa-onnx / rodio，提供离线中文播报。
- 打包配置按平台自动合并：`tauri.windows.conf.json`（MSI + FFmpeg DLL）与 `tauri.linux.conf.json`（DEB / AppImage）。

### 模型资源

`models/` 默认不入库。本地目录应包含：

```text
models/
├─ barcode-yolo-1280.onnx
└─ sherpa-onnx-vits-zh-ll/
   ├─ model.onnx
   ├─ tokens.txt
   ├─ lexicon.txt
   └─ dict/
```

条码模型输入为 1280×1280，可使用 [Ultralytics Platform](https://platform.ultralytics.com/) 训练并导出目标检测 ONNX：

```bash
yolo export model=your-barcode-model.pt format=onnx
```

中文语音使用 sherpa-onnx VITS 模型。可通过 `config.json` 的 `ttsModelDir` 指定其他模型目录，`ttsSid` 选择说话人，`ttsSpeed` 调整语速。模型缺失、初始化失败或音频设备不可用时只禁用播报，不影响识别、上传和录制。

发布构建所需的模型归档与 Secrets 配置见 [GitHub 标签发布](#github-标签发布)。

## 使用说明

### 启动与初始化

应用采用单窗口架构：无边框主窗口从启动即可见，初始化阶段由前端 `InitOverlay` 覆盖，不打开第二个窗口。自检通过 `init-progress` 事件推送四步进度：

1. **环境与依赖**：创建并检查录像目录可写，检测 FFmpeg 运行库（缺失只告警）。
2. **资源预热**：探测可用的 H.264 编码器，加载并常驻条码模型。
3. **配置恢复**：读取 `config.json`，非法数值回退默认值后回写。
4. **设备枚举**：提前枚举本机摄像头并缓存，供主界面复用。

自检失败会停在初始化覆盖层并显示错误，可重试或跳过进入主界面；模型或设备缺失只告警，不阻塞启动。完成后覆盖层切换到主界面，初始化阶段展示 AGPL-3.0 / GPL 依赖许可提示。

### 监听与录制

- 主界面展示监听通道 A 的预览、识别框和上传结果；「信号源」弹窗配置本机设备或网络流。
- 顶栏「录制源」抽屉可动态添加、展开配置和移除录制源。每路可独立开关摄像头、开始/停止录制并打开录像目录。
- 「上传设置」与「运行日志」也从顶栏打开；顶栏状态汇总已开启和正在录制的路数。
- A 默认请求 `1280×720 @ 30 FPS`，录制源默认请求 `1920×1080 @ 30 FPS`，实际以设备返回格式为准。
- 可直接选择设备支持的采集格式，也可手动填写参数；修改在下次开启时生效。同等条件下优先 MJPEG，再由 nokhwa 解码为 RGB24。
- 录制源 ID、网络流地址与 RTSP 传输方式会持久化；本机设备选择和手动采集参数不跨重启恢复。

录像按通道写入独立目录，每 30 分钟生成一个 fMP4 文件：

```text
视频/ScanStation/recordings/recording-<channelId>-<时间戳>/
├─ segment-0001.mp4
├─ segment-0002.mp4
└─ ...
```

切换分段时不退出采集和编码线程，只收尾旧文件并重建编码上下文，保证新文件从关键帧开始。每个编码包写成独立 fragment，时间戳按采集时刻生成，丢帧不会压缩录像时长。正常停止会 drain 剩余 packet 并写完 trailer；异常退出时，已完成的 fragment 无需 trailer 即可读取，末尾尚未写完的数据仍可能丢失。

## 摄像头链路

![摄像头采集与分发链路](./static/camera-pipeline.svg)

状态采用 `channels[]` 列表和稳定的 `channelId` / `role`，录制源 ID 列表持久化在 `recorderIds`。每条通道的采集回调只做 `try_send`，不解码：回调运行在设备采集线程上，NV12/YUYV → RGB24 是毫秒级 CPU 工作，放入回调会拖慢取帧并导致设备侧丢帧。各通道 worker 独立把 RGB 解码收敛在一处并复用缓冲；网络流帧已在对应读取线程解好，worker 直接透传。

每路预览约 5 fps 发布到该 `channelId` 的独立帧槽（本地 `127.0.0.1` 随机端口，`/preview/{channelId}.mjpeg`），前端 `<img>` 直连。缩放与 JPEG 编码在每个客户端自己的推送线程里完成，无人连接时不编码。`camera-preview` 事件携带 `channelId`、尺寸和时间戳。

只有 recorder 通道创建常驻 `video-encoder`；只有 monitor 通道向容量为 1 的 YOLO 队列提交采样。检测框由 A 的 `camera-detections` 事件交给前端 SVG 叠加，预览流始终是纯画面，MP4 也不写入检测框。

网络流支持 RTSP(S)、RTMP 全家与 HTTP(S)（涵盖 HLS 与 HTTP-FLV），按协议自动选择 avformat 选项：

- RTSP 传输可选 TCP（默认，兼容性最好）、UDP、UDP 组播，`rtsps://` 强制 TCP。
- 解码优先尝试硬解（cuvid → qsv → amf），候选打不开或运行出错都自动回退软解。
- 读取线程带 interrupt callback，可立即打断；断线按 3→30 秒退避，最多自动重连五次。重新出流后重置次数与退避；五次均失败则停止自动重连并提示手动操作。
- 每次重连首帧前有 15 秒 interrupt 看门狗，卡在建连或流信息探测也会中止后继续。
- 地址中的密码与查询串取值（token 等）在日志和界面状态中脱敏。
- 分辨率取自码流；界面的「录制帧率基准」只决定编码器帧率参数，录像时间戳使用实际采集时刻。
- 网络断连通过 `camera-connection` 事件立即显示「重新连接 / 关闭」，恢复首帧同时刷新预览。本机摄像头以连续 5 秒无有效帧作为断连兜底，手动重连沿用原信号源参数。

后端位于 `src-tauri/src`：

- `commands/`：Tauri command 薄适配层。
- `services/`：业务编排，包括 `camera_manager`（通道注册与独立操作锁）、`camera_session`（单通道状态机）、`preview_stream`（按 channelId 分路 MJPEG）、`recorder`、`bootstrap`（启动自检）以及 `monitor_worker` / `inference` / `roi_decoder` / `track_manager` / `yolo_scheduler` 等监听子系统。
- `data/`：设备枚举、配置与 DTO、网络流读取、模型池、编码器、帧与状态访问。
- `core/`：Track 跟踪、ROI 纠偏与旋转等纯算法。

## 条码监听

模型路径默认为 `models/barcode-yolo-1280.onnx`。推理使用 `ultralytics-inference`：Windows 编译期启用 `cuda` feature，有 NVIDIA GPU 时自动走 CUDA，否则使用 CPU；Linux 使用 CPU。模型在启动自检阶段预热一次并常驻缓存，监听线程直接复用。

识别区固定居中，任一维超过 1280 像素才裁剪（例如 2560×1440 → 居中 1280×1280），不需要额外配置。YOLO 采用门控触发：时间冷却 + 空检出退避 + 场景变化打断 + 推理预算保护，而不是固定每 N 帧全图推理。预览画面以 SVG 叠加检测框（类别、置信度、解码文本）。

解码器只启用一维码制：EAN-13/8、I25、DataBar/Expanded、Codabar、Code39/93/128；QR / SQCode 关闭。静区按左右横向留白处理，每个 Track 独立解码：

- **冷启动没有 bounds**：YOLO bbox 每边外扩 15%。
- **解出一次**：zedbar 回传的 bounds 写入 `tight_bounds`，之后 ROI 使用 `tight_bounds + 横向 10% 静区 + 纵向 4%`。
- **失败**：ROI 先放大到每边 30%，再回到冷启动；连续 2 次失败只请求 YOLO 重定位。
- **自适应放大**：一维码只横向放大（1×/2×/4×，目标宽度 120px），糊帧跳过放大重试。

Track 的建/删只看 YOLO 关联：连续 3 次未命中或连续 3 次越出识别区才删除；解码失败只标记 `stale` 并保留旧文本，不删 Track。去重按 `Track id + 文本 + 格式`，1 秒内重复不上报。

> `ultralytics-inference` 使用 AGPL-3.0，商业部署需要评估开源义务或取得 Ultralytics 商业许可。

## 条码上传

解码成功后可 POST 到业务系统。链路分两级：监听线程只做 `try_send` 进内存事件队列（默认容量 256，满则丢弃计数，绝不阻塞识别）；常驻 `upload-worker` 线程串行消费，依次查 SQLite 历史表做持久幂等（同一文本只发一次）、POST、落库。

SQLite 任务表位于 `app 配置目录/uploads.sqlite3`，启用 WAL，负责崩溃恢复：中途杀进程，投递中的任务下次启动自动重置重投。worker 还会记住上一次提交的条码文本，相邻候选相同则直接丢弃并计入 `dropped`，不查库、不 POST；A→B→A 的第三个 A 保留。该状态重启后重置，跨重启去重仍由持久幂等负责。

- **投递语义 at-least-once**：网络错误、超时、5xx、429 使用指数退避重试，默认最多 3 次（含首次）。HTTP 2xx 即成功；业务 `status=error` 只影响界面着色与播报，不重试。其余 4xx 直接判终态失败。重试耗尽转死信，可用 `replay_dead_uploads` 手动重放并自动生成新 `eventId`。
- **端到端幂等**：请求头 `Idempotency-Key: base64(条码文本)`。文本可能含 GS1 控制字符，必须编码后入头；客户端重试与服务端去重都使用它。
- **响应展示**：回包 `message` 截断 50 字，由 sherpa-onnx 离线 TTS（VITS 中文模型）合成、rodio 播放。独立线程串行播报，`voiceEnabled=false` 可关闭。
- **终态播报**：成功播回包 `message`，幂等命中播 `uploadedMessage`，终态失败播 `uploadFailedMessage`，重试耗尽转死信播 `uploadDeadMessage`；中间重试不播报。
- **提示信息**：`data`（`Record<string,string[]>`）各数组按 key 顺序收集为 tips，最多 5 条，显示在监听面板。
- **地址热更新**：监听面板的「上传地址」保存后立即生效，无需重启；已入队任务发往新地址。其他高级项只手改 `config.json`，重启生效，绝不回前端、不进日志。
- **统计**：已上报 / 失败 / 跳过 / 积压 / 死信并入 `get_workbench_status` 的 `upload` 字段，随状态轮询刷新。

### 设备加签鉴权

设备加签把上传请求绑定到具体机器，避免静态 Bearer Token 被复制后跨设备复用。启用流程：

1. 打开「上传设置」，复制**本机机器码**（`get_device_auth_info` 命令，格式 `XXXX-XXXX-XXXX-XXXX`）。Windows 取 SMBIOS UUID（`Win32_ComputerSystemProduct.UUID`）与系统盘卷序列号（`Win32_LogicalDisk` C: 的 `VolumeSerialNumber`），拼接后做 SHA-256 取前 8 字节；Linux 取 `/sys/class/dmi/id/product_uuid` + `/etc/machine-id`，macOS 取 `IOPlatformUUID`。结果缓存到 `app 配置目录/device_id`，只保存哈希值，不含硬件标识明文。机器码仅作设备身份，不是密钥。
2. 管理员在服务端按机器码登记，下发该机专属 `deviceSecret`。
3. 把 `deviceSecret` 写入 `config.json` 的 `uploadDeviceSecret` 并重启。弹窗会显示「设备加签已启用」或「已写入 · 重启后启用」。

启用后每次 POST 携带 `X-Device-Id`（机器码）、`X-Timestamp`（Unix 毫秒）、`X-Nonce`（单请求唯一串）和 `X-Signature`（64 位小写十六进制）。签名对象为实际发送的 body 字节，规范串按 `\n` 分隔：

```text
POST
<path+query>
<timestamp>
<nonce>
<Idempotency-Key>
<sha256_hex(rawBody)>
```

签名即 `HMAC-SHA256(deviceSecret, 规范串)`。服务端按 `X-Device-Id` 取出登记的 `deviceSecret` 验签，并校验设备白名单、±5 分钟时间窗和 nonce 去重。规范串绑定 `path+query`、幂等键与 body 哈希，防止篡改；401/403 判终态失败，不重试。

Python 标准库验签示例（`raw_body` 必须是请求原始字节，不能把 JSON 反序列化后再序列化）：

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

Node.js / Express 示例（需先挂 `express.raw({ type: "application/json" })`，再取 `req.body`）：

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

注意：

- `path+query` 取客户端请求的原始路径。FastAPI 可用 `request.url.path + ("?" + request.url.query if request.url.query else "")`；Express 用 `req.originalUrl`。反向代理改写路径时，需按客户端可见路径对齐。
- 比较签名使用常量时间函数；nonce 只在验签通过后写入。
- `uploadDeviceSecret` 留空时使用 `Authorization: Bearer <uploadToken>`。两者可同时配置（Bearer 做静态粗筛、签名做设备绑定）；完成设备登记后建议清空 `uploadToken`，减少共享密钥泄露面。
- 两个密钥只手改 `config.json`，绝不回前端、不进日志。

## 配置

配置持久化在应用配置目录下的 `config.json`。从旧版本升级时，首次启动会把旧配置目录整体迁移到新应用标识目录，包含 `config.json`、`device_id` 和 `uploads.sqlite3`；新目录已存在时不覆盖，已有录像不会移动。

| 字段 | 默认值 | 说明 |
| --- | --- | --- |
| `modelPath` | `models/barcode-yolo-1280.onnx` | 模型路径；相对路径依次从项目根、`models/`、`src-tauri` 查找，找不到时交给 ultralytics-inference 按官方模型名处理 |
| `confidence` | — | 检测置信度阈值 |
| `iou` | — | NMS IoU 阈值 |
| `rtspUrls` | `{}` | 按 `channelId` 保存各通道网络流地址；旧 `rtspUrl` 自动迁移到 `a` |
| `rtspTransports` | `{}` | 按 `channelId` 保存 RTSP 传输方式（`tcp` / `udp` / `udp_multicast`），缺省 `tcp` |
| `recorderIds` | `["b"]` | 持久化录制源 ID 列表；显式空数组表示不配置录制源 |
| `previewWidth` | `1280` | MJPEG 预览宽度，`0` 为原图直出；启动时读取一次，改后重启生效 |
| `uploadUrl` | 空 | 上传地址，前端「上传地址」输入框回写；空 = 关闭上传，只接受 HTTP/HTTPS |
| `uploadTimeoutMs` | `5000` | 单次 POST 超时 |
| `uploadMaxAttempts` | `3` | 最大投递次数（含首次），耗尽转死信 |
| `uploadRetryBaseMs` | `1000` | 指数退避基数 |
| `uploadRetryMaxMs` | `60000` | 退避上限 |
| `uploadQueueCapacity` | `256` | 内存事件队列容量 |
| `uploadToken` | 空 | Bearer Token（兼容模式）；可与 `uploadDeviceSecret` 并存，完成设备登记后建议清空；只手改此文件，不回前端、不进日志 |
| `uploadDeviceSecret` | 空 | 服务端按机器码下发的设备签名密钥；非空启用 HMAC-SHA256 请求加签，重启生效 |
| `uploadedMessage` | `已上传` | 幂等命中时的播报文案（≤50 字） |
| `uploadFailedMessage` | `上传失败` | 上传终态失败（4xx、直投失败）时的播报文案（≤50 字） |
| `uploadDeadMessage` | `上传失败，已转死信` | 重试耗尽转死信时的播报文案（≤50 字） |
| `uploadDbFailOpen` | `true` | DB 写失败时是否仍照常 POST；`false` 则暂停消费等 DB 恢复 |
| `voiceEnabled` | `true` | TTS 播报开关 |
| `ttsModelDir` | `models/sherpa-onnx-vits-zh-ll` | sherpa-onnx 中文 VITS 模型目录，需含 `model.onnx` / `tokens.txt` / `lexicon.txt` / `dict`；留空使用默认目录 |
| `ttsSid` | `0` | sherpa-onnx 说话人 ID |
| `ttsSpeed` | `1.0` | 语速，收敛到 `[0.5, 2.0]` |

监听参数（模型路径、置信度、IoU）与上传高级项只读取此文件，前端不展示、不传参，改完重启生效；`uploadUrl` 例外，保存即热更新。非法数值会在启动时回退默认值并回写。机器码另缓存于同目录的 `device_id`，删除后按硬件重新派生，结果不变。

## 运行日志

Rust 日志统一使用 `tracing`，同时输出到控制台和文件。文件位于应用日志目录（Windows 通常为 `%APPDATA%/com.luffy.scan-station/logs`），按 `scan-station-YYYY-MM-DD-NNN.log` 命名；每天自动切换日期，单文件达到 10 MiB 后递增序号，应用重启也会新建序号，避免多进程追加同一文件。

顶栏「运行日志」抽屉通过 `get_logs(after)` 增量读取当前进程内存缓存，显示毫秒时间、级别、模块和消息；最多缓存 500 条，打开时每秒刷新，关闭时停止轮询。历史文件只落盘，不由前端直接读取。

## 构建与发布

### Windows MSI

```powershell
pnpm tauri build
```

`bundle.targets` 固定为 `msi`。安装界面使用自定义 WiX 模板 `src-tauri/wix/main.wxs`，配 `wix/images/banner.bmp` 和 `dialog.bmp`；语言为 `zh-CN`，可执行文件名为中文「视觉检测工作台.exe」，安装目录固定英文 `Scan Station`，避免路径中的中文引起运行库兼容问题。

安装流程包含「选择附加任务」页：**桌面快捷方式**与**登录后开机自启**（HKCU `Run` 键）由用户勾选，默认全选；静默/被动安装按默认全装，卸载时自动移除。完成页保留启动应用复选框。升级码固定，升级安装不会重复创建条目。

主动完整卸载时提供「卸载选项」页，可分别勾选删除当前用户的资源缓存（`%LOCALAPPDATA%/com.luffy.scan-station`）或用户配置与上传历史（`%APPDATA%/com.luffy.scan-station`），**默认均保留**。录像目录及其他 Windows 用户的数据不受影响；升级卸载不显示该页也不清理。静默卸载默认保留，可用 `msiexec /x {产品代码} REMOVE_RESOURCES=1 REMOVE_USER_CONFIG=1` 显式开启。

Windows 资源映射：

- `models/barcode-yolo-1280.onnx` → 安装目录下的 `models/`。
- `models/sherpa-onnx-vits-zh-ll/` → 安装目录下的同名模型目录。
- `.vendor/ffmpeg/bin` 下 7 个运行库 DLL → 与 exe 同级；`build.rs` 对它们加 `/DELAYLOAD`，首次调用时才加载。

### Linux DEB / AppImage

```bash
pnpm tauri build
```

Linux 打包目标为 DEB 与 AppImage。deb 安装后如需登录自启，可使用项目提供的 user service 模板：

```bash
cp scripts/scan-station.service ~/.config/systemd/user/
# 按实际安装路径修改 ExecStart（AppImage 场景尤其要改）
systemctl --user daemon-reload
systemctl --user enable --now scan-station.service
```

这里使用 user service 而非 system service，因为摄像头与音频设备依赖用户图形会话。

### GitHub Release 发布

[release-please.yml](./.github/workflows/release-please.yml) 将版本管理与安装包构建合并在同一工作流中，仅支持在 **Actions → Version and Release → Run workflow** 中针对 `main` 手动触发。后续发版统一走 release-please，不再手动修改版本号或推送 `v*` 标签。手动运行后，release-please 根据 Conventional Commits 创建或更新发版 PR；合并发版 PR 后再次手动运行，才会创建标签和 GitHub Release，并触发 Windows 与 Ubuntu 24.04 并行构建，分别上传 MSI、DEB 和 AppImage。带连字符的版本标签（如 `v0.2.0-rc.1`）会标记为预发布。

日常提交使用 `fix:` 表示补丁版本、`feat:` 表示次版本；`docs:`、`ci:`、`chore:` 等提交通常不单独触发发版。当前版本低于 1.0.0，配置已让 `feat!:` 等破坏性变更只提升次版本。发布操作如下：

1. 将功能或修复提交合并到 `main`。
2. 手动运行 **Version and Release** 工作流，创建或更新发版 PR。
3. 检查发版 PR 中的版本号和 `CHANGELOG.md`，然后合并。
4. 再次手动运行 **Version and Release** 工作流，创建 `vX.Y.Z` 标签与 Release，然后构建并上传安装包。

#### `main` 受保护时触发补丁发版

如果没有新的代码修复，但需要触发一个补丁版本（例如从 `0.2.3` 发布 `0.2.4`），不要直接向受保护的 `main` 推送空提交，而是通过 PR 合并：

```bash
git switch main
git pull origin main

git switch -c ci/release-0.2.4
git commit --allow-empty -m "fix: 发布 0.2.4 补丁版本"
git push -u origin ci/release-0.2.4

gh pr create --base main --fill
```

检查通过后，在 GitHub 选择 **Create a merge commit** 普通合并。空提交没有文件差异，避免使用 **Squash** 或 **Rebase** 合并，以防提交被丢弃后 release-please 无法识别 `fix:`。合并后按上述步骤手动运行工作流，release-please 会生成或更新 `0.2.4` 发版 PR。

[release-please-config.json](./release-please-config.json) 负责同步 `package.json`、`src-tauri/Cargo.toml`、`src-tauri/Cargo.lock` 和 `src-tauri/tauri.conf.json` 中的版本；[.release-please-manifest.json](./.release-please-manifest.json) 记录当前已发布版本。仓库需要在 **Settings → Actions → General** 中允许 GitHub Actions 创建和批准拉取请求。

模型当前不入库，需要先把所需文件打成 `.tar.gz` 归档：

```bash
tar -czf models.tar.gz \
  models/barcode-yolo-1280.onnx \
  models/sherpa-onnx-vits-zh-ll
```

将归档上传到构建环境无需额外认证即可访问的 HTTPS 地址，然后在仓库 **Settings → Secrets and variables → Actions** 中配置：

- `MODELS_ARCHIVE_URL`：归档的完整 HTTPS 下载地址。
- `MODELS_ARCHIVE_SHA256`（可选）：归档的 SHA-256，用于校验下载内容。

归档根目录可以是 `models/`，也可以直接包含 `barcode-yolo-1280.onnx` 和 `sherpa-onnx-vits-zh-ll/`。若以后把这两个模型纳入版本控制，工作流会直接使用仓库文件并跳过下载。

已构建的安装包可从 [GitHub Releases](https://github.com/luffyzhao/scan-station/releases) 下载。

## Tauri API

| Command | 说明 |
| --- | --- |
| `initialize` | 执行四步启动自检，返回告警与缓存快照 |
| `is_initialized` | 查询自检是否完成 |
| `get_initial_snapshot` | 取回自检阶段缓存的配置与设备列表 |
| `save_rtsp_url(channelId,url,transport?)` | 回写指定通道网络流地址；`transport` 存在时同步写入 `rtspTransports` |
| `finish_initialization` | 解除初始化门闩；失败后「跳过检查」也走这里 |
| `restart_app` | 重启应用 |
| `list_cameras` | 枚举设备和支持的格式 |
| `get_preview_stream_url(channelId)` | 返回该通道的独立 MJPEG 流地址 |
| `open_camera(channelId,request)` | 打开指定通道，请求含 `source/width/height/fps` |
| `close_camera(channelId)` | 只关闭指定通道；录制中先收尾，再释放设备与线程 |
| `add_recorder` | 分配并注册下一个录制通道，持久化到 `recorderIds` |
| `remove_recorder(channelId)` | 收尾并关闭指定录制源，注销预览与状态通道 |
| `start_recording(channelId)` | 在 recorder 通道开始 fMP4 分段录制；monitor 角色会被拒绝 |
| `stop_recording(channelId)` | 完成封装并返回录制目录、段数、帧数、丢帧数和时长 |
| `get_workbench_status` | 一次返回 `channels[]` 与全局 `upload` 聚合快照 |
| `start_monitoring(channelId)` | 在 monitor 通道按 `config.json` 启动监听；recorder 角色会被拒绝 |
| `stop_monitoring(channelId)` | 停止指定监听通道并清空检测框 |
| `get_logs(after)` | 增量读取当前进程 tracing 日志，缓存环绕时返回 `reset` |
| `save_upload_url(url)` | 校验并回写上传地址，热更新 worker；返回脱敏后的配置快照 |
| `replay_dead_uploads` | 手动重放死信任务，控制消息发给 upload-worker 串行执行 |
| `get_device_auth_info` | 返回本机机器码及设备加签启用状态，不返回密钥 |

事件：

- `init-progress`：`step/total/label/status/detail`，status 取 `running/done/warn/error`。
- `init-finished`：初始化完成。
- `camera-preview`：`channelId/width/height/capturedAtMs`；图像本体走对应通道的 MJPEG 流。
- `camera-connection`：`channelId/disconnected/lastError`，断连与恢复首帧即时推送。
- `camera-detections`：A 的检测框数组。

## 开发与验证

```bash
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
pnpm build
```

CI 在 Windows 与 Ubuntu 24.04 上运行 Rust 测试，并执行前端类型检查与构建，详见 [pr-tests.yml](./.github/workflows/pr-tests.yml)。

单元测试不依赖真实摄像头或条码模型；合成录像测试会实际调用 ffmpeg-next 生成 fMP4，另覆盖通道注册、角色限制、本机设备占用和多路 MJPEG 帧隔离。

建议手动验收：

1. 打开 A 与至少两路录制源，确认各路预览持续更新且时间戳不串。
2. 同时启动 A 监听与多路录制，分别停止、关闭或移除其中一路，确认其他通道不受影响。
3. 录制 5–10 秒后停止或直接关闭录制源，打开目录确认时长、分段与画面，且录像不含检测框。
4. 打开运行日志抽屉，确认级别统计和增量刷新。
5. 发布前分别构建 MSI、DEB / AppImage 做安装回归。

## 当前限制

- 录制源仅保存 ID 列表、网络流地址与 RTSP 传输方式；本机设备编号和采集参数仅保留在当前会话草稿中。
- 仅录制视频，不包含音频。
- 条码监听只解一维码，不识别二维码。
- 动态链接 GPL 构建的 FFmpeg，分发时需遵守对应许可证。
- 从设备真实格式中选择最接近请求的配置；同等条件下优先 MJPEG，再由 nokhwa 解码为 RGB24。

## 开源许可证

本项目自身代码采用 [MIT](./LICENSE) 协议。第三方依赖各有自己的许可证，不因本项目采用 MIT 而改变：

- `ultralytics-inference` 为 AGPL-3.0，商业部署需评估开源义务或取得 Ultralytics 商业许可。
- FFmpeg / libx264 为 GPL 构建，动态库随包分发时需附带对应许可证文件。
- sherpa-onnx 引擎为 Apache-2.0，但模型权重有各自许可证（部分中文模型为 CC-BY-NC，禁止商用），商用前需核对所用模型的 LICENSE。
