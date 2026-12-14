// 与后端 DTO 对应的前端类型定义（serde camelCase），以及共享的识别区类型。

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
  path: string;
  encodedFrames: number;
  droppedFrames: number;
  durationMs: number;
}

/** 静态图片一次性扫描结果（上传图片 → YOLO 全图检测 → ROI 解码）。 */
export interface ImageScanResult {
  /** 解码后的图片真实宽高，用于检测框叠加层定位。 */
  width: number;
  height: number;
  /** 单次 YOLO 全图推理耗时。 */
  inferenceMs: number;
  detections: BarcodeDetection[];
}

export interface CameraPreview {
  jpegBase64: string;
  width: number;
  height: number;
  capturedAtMs: number;
}

export type Operation =
  | ""
  | "open"
  | "close"
  | "start"
  | "stop"
  | "monitor-start"
  | "monitor-stop";
