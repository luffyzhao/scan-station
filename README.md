# Luffy Workstation

Vue 3 + TypeScript + Tauri 2 桌面应用。摄像头链路基于 nokhwa + FFmpeg 做预览与 H.264/MP4 录制，信号源可以是本机采集设备，也可以是局域网 RTSP 摄像头（ffmpeg-next 拉流，强制 TCP）；条码监听跑独立 YOLO 线程定位目标，zedbar 只解一维码。Track 管存在与位置，解码只更新内容与 ROI：成功后用 zedbar bounds 收紧，失败只放大 ROI 或请求重定位，不删 Track。

## 摄像头架构

```text
nokhwa CallbackCamera          camera/network.rs RTSP reader
        │ 原始 Buffer              │ H.264 → RGB24（TCP 拉流）
        └──────────┬────────────────┘
                   ▼  有界队列，满时丢帧并计数
          camera-pipeline worker
                ├─ RGB24 ─ 限频 JPEG ─ Tauri camera-preview event ─ Vue <img>
                └─ RGB24 ─ ffmpeg-next swscale(yuv420p) ─ libx264 ─ MP4 mux
```

后端位于 `src-tauri/src`：

- `camera/device.rs`：设备枚举、格式查询和采集格式选择。
- `camera/network.rs`：RTSP 读取线程，TCP 传输、首帧探测分辨率、断线重连与可中断关闭。
- `camera/session.rs`：单信号源状态机、背压、预览、录制控制及资源回收。
- `camera/types.rs`：前后端 DTO 与 `CameraSource`。
- `video/encoder.rs`：进程内 ffmpeg-next 编码器，负责 RGB24→YUV420P、libx264、时间戳和 MP4 trailer。
- `commands.rs`：Tauri command 薄适配层。

采集回调不执行图像处理。原始帧队列容量为 4，编码或解码跟不上时会丢帧并计数，避免内存持续增长。预览默认限制为约 8 FPS，不影响录制帧率。

RTSP 源在读取线程内完成 H.264 解码与 RGB24 转换，worker 拿到的已是像素数据，因此预览、监听、录制三条下游路径与本机设备完全一致。地址固定用 `rtsp_transport=tcp` 打开（部分 IP 摄像头只接受 interleaved 传输），读取线程带 interrupt callback 可被立即打断，断线后按 1→8 秒退避重连。分辨率取自码流，界面里的“录制帧率基准”只决定 MP4 时间戳。

## 条码监听

