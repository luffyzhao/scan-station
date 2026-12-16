# Luffy Workstation

Vue 3 + TypeScript + Tauri 2 桌面应用。本机摄像头或 RTSP 网络摄像头做实时预览与 H.264/MP4 录制，独立 YOLO 线程定位条码，zedbar 只解一维码。Track 管存在与位置，解码只更新内容与 ROI：成功后用 zedbar bounds 收紧，失败只放大 ROI 或请求重定位，不删 Track。

## 摄像头链路

![摄像头采集与分发链路](./docs/camera-pipeline.svg)

采集回调只做 `try_send`，不解码：回调跑在设备采集线程上，NV12/YUYV → RGB24 是毫秒级 CPU 活，放进去会拖慢取帧并导致设备侧丢帧。解码收敛在 worker 一处，一帧只解一次，再以 `Arc<[u8]>` 共享给三条链路；复用的 RGB 缓冲也只由 worker 独占，零分配。这样下游不必区分信号源——RTSP 帧已在读取线程解好，worker 直接透传。

三条下游各自独立线程、各自背压：预览约 5 fps 发布到帧槽（本地 `127.0.0.1` 随机端口的 MJPEG HTTP 流，前端 `<img>` 直连，缩放与 JPEG 编码在每个客户端自己的推送线程里完成，无人连接时不编码，`camera-preview` 事件只传尺寸/时间戳元数据）；录制走常驻 `video-encoder`，队列满说明编码跟不上，计为丢弃；YOLO 队列容量为 1，推理没取走上帧就丢本次采样，配合门控触发。检测框由 `camera-detections` 事件交给前端 SVG 叠加，预览流本身始终是纯画面，MP4 也不写入检测框。

RTSP 地址固定用 `rtsp_transport=tcp` 打开，读取线程带 interrupt callback 可立即打断，断线按 1→8 秒退避重连。分辨率取自码流，界面上的"录制帧率基准"只决定 MP4 时间戳。

后端位于 `src-tauri/src`：

- `commands/`：Tauri command 薄适配层。
- `services/`：业务编排——`camera_session`（单信号源状态机）、`preview_stream`（MJPEG）、`recorder`、`bootstrap`（启动自检）、`monitor_worker` / `inference` / `roi_decoder` / `track_manager` / `yolo_scheduler` 等监听子系统。
- `data/`：设备枚举、配置与 DTO、RTSP 读取、模型池、编码器、帧与状态访问。
- `core/`：Track 跟踪、ROI 纠偏与旋转等纯算法。

## 条码监听

