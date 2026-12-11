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

export interface CameraPreview {
  jpegBase64: string;
  width: number;
  height: number;
  capturedAtMs: number;
}

/** 识别区（扫码子窗口），坐标为 0~1 相对比例，适配任意分辨率。 */
export interface ScanWindow {
  x: number;
  y: number;
  width: number;
  height: number;
}

/** 识别区默认值：居中、占画面一半。 */
export const DEFAULT_SCAN_WINDOW: ScanWindow = {
  x: 0.25,
  y: 0.25,
  width: 0.5,
  height: 0.5,
};

export type Operation =
  | ""
  | "open"
  | "close"
  | "start"
  | "stop"
  | "monitor-start"
  | "monitor-stop";
