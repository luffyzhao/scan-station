# Luffy Workstation 功能调用链

按功能拆分的调用链文档。每条链路从界面触发点一路追到后端线程与外部依赖，行号对应当时的源码（`文件:行号`），后续改动后以函数名为准。

## 分层约定

| 层 | 目录 | 职责 |
|---|---|---|
| 界面 | `src/`（Vue + composable） | 只做校验、乐观状态、`invoke` 调用与事件监听 |
| 命令 | `src-tauri/src/commands/` | 薄壳：解包参数、取 State、把阻塞任务丢进 `run_blocking` |
| 业务 | `src-tauri/src/services/` | 会话、线程、编排；可依赖 data 与 core |
| 数据 | `src-tauri/src/data/` | 配置、DTO、设备/网络流/模型/编码器访问、SQLite |
| 算法 | `src-tauri/src/core/` | 纯算法：ROI 回正、旋转、Track 判定 |

依赖方向固定为 `commands → services → data / core`，反向不成立。

## 文档索引

| 编号 | 文档 | 覆盖的命令 |
|---|---|---|
| 01 | [应用启动与初始化](01-应用启动与初始化.md) | `is_initialized` `initialize` `get_initial_snapshot` `finish_initialization` `restart_app` |
| 02 | [信号源配置与设备枚举](02-信号源配置与设备枚举.md) | `list_cameras` `save_rtsp_url` |
| 03 | [打开与关闭摄像头](03-打开与关闭摄像头.md) | `open_camera` `close_camera` `get_preview_stream_url` |
| 04 | [网络流采集](04-网络流采集.md) | （无命令，`open_camera` 的 RTSP 分支） |
| 05 | [实时预览](05-实时预览.md) | （MJPEG 本地 HTTP 流 + `camera-preview` 事件） |
| 06 | [录制源管理](06-录制源管理.md) | `add_recorder` `remove_recorder` |
| 07 | [录制与编码](07-录制与编码.md) | `start_recording` `stop_recording` |
| 08 | [条码监听](08-条码监听.md) | `start_monitoring` `stop_monitoring` |
| 09 | [条码解码与回正](09-条码解码与回正.md) | （监听线程内的 ROI 解码子链路） |
| 10 | [上传链路](10-上传链路.md) | （监听线程 → 上传线程 → SQLite → HTTP） |
| 11 | [上传设置与设备鉴权](11-上传设置与设备鉴权.md) | `save_upload_url` `get_device_auth_info` `replay_dead_uploads` |
| 12 | [状态轮询与运行日志](12-状态轮询与运行日志.md) | `get_workbench_status` `get_logs` |
| 13 | [窗口与对话框交互](13-窗口与对话框交互.md) | （无命令，窗口控制 / 焦点圈定 / 告警条） |

## 全局线程一览

| 线程名 | 所在位置 | 生命周期 |
|---|---|---|
| `mjpeg-accept` | `PreviewHub::start`（preview_stream.rs:87） | 应用启动到退出 |
| `mjpeg-client` | 每个预览连接一个（preview_stream.rs:94） | 连接建立到断开 |
| `voice-tts` | `voice::start`（voice.rs:45） | 应用启动到退出 |
| `upload-worker` | `ManagedUpload::start`（upload_worker.rs:87） | 应用启动到退出（关停最多等 2 秒） |
| `upload-worker-join` | `UploadShared::shutdown`（upload_worker.rs:182） | 仅关停瞬间 |
| `rtsp-reader` | `RtspSession::open` | 单个网络流会话 |
| `camera-pipeline-{id}` | `CameraSession::open`（camera_session.rs:242） | 单个通道会话 |
| `video-encoder-{id}` | 仅 recorder 通道（camera_session.rs:222） | 单个通道会话 |
| `barcode-yolo-monitor` | `MonitorWorker::start`（monitor_worker.rs:51） | 监听启动到停止 |

## Tauri 命令总表（21 个）

全部在 `src-tauri/src/lib.rs:66` 注册。

