# Luffy Workstation

Vue 3 + TypeScript + Tauri 2 桌面应用。本机摄像头或 RTSP 网络摄像头做实时预览与 H.264/fMP4 分段录制，独立 YOLO 线程定位条码，zedbar 只解一维码。Track 管存在与位置，解码只更新内容与 ROI：成功后用 zedbar bounds 收紧，失败只放大 ROI 或请求重定位，不删 Track。

## 界面截图

| 主界面 | 检测记录 |
| --- | --- |
| ![主界面：预览 + 识别区 + 检测框叠加，左上监听 HUD、右上上传链路状态](./static/screenshots/main-live.png) | ![监听运行中，右侧检测记录抽屉按上报状态列出条码](./static/screenshots/monitor-records.png) |

| 信号源 | 上传设置 |
| --- | --- |
| ![信号源配置：本机设备 / 网络 RTSP，采集格式与手动参数](./static/screenshots/modal-source.png) | ![上传设置：地址热更新与实时统计（已上报/失败/跳过/积压/死信）](./static/screenshots/modal-upload.png) |

## 摄像头链路

![摄像头采集与分发链路](./static/camera-pipeline.svg)

采集回调只做 `try_send`，不解码：回调跑在设备采集线程上，NV12/YUYV → RGB24 是毫秒级 CPU 活，放进去会拖慢取帧并导致设备侧丢帧。解码收敛在 worker 一处，一帧只解一次，再以 `Arc<[u8]>` 共享给三条链路；复用的 RGB 缓冲也只由 worker 独占，零分配。这样下游不必区分信号源——RTSP 帧已在读取线程解好，worker 直接透传。

三条下游各自独立线程、各自背压：预览约 5 fps 发布到帧槽（本地 `127.0.0.1` 随机端口的 MJPEG HTTP 流，前端 `<img>` 直连，缩放与 JPEG 编码在每个客户端自己的推送线程里完成，无人连接时不编码，`camera-preview` 事件只传尺寸/时间戳元数据）；录制走常驻 `video-encoder`，队列满说明编码跟不上，计为丢弃；YOLO 队列容量为 1，推理没取走上帧就丢本次采样，配合门控触发。检测框由 `camera-detections` 事件交给前端 SVG 叠加，预览流本身始终是纯画面，MP4 也不写入检测框。

RTSP 地址固定用 `rtsp_transport=tcp` 打开，读取线程带 interrupt callback 可立即打断，断线按 1→8 秒退避重连。分辨率取自码流，界面上的"录制帧率基准"只决定编码器的帧率参数，录像时间戳使用实际采集时刻。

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
- **响应展示**：回包 `message` 截断 50 字用 sherpa-onnx 离线 TTS 播报（VITS 中文模型，rodio 输出，独立线程，`voiceEnabled=false` 关闭）；`data`（`Record<string,string[]>`）各数组按 key 顺序收集为 tips（最多 5 条）显示在监听面板。
- **上传地址热更新**：监听面板的「上传地址」保存后立即生效，无需重启；已入队任务发往新地址。其余高级项（Token、超时、退避、容量等）只手改 `config.json`，重启生效。Token 走 `Authorization: Bearer`，绝不回前端、不进日志。
- **统计**：已上报 / 失败 / 跳过 / 积压 / 死信并入 `get_camera_status` 的 `upload` 字段随状态轮询刷新，监听面板实时展示。

## 配置

配置持久化在应用配置目录下的 `config.json`：