模型放到 `models/barcode-yolo.onnx`。可用 [Ultralytics Platform](https://platform.ultralytics.com/) 训练并导出目标检测 ONNX：

```bash
yolo export model=your-barcode-model.pt format=onnx
```

推理用 `ultralytics-inference`（编译期启用 `cuda` feature）：有 NVIDIA GPU 时自动走 CUDA，否则 CPU。模型在启动自检阶段预热一次并常驻缓存，监听线程直接复用。识别区固定居中，任一维超过 640 像素才裁剪（如 1920×1080 → 居中 640×640），不需要额外配置。

YOLO 采用门控触发：时间冷却 + 空检出退避 + 场景变化打断 + 推理预算保护，不是固定每 N 帧全图推理。页面展示检测框、类别、置信度、坐标和耗时。

解码器只启用一维码制（EAN-13/8、I25、DataBar/Expanded、Codabar、Code39/93/128），QR / SQCode 关闭。静区按左右横向留白处理。每个 Track 独立解码：

- 冷启动没有 bounds：YOLO bbox 每边外扩 15%
- 解出一次：`zedbar` 回传的 bounds 写入 `tight_bounds`，之后 ROI 用 `tight_bounds + 横向 10% 静区 + 纵向 4%`
- 失败：ROI 先放大到每边 30%，再回到冷启动；连续 2 次失败只请求 YOLO 重定位
- 一维码只横向自适应放大（1×/2×/4×，目标宽度 120px），糊帧跳过放大重试

Track 的建/删只看 YOLO 关联：连续 3 次未命中或连续 3 次越出识别区才删除；解码失败只标记 `stale` 并保留旧文本，不删 Track。去重按 `Track id + 文本 + 格式`，1 秒内重复不上报。监听与录制互不影响，可独立启停，也支持对单张图片扫码（`scan_image`）。

`ultralytics-inference` 使用 AGPL-3.0，商业部署需要评估开源义务或取得 Ultralytics 商业许可。

## 配置

配置持久化在应用配置目录下的 `config.json`：

| 字段             | 默认                         | 说明                                                                             |
| -------------- | -------------------------- | ------------------------------------------------------------------------------ |
| `modelPath`    | `models/barcode-yolo.onnx` | 模型路径；相对路径依次从项目根、`models/`、`src-tauri` 查找，找不到时交给 ultralytics-inference 按官方模型名处理 |
| `confidence`   | —                          | 检测置信度阈值                                                                        |
| `iou`          | —                          | NMS IoU 阈值                                                                     |
| `rtspUrl`      | 空                          | RTSP 地址，前端唯一回写字段                                                               |
| `previewWidth` | `1280`                     | MJPEG 预览宽度，`0` 为原图直出；启动时读取一次，改后重启生效                                            |

监听参数（模型路径/置信度/IoU）只认这个文件，前端不展示、不传参，改完重启生效。非法数值会在启动时回退默认值并回写。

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

## 启动与初始化窗口

应用先显示无边框初始化窗口（`splash`），主窗口（`main`）保持隐藏。自检分四步，通过 `init-progress` 事件推送进度：

1. 环境与依赖：创建并检查录像目录可写，检测 FFmpeg 运行库（缺失只告警）。
2. 资源预热：探测可用的 H.264 编码器，加载并常驻条码模型。
3. 配置恢复：读取 `config.json`，非法数值回退默认值后回写。
4. 设备枚举：提前枚举本机摄像头并缓存，主窗口装载时复用。

自检失败会停在初始化窗口并显示错误，可重试或跳过进入主窗口；模型/设备缺失只告警，不阻塞启动。完成后关闭初始化窗口、显示并聚焦主窗口，初始化阶段会展示 AGPL-3.0 / GPL 依赖许可提示。

启动命令：

```powershell
pnpm install
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
pnpm tauri dev
```

页面支持刷新设备、选择采集格式、打开预览、开始/停止录制和打开生成的 MP4。默认采集参数 `640x480 @ 30 FPS`，实际以摄像头返回格式为准，同等条件下优先 MJPEG 再由 nokhwa 解码为 RGB24。

录像默认写入：

```text
视频/LuffyWorkstation/recordings/recording-<时间戳>.mp4
```

必须正常点击"停止录制"让编码器 drain 剩余 packet 并写完 MP4 trailer；强杀进程可能留下不可播放的文件。

## 打包（Windows MSI）

```powershell
pnpm tauri build
```

`bundle.targets` 固定为 `msi`。安装界面使用自定义 WiX 模板 `src-tauri/wix/main.wxs`，配 `wix/images/banner.bmp` 和 `dialog.bmp`；语言 `zh-CN`，产品名与可执行文件名均为中文「视觉检测工作台」，该名称会出现在安装目录、桌面快捷方式、开始菜单和注册表项；图标取 `bundle.icon` 中的 `icon.ico`。升级码固定，升级安装不会重复创建条目。

`bundle.resources` 映射：

- `models/barcode-yolo.onnx` → 安装目录下的 `models/`
- `.vendor/ffmpeg/bin` 下 7 个运行库 DLL → 与 exe 同级；`build.rs` 对它们加 `/DELAYLOAD`，进程启动时不做解析，首次调用才加载

## Tauri API

| Command                  | 说明                                                   |
| ------------------------ | ---------------------------------------------------- |
| `initialize`             | 执行四步启动自检，返回告警与缓存快照                                   |
| `is_initialized`         | 查询自检是否完成                                             |
| `get_initial_snapshot`   | 取回自检阶段缓存的配置与设备列表                                     |
| `save_rtsp_url`          | 回写 RTSP 地址到 config.json                              |
| `finish_initialization`  | 关闭初始化窗口、显示主窗口                                        |
| `restart_app`            | 重启应用                                                 |
| `list_cameras`           | 枚举设备和支持的格式                                           |
| `get_preview_stream_url` | 返回 MJPEG 流地址，前端 `<img>` 直连                           |
| `open_camera(request)`   | 打开设备，参数 `index/width/height/fps`                     |
| `close_camera`           | 停止必要录制并释放设备、线程和编码上下文                                 |
| `start_recording`        | 在当前预览上开始 MP4 录制                                      |
| `stop_recording`         | 完成封装并返回路径、帧数、丢帧数和时长                                  |
| `get_camera_status`      | 查询 `idle/capturing/recording/stopping/error` 状态及检测快照 |
| `start_monitoring`       | 按 config.json 参数启动条码监听                               |
| `stop_monitoring`        | 停止监听并清空检测框                                           |
| `scan_image(image)`      | 对单张图片做条码识别                                           |

事件：`init-progress`（`step/total/label/status/detail`，status 取 `running/done/warn/error`）、`init-finished`、`camera-preview`（`width/height/capturedAtMs` 等元数据，图像本体走 MJPEG 流）。

## 验证

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
pnpm build
```

单元测试不依赖真实摄像头或条码模型；合成录像测试会实际调用 ffmpeg-next 生成 MP4 并校验 H.264 流与分辨率。手动验收：启动后确认预览持续更新；录制 5–10 秒并正常停止，打开 MP4 确认时长和画面，同时观察编码帧数与丢帧统计；启动监听后确认检测框与列表一致、停止后清空，且录像画面不含检测框；最后打一次 MSI，确认安装目录名、快捷方式名称、图标与 FFmpeg DLL 均正确。

## 当前限制

- 仅支持一个活动摄像头和一个条码推理 worker，仅录制视频，不包含音频。
- 条码监听只解一维码，不识别二维码。
- 动态链接 FFmpeg（GPL 构建），DLL 随 MSI 安装，分发时需附带对应许可证文件。
- 从设备真实格式中选择最接近请求的配置，同等条件下优先 MJPEG，再由 nokhwa 解码为 RGB24。