| 命令 | 定义 | 前端调用点 |
|---|---|---|
| `initialize` | init.rs:13 | App.vue:35 |
| `is_initialized` | init.rs:30 | App.vue:29 |
| `get_initial_snapshot` | init.rs:43 | App.vue:36、49 |
| `save_rtsp_url` | init.rs:55 | useCamera.ts:252、491 |
| `finish_initialization` | init.rs:77 | App.vue:37、48 |
| `restart_app` | init.rs:83 | 无调用点 |
| `list_cameras` | camera.rs:15 | useCamera.ts:465 |
| `get_preview_stream_url` | camera.rs:20 | useCamera.ts:211 |
| `open_camera` | camera.rs:28 | useCamera.ts:259 |
| `close_camera` | camera.rs:39 | useCamera.ts:300 |
| `add_recorder` | camera.rs:48 | useCamera.ts:525 |
| `remove_recorder` | camera.rs:70 | useCamera.ts:556 |
| `start_recording` | camera.rs:96 | useCamera.ts:331 |
| `stop_recording` | camera.rs:105 | useCamera.ts:294、355 |
| `get_workbench_status` | camera.rs:114 | useCamera.ts:574 |
| `start_monitoring` | monitor.rs:20 | useMonitor.ts:37 |
| `stop_monitoring` | monitor.rs:42 | useMonitor.ts:55 |
| `get_logs` | logs.rs:6 | useLogs.ts:20 |
| `save_upload_url` | upload.rs:14 | useUpload.ts:32 |
| `get_device_auth_info` | upload.rs:47 | useUpload.ts:54 |
| `replay_dead_uploads` | upload.rs:66 | 无调用点（仅后端注册） |

## 后端 → 前端事件

| 事件 | 发射点 | 载荷 | 监听点 |
|---|---|---|---|
| `init-progress` | bootstrap.rs:37 | `InitProgress{step,total,label,status,detail}` | App.vue:58 |
| `init-finished` | commands/init.rs:25 | `()` | 无监听点 |
| `camera-preview` | preview.rs:29 | `PreviewEvent{channelId,width,height,capturedAtMs}` | useCamera.ts:590 |
| `camera-detections` | camera_session.rs:517 | `BarcodeDetection[]` | useCamera.ts:599 |

## 前端组件树

```
main.ts
└─ App.vue                      初始化门控；provide(SESSION_STATUS_KEY)
   ├─ AppHeader.vue             会话状态、入口按钮、窗口控制
   ├─ InitOverlay.vue           初始化覆盖层（重试 / 跳过）
   └─ MainView.vue              phase === "ready" 后挂载
      ├─ useWorkbench()         通道集合 a + recorders[]，状态轮询，事件监听
      ├─ useMonitor(a)          监听启停与指标
      ├─ useUpload()            上传地址草稿、设备鉴权信息
      ├─ CameraStage.vue        主画面、HUD、检测框叠加、操作条、告警条
      ├─ SourceModal.vue        通道 a 的信号源设置
      ├─ RecordersDrawer.vue    录制源抽屉
      │  ├─ RecordingSourceCard.vue
      │  ├─ RecorderSourceModal.vue
      │  └─ RecorderRemoveModal.vue
      ├─ UploadModal.vue        上传地址、机器码、服务端 tips
      └─ LogsDrawer.vue         运行日志（useLogs）
```

## 通道模型

- 通道 ID 是字符串，`a` 固定为监听通道（`CameraRole::Monitor`），其余为录制通道（`Recorder`），默认 `b`。
- 通道集合在 `CameraManager::new`（camera_manager.rs:39）按 `config.recorder_ids` 注册；ID 用完 `b..z` 后依次为 `recorder-27`、`recorder-28`。
- 每个通道独立持有：`status`、`monitor_status`、`dropped_frames`、`session`、`operation` 互斥锁。
- 本机设备同一时间只能被一个通道占用，占用表在 `CameraManager::claims`。