| 字段             | 默认                         | 说明                                                                             |
| -------------- | -------------------------- | ------------------------------------------------------------------------------ |
| `modelPath`    | `models/barcode-yolo.onnx` | 模型路径；相对路径依次从项目根、`models/`、`src-tauri` 查找，找不到时交给 ultralytics-inference 按官方模型名处理 |
| `confidence`   | —                          | 检测置信度阈值                                                                        |
| `iou`          | —                          | NMS IoU 阈值                                                                     |
| `rtspUrl`      | 空                          | RTSP 地址，前端唯一回写字段                                                               |
| `previewWidth` | `1280`                     | MJPEG 预览宽度，`0` 为原图直出；启动时读取一次，改后重启生效                                            |
| `uploadUrl`              | 空       | 上传地址，前端「上传地址」输入框回写；空 = 关闭上传，只接受 http/https                        |
| `uploadTimeoutMs`        | `5000`   | 单次 POST 超时                                                                          |
| `uploadMaxAttempts`      | `3`      | 最大投递次数（含首次），耗尽转死信                                                             |
| `uploadRetryBaseMs`      | `1000`   | 指数退避基数                                                                              |
| `uploadRetryMaxMs`       | `60000`  | 退避上限                                                                                |
| `uploadQueueCapacity`    | `256`    | 内存事件队列容量                                                                            |
| `uploadToken`            | 空       | Bearer Token；只手改此文件，不回前端、不进日志                                                     |
| `uploadedMessage`        | `已上传`  | 幂等命中时的播报文案（≤50 字）                                                                  |
| `uploadDbFailOpen`       | `true`   | DB 写失败时是否仍照常 POST；`false` 则暂停消费等 DB 恢复                                          |
| `voiceEnabled`           | `true`   | TTS 播报开关                                                                              |
| `ttsBackend`             | `auto`   | 播报后端：`auto`（Win→SAPI，其余→sherpa）/ `sapi` / `sherpa`；Windows 恒用 SAPI                 |
| `ttsModelDir`            | `models/tts-zh` | 非 Windows 的 sherpa-onnx 中文 VITS 模型目录，需含 `model.onnx` / `tokens.txt` / `lexicon.txt` |
| `ttsSid`                 | `0`      | sherpa-onnx 说话人 ID                                                                      |
| `ttsSpeed`               | `1.0`    | 语速，收敛到 `[0.5, 2.0]`                                                                   |

监听参数（模型路径/置信度/IoU）与上传高级项只认这个文件，前端不展示、不传参，改完重启生效；`uploadUrl` 例外，保存即热更新。非法数值会在启动时回退默认值并回写。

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
- 依赖按平台切分：`cuda` feature 只在 Windows 编译，无 N 卡的 Linux 机器走 CPU；`sherpa-onnx` / `rodio` 只在非 Windows 编译。
- 打包配置按平台自动合并：`tauri.windows.conf.json`（msi + FFmpeg DLL）、`tauri.linux.conf.json`（deb / AppImage）。
- FFmpeg 与 libx264 为 GPL 构建，分发时需遵守对应许可证。

#### Linux 中文播报模型（sherpa-onnx）

非 Windows 默认用 sherpa-onnx 离线播报，需自备中文 VITS 模型。推荐 k2-fsa 官方 `vits-icefall-zh-aishell3`（Apache-2.0，约 30 MB，多说话人）：

```bash
mkdir -p models/tts-zh
curl -fL -o /tmp/tts-zh.tar.bz2 \
  https://github.com/k2-fsa/sherpa-onnx/releases/download/tts-models/vits-icefall-zh-aishell3.tar.bz2
tar -xjf /tmp/tts-zh.tar.bz2 -C models/tts-zh --strip-components=1
```

该包含 `model.onnx` / `tokens.txt` / `lexicon.txt`，默认目录 `models/tts-zh` 即可直接用；换模型时改 `config.json` 的 `ttsModelDir`。模型缺失或音频设备打不开时播报静默禁用，不影响主流程。注意：引擎是 Apache-2.0，但**模型权重有各自许可证**，商用前核对所用模型的 LICENSE（部分中文模型为 CC-BY-NC 禁止商用）。

## 启动与初始化

单窗口架构：无边框主窗口从启动即可见，初始化阶段由前端覆盖层（`InitOverlay`）盖住界面，不开第二个窗口。自检分四步，通过 `init-progress` 事件推送进度：

1. 环境与依赖：创建并检查录像目录可写，检测 FFmpeg 运行库（缺失只告警）。
2. 资源预热：探测可用的 H.264 编码器，加载并常驻条码模型。
3. 配置恢复：读取 `config.json`，非法数值回退默认值后回写。
4. 设备枚举：提前枚举本机摄像头并缓存，主界面装载时复用。

自检失败会停在初始化覆盖层并显示错误，可重试或跳过进入主界面；模型/设备缺失只告警，不阻塞启动。完成后覆盖层硬切到主界面，初始化阶段会展示 AGPL-3.0 / GPL 依赖许可提示。

![初始化失败：可重试或跳过检查进入主界面](./static/screenshots/init-failed.png)

启动命令：

```powershell
pnpm install
powershell -ExecutionPolicy Bypass -File scripts/setup-rust.ps1
powershell -ExecutionPolicy Bypass -File scripts/setup-ffmpeg.ps1
pnpm tauri dev
```