监听使用 `ultralytics-inference` 和独立 YOLO 推理线程。将条码检测模型放到 `models/barcode-yolo.onnx`，也可以在页面中修改路径。相对路径会从项目根目录、`models`、`src-tauri` 查找，自定义模型建议使用完整路径。模型训练与导出可使用 [Ultralytics Platform](https://platform.ultralytics.com/)，模型需要是 Ultralytics 导出的目标检测 ONNX：

```bash
yolo export model=your-barcode-model.pt format=onnx
```

YOLO 采用门控触发：时间冷却 + 空检出退避 + 场景变化打断 + 推理预算保护，不是固定每 N 帧全图推理。配置 `scan_window` 时只裁剪子窗口送入 YOLO，再映射回原图坐标。预览 JPEG 叠加最近一次检测的 box，页面同时展示处理模式、类别、置信度、坐标和耗时；MP4 始终写入未叠加 box 的原始画面。

解码器只启用一维码制（EAN-13/8、I25、DataBar/Expanded、Codabar、Code39/93/128），QR / SQCode 关闭。每个 Track 独立解码：

- 冷启动没有 bounds：YOLO bbox 每边外扩 15%
- 解出一次：`zedbar` 回传的 bounds 写入 `tight_bounds`；之后 ROI 用 `tight_bounds + 横向 10% 静区 + 纵向 4%`
- 失败：ROI 先放大到每边 30%，再回到冷启动；连续 2 次失败只请求 YOLO 重定位
- 一维码只横向自适应放大（1×/2×/4×，目标宽度 120px），糊帧跳过放大重试

Track 的建/删只看 YOLO 关联：连续 3 次未命中或连续 3 次越出 `scan_window` 才删除；解码失败只标记 `stale` 并保留旧文本，不删 Track。去重按 `Track id + 文本 + 格式`，1 秒内重复不重复上报。

监听和录制互不影响，可以独立启停。首版使用 CPU 推理，不启用 CUDA/DirectML。`ultralytics-inference` 使用 AGPL-3.0，商业部署需要评估其开源义务或取得 Ultralytics 商业许可。

## 环境要求

- Rust 稳定版、Node.js、pnpm。
- Tauri 2 所需系统依赖（Windows 使用 WebView2 和 MSVC 构建工具）。
- Windows 首次构建由项目脚本准备 FFmpeg 8.0 GPL shared 和 libclang，不需要全局安装 FFmpeg。

执行依赖初始化：

```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
```

`setup-rust.ps1` 检测并安装 Rustup（stable 工具链）和 Visual Studio 2022 Build Tools 的 C++ 工作负载；已安装时会跳过。Build Tools 下载量数 GB，首次运行耗时较长。

脚本将依赖放入 `.vendor`，生成本机 `.cargo/config.toml`。它优先使用现有 LLVM/libclang；没有时使用项目内 wheel 中的 libclang。FFmpeg 和 libx264 为 GPL 构建，分发时需要同时遵守对应许可证。

Windows 构建脚本会把所需 FFmpeg DLL 复制到 target 目录，开发和测试无需修改全局 PATH。`src-tauri/Cargo.toml` 中的 build-override 优化用于避免 Windows bindgen 未优化构建脚本的栈溢出。

## 启动与初始化窗口

应用先显示无边框初始化窗口（`splash`），主窗口（`main`）保持隐藏。自检分四步并通过 `init-progress` 事件推送进度：

1. 环境与依赖：创建并检查录像目录可写，检测 FFmpeg 运行库（缺失只告警，RTSP 预览仍可用）。
2. 资源预热：探测本机可用的 H.264 编码器，按保存的置信度/IoU 加载一次 `barcode-yolo.onnx` 做可加载性校验后立即释放（模型不常驻，避免与监听线程争抢）。
3. 配置恢复：读取应用配置目录下的 `config.json`，非法数值回退默认值后回写。
4. 设备枚举：提前枚举本机摄像头并缓存，主窗口装载时直接复用，不再重复调用 `list_cameras`。

自检失败会停在初始化窗口并显示错误，可重试或跳过检查进入主窗口；模型/设备缺失只告警，不阻塞启动。自检完成后关闭初始化窗口、显示并聚焦主窗口。初始化阶段还会展示 AGPL-3.0 / GPL 依赖许可提示。

启动命令：

```powershell
pnpm install
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
pnpm tauri dev
```

页面支持刷新设备、选择采集格式、打开预览、开始/停止录制和打开生成的 MP4。默认采集参数为 `640x480 @ 30 FPS`，实际参数以摄像头返回格式为准。

录像默认写入当前用户的：

```text
视频/LuffyWorkstation/recordings/recording-<时间戳>.mp4
```

录制结束时必须正常点击“停止录制”，让编码器 drain 剩余 packet 并写完 MP4 trailer；异常强制结束应用可能留下不可播放的文件。

## Tauri API

| Command | 说明 |
| --- | --- |
| `initialize` | 执行四步启动自检，返回告警与缓存快照 |
| `is_initialized` | 查询自检是否完成 |
| `get_initial_snapshot` | 取回自检阶段缓存的配置与设备列表 |
| `save_config(modelPath/confidence/iou/rtspUrl)` | 参数变更后回写配置 |
| `finish_initialization` | 关闭初始化窗口、显示主窗口 |
| `restart_app` | 重启应用 |
| `list_cameras` | 枚举设备和支持的格式 |
| `open_camera(request)` | 打开指定设备，参数为 `index/width/height/fps` |
| `close_camera` | 停止必要录制并释放设备、线程和 FFmpeg 上下文 |
| `start_recording` | 在当前预览上开始 MP4 录制 |
| `stop_recording` | 完成封装并返回路径、帧数、丢帧数和时长 |
| `start_monitoring(request)` | 按 `modelPath/confidence/iou` 启动条码监听 |
| `stop_monitoring` | 停止监听并清空检测框 |
| `get_camera_status` | 查询 `idle/capturing/recording/stopping/error` 状态及 `monitor` 检测快照 |

启动事件为 `init-progress`（`step/total/label/status/detail`，status 取 `running/done/warn/error`）和 `init-finished`；预览事件为 `camera-preview`，载荷包含 `jpegBase64/width/height/capturedAtMs`。

## 验证

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
pnpm build
```

单元测试不依赖真实摄像头或条码模型；其中合成录像测试会实际调用 ffmpeg-next 生成 MP4，再打开文件验证 H.264 流和分辨率。手动验收：启动应用，确认预览持续更新；录制 5–10 秒并正常停止；用播放器打开 MP4，确认时长和画面正常，同时观察页面编码帧数与丢帧统计。启动条码监听后，确认预览 box 与检测列表、停止后清空，以及录像画面不包含 box。

## 当前限制

- 仅支持一个活动摄像头和一个条码推理 worker，仅录制视频，不包含音频。
- 使用进程内 `ffmpeg-next` 和动态链接 FFmpeg，发布安装包时需要同时部署 FFmpeg DLL 及许可证文件。
- 从设备真实格式中选择最接近请求的配置，同等条件下优先 MJPEG，再由 nokhwa 解码为 RGB24。
