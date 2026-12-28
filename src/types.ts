// 与后端 DTO 对应的前端类型（serde camelCase）。通道使用稳定 ID + 角色的列表模型。

import type { InjectionKey, Ref } from "vue";

export type CameraRole = "monitor" | "recorder";
export type CameraState = "idle" | "capturing" | "recording" | "stopping" | "error";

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

export type CameraSource =
  | { kind: "device"; index: number }
  | { kind: "rtsp"; url: string };

export interface CameraStatus {
  channelId: string;
  role: CameraRole;
  state: CameraState;
  deviceName?: string | null;
  width?: number | null;
  height?: number | null;
  fps?: number | null;
  capturedFrames: number;
  encodedFrames: number;
  droppedFrames: number;
  /** 持续无帧；独立于 state，避免掩盖断连前仍在进行的录制。 */
  disconnected: boolean;
  outputPath?: string | null;
  recordingStartedAtMs?: number | null;
  lastError?: string | null;
  monitor: MonitorStatus;
}

export interface WorkbenchStatus {
  channels: CameraStatus[];
  upload: UploadSnapshot;
}

export type RtspTransport = "tcp" | "udp" | "udp_multicast";

export interface SourceDraft {
  mode: "device" | "rtsp";
  deviceIndex: number;
  formatIndex: number;
  width: number;
  height: number;
  fps: number;
  rtspUrl: string;
  /** 仅 rtsp:// 与 rtsps:// 生效，其余协议忽略。 */
  rtspTransport: RtspTransport;
}

export interface UploadSnapshot {
  enabled: boolean;
  uploaded: number;
  failed: number;
  skipped: number;
  dropped: number;
  pending: number;
  dead: number;
  dbFailures: number;
  lastUploadAt?: number | null;
  lastError?: string | null;
  lastResponseStatus?: string | null;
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
  triggerReason?: string | null;
  yoloSkipped?: number;
}

export interface BarcodeDetection {
  x: number;
  y: number;
  width: number;
  height: number;
  corners?: [number, number][] | null;
  confidence: number;
  classId: number;
  className: string;
  text?: string | null;
  format?: string | null;
  decodeLatencyMs?: number | null;
  decodeError?: string | null;
  duplicate: boolean;
  stale?: boolean;
}

export interface RecordingResult {
  path: string;
  encodedFrames: number;
  droppedFrames: number;
  durationMs: number;
  segmentCount: number;
}

export interface CameraConnection {
  channelId: string;
  disconnected: boolean;
  lastError?: string | null;
}

export interface CameraPreview {
  channelId: string;
  width: number;
  height: number;
  capturedAtMs: number;
}

export interface InitProgress {
  step: number;
  total: number;
  label: string;
  status: "idle" | "running" | "done" | "warn" | "error";
  detail: string;
}

export interface DeviceAuthInfo {
  deviceCode: string;
  codeError?: string | null;
  signingActive: boolean;
  signingConfigured: boolean;
}

export interface AppConfig {
  modelPath: string;
  confidence: number;
  iou: number;
  rtspUrls: Record<string, string>;
  rtspTransports: Record<string, RtspTransport>;
  recorderIds: string[];
  previewWidth: number;
  uploadUrl: string;
}

export interface InitReport {
  config: AppConfig;
  warnings: string[];
  cameras: CameraDevice[];
  modelReady: boolean;
}

export interface InitialSnapshot {
  config: AppConfig;
  cameras: CameraDevice[];
}

export type Operation =
  | ""
  | "open"
  | "restart"
  | "close"
  | "start"
  | "stop"
  | "monitor-start"
  | "monitor-stop";

export type OverlayName = "" | "source" | "recorders" | "upload" | "records";

export interface ChannelSessionView {
  channelId: string;
  role: CameraRole;
  text: string;
  cls: CameraState | "busy";
  recording: boolean;
  clock: string;
}

export interface SessionStatus {
  bootText: string;
  channels: ChannelSessionView[];
}

export interface LogEntry {
  seq: number;
  timestampMs: number;
  time: string;
  level: "TRACE" | "DEBUG" | "INFO" | "WARN" | "ERROR";
  target: string;
  message: string;
}

export interface LogBatch {
  entries: LogEntry[];
  reset: boolean;
}

export const SESSION_STATUS_KEY: InjectionKey<Ref<SessionStatus>> = Symbol("session-status");