页面支持刷新设备、选择采集格式、打开预览、开始/停止录制和打开录制目录。默认采集参数 `640x480 @ 30 FPS`，实际以摄像头返回格式为准，同等条件下优先 MJPEG 再由 nokhwa 解码为 RGB24。

录像默认写入独立目录，每 30 分钟生成一个 fMP4 文件：

```text
视频/LuffyWorkstation/recordings/recording-<时间戳>/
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

- `models/barcode-yolo.onnx` → 安装目录下的 `models/`
- `.vendor/ffmpeg/bin` 下 7 个运行库 DLL → 与 exe 同级；`build.rs` 对它们加 `/DELAYLOAD`，进程启动时不做解析，首次调用才加载

## Tauri API

| Command                  | 说明                                                   |
| ------------------------ | ---------------------------------------------------- |
| `initialize`             | 执行四步启动自检，返回告警与缓存快照                                   |
| `is_initialized`         | 查询自检是否完成                                             |
| `get_initial_snapshot`   | 取回自检阶段缓存的配置与设备列表                                     |
| `save_rtsp_url`          | 回写 RTSP 地址到 config.json                              |
| `finish_initialization`  | 解除初始化门闩（单窗口架构；失败后"跳过检查"也走这里）                    |
| `restart_app`            | 重启应用                                                 |
| `list_cameras`           | 枚举设备和支持的格式                                           |
| `get_preview_stream_url` | 返回 MJPEG 流地址，前端 `<img>` 直连                           |
| `open_camera(request)`   | 打开设备，参数 `index/width/height/fps`                     |
| `close_camera`           | 停止必要录制并释放设备、线程和编码上下文                                 |
| `start_recording`        | 在当前预览上开始 fMP4 分段录制                                 |
| `stop_recording`         | 完成封装并返回录制目录、段数、帧数、丢帧数和时长                       |
| `get_camera_status`      | 查询 `idle/capturing/recording/stopping/error` 状态及检测快照 |
| `start_monitoring`       | 按 config.json 参数启动条码监听                               |
| `stop_monitoring`        | 停止监听并清空检测框                                           |
| `save_upload_url(url)`   | 校验并回写上传地址到 config.json，热更新 worker；返回脱敏后的配置快照     |
| `replay_dead_uploads`    | 手动重放死信任务（控制消息发给 upload-worker 串行执行）                 |

事件：`init-progress`（`step/total/label/status/detail`，status 取 `running/done/warn/error`）、`init-finished`、`camera-preview`（`width/height/capturedAtMs` 等元数据，图像本体走 MJPEG 流）。

## 验证

```powershell
cargo test --manifest-path src-tauri/Cargo.toml
cargo check --manifest-path src-tauri/Cargo.toml
pnpm build
```

单元测试不依赖真实摄像头或条码模型；合成录像测试会实际调用 ffmpeg-next 生成 fMP4，校验 H.264 流、关键帧分段、分段 PTS 归零，以及不写最终 trailer 时已完成 fragment 的可读性。手动验收：启动后确认预览持续更新；录制 5–10 秒并正常停止，打开录制目录确认时长和画面，同时观察编码帧数与丢帧统计；启动监听后确认检测框与列表一致、停止后清空，且录像画面不含检测框；最后打一次 MSI，确认安装目录名、快捷方式名称、图标与 FFmpeg DLL 均正确。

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

- 仅支持一个活动摄像头和一个条码推理 worker，仅录制视频，不包含音频。
- 条码监听只解一维码，不识别二维码。
- 动态链接 FFmpeg（GPL 构建），DLL 随 MSI 安装，分发时需附带对应许可证文件。
- 从设备真实格式中选择最接近请求的配置，同等条件下优先 MJPEG，再由 nokhwa 解码为 RGB24。

## 开源许可证

本项目自身代码采用 [MIT](./LICENSE) 协议。第三方依赖各有自己的许可证，不因本项目采用 MIT 而改变：

- `ultralytics-inference` 为 AGPL-3.0，商业部署需评估开源义务或取得 Ultralytics 商业许可。
- FFmpeg / libx264 为 GPL 构建，动态库随包分发时需附带对应许可证文件。
- sherpa-onnx 引擎为 Apache-2.0，但模型权重有各自许可证（部分中文模型为 CC-BY-NC 禁止商用），商用前核对所用模型的 LICENSE。
