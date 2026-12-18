// 与后端 DTO 对应的前端类型定义（serde camelCase），以及共享的识别区类型。

import type { InjectionKey, Ref } from "vue";

export interface CameraFormatDto {
  width: number;
  height: number;
  fps: number;
  format: string;
}

export interface CameraDevice {
  index: number;
  name: string;
  description: string;
  backend: string;
  formats: CameraFormatDto[];
}

/** 采集源，与后端 `CameraSource` 的内部标签枚举对应。 */
export type CameraSource =
  | { kind: "device"; index: number }
  | { kind: "rtsp"; url: string };

export interface CameraStatus {
  state: "idle" | "capturing" | "recording" | "stopping" | "error";
  deviceName?: string | null;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  capturedFrames: number;
  encodedFrames: number;
  droppedFrames: number;
  outputPath?: string | null;
  lastError?: string | null;
  monitor: MonitorStatus;
  /** 上传链路统计快照（轮询时并入；open_camera 等即时返回里可能缺省）。 */
  upload?: UploadSnapshot;
}

/** 条码上传链路统计：属于常驻上传线程，不随监听/摄像头会话重置。 */
export interface UploadSnapshot {
  /** 已配置上传地址（功能总开关）。 */
  enabled: boolean;
  uploaded: number;
  failed: number;
  skipped: number;
  dropped: number;
  /** 积压中（pending + 投递中）。 */
  pending: number;
  /** 当前死信数（重放后归零）。 */
  dead: number;
  dbFailures: number;
  lastUploadAt?: number | null;
  lastError?: string | null;
  lastResponseStatus?: string | null;
  /** 最近一次响应的 tips（整体覆盖，不累积）。 */
  tips: string[];
  tipStatus?: "success" | "warn" | "error" | null;
}

export interface MonitorStatus {
  running: boolean;
  inferenceFrames: number;
  roiFrames: number;
  mode: "yolo" | "roi";
  lastInferenceMs?: number | null;
  lastError?: string | null;
  detections: BarcodeDetection[];
  /** 最近一次 YOLO 触发原因（startup/track_lost/idle_probe/scene_change）。 */
  triggerReason?: string | null;
  /** 因冷却或预算保护被跳过的 YOLO 触发次数。 */
  yoloSkipped?: number;
}

export interface BarcodeDetection {
  x: number;
  y: number;
  width: number;
  height: number;
  /** OBB 四角点（沿边界排序）；普通 Detect/Pose 不提供。 */
  corners?: [number, number][] | null;
  confidence: number;
  classId: number;
  className: string;
  text?: string | null;
  format?: string | null;
  decodeLatencyMs?: number | null;
  decodeError?: string | null;
  duplicate: boolean;
  /** true 表示 text 是上一帧成功结果的保留值，本帧解码暂时失败。 */
  stale?: boolean;
}

export interface RecordingResult {
  /** 本次录制目录，内部为 segment-0001.mp4 等 fMP4 分段。 */
  path: string;
  encodedFrames: number;
  droppedFrames: number;
  durationMs: number;
  segmentCount: number;
}

/** 预览元数据事件：图像本体走 MJPEG 流，事件只带 HUD 需要的尺寸与时间戳。 */
export interface CameraPreview {
  width: number;
  height: number;
  capturedAtMs: number;
}

/** 启动自检每一步的进度事件载荷。 */
export interface InitProgress {
  step: number;
  total: number;
  label: string;
  status: "idle" | "running" | "done" | "warn" | "error";
  detail: string;
}

/** 用户配置，启动时从 config.json 恢复；前端只回写 rtspUrl 与 uploadUrl，其余字段只能手改配置文件。 */
export interface AppConfig {
  modelPath: string;
  confidence: number;
  iou: number;
  rtspUrl: string;
  /** MJPEG 预览目标宽度：0 表示不缩放（原图直出），改后重启生效。 */
  previewWidth: number;
  /** 上传地址：空 = 关闭上传；只接受 http/https。Token 等高级项只手改 config.json，不回前端。 */
  uploadUrl: string;
}

/** 初始化报告：自检结论 + 缓存的设备列表，交给 Splash 展示。 */
export interface InitReport {
  config: AppConfig;
  warnings: string[];
  cameras: CameraDevice[];
  modelReady: boolean;
}

/** 主窗口装载时取回的初始化快照。 */
export interface InitialSnapshot {
  config: AppConfig;
  cameras: CameraDevice[];
}

export type Operation =
  | ""
  | "open"
  | "close"
  | "start"
  | "stop"
  | "monitor-start"
  | "monitor-stop";

/** 顶栏覆盖层：信号源弹窗 / 上传设置弹窗 / 检测记录抽屉。 */
export type OverlayName = "" | "source" | "upload" | "records";

/** 顶栏会话状态（MainView 回写，App 持有）。 */
export interface SessionStatus {
  text: string;
  cls: string;
}

/** 检测记录条目：前端从 camera-detections 事件累积（3s 去重窗口），仅会话内保存。 */
export interface DetectionRecord {
  id: number;
  /** HH:MM:SS */
  time: string;
  text: string | null;
  format: string | null;
  confidence: number;
  ok: boolean;
  error?: string | null;
}

/** App → MainView 会话状态回写的 InjectionKey（避免循环依赖，放类型层）。 */
export const SESSION_STATUS_KEY: InjectionKey<Ref<SessionStatus>> = Symbol("session-status");
