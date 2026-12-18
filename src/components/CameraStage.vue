<script setup lang="ts">
import { computed } from "vue";
import type { BarcodeDetection } from "../types";
import type { CameraContext } from "../composables/useCamera";
import type { MonitorContext } from "../composables/useMonitor";
import type { UploadContext } from "../composables/useUpload";

// 实时预览舞台（全出血）：MJPEG 预览图 + HUD 信息全部上屏 + 底部悬浮主操作条。
// 高分辨率识别区与检测框两层 SVG 叠加（viewBox 均为原图像素坐标）。
// 直接接收三个 composable 上下文，避免二十余个 prop 的纯转发。
const props = defineProps<{
  camera: CameraContext;
  monitor: MonitorContext;
  upload: UploadContext;
  /** 告警 toast 文案（操作错误 > 设备错误 > 监听错误），空串不显示。 */
  alertText: string;
}>();
const emit = defineEmits<{ dismissAlert: [] }>();

const {
  previewUrl, detections, status, cameraOpen, canOpen, busy, operation,
  isRecording, recordingClockText, previewTimestamp, frameText, selectedDevice,
  recordingResult, openingPath,
} = props.camera;
const { frameWidth, frameHeight, showScanWindow, monitorRunning, monitorStateText, monitorModeText, lastInferenceText } = props.monitor;
const uploadSnap = props.upload.upload;

/** YOLO 识别区每维上限（与后端 MAX_SCAN_WINDOW 一致）。 */
const MAX_SCAN_WINDOW = 640;

/** 固定居中的识别区（帧像素坐标，viewBox 坐标系）：逐维取 min(640, 帧尺寸)。 */
const windowPx = computed(() => {
  const width = Math.min(MAX_SCAN_WINDOW, frameWidth.value);
  const height = Math.min(MAX_SCAN_WINDOW, frameHeight.value);
  return {
    x: (frameWidth.value - width) / 2,
    y: (frameHeight.value - height) / 2,
    width,
    height,
  };
});

/** 叠加层文字字号：viewBox 随帧分辨率缩放，字号按帧尺寸等比取值。 */
const labelSize = computed(() => Math.max(frameWidth.value, frameHeight.value) * 0.022);

const deviceName = computed(() => status.value?.deviceName ?? selectedDevice.value?.name ?? "");
const monitorStats = computed(() => status.value?.monitor);

/** YOLO 触发原因：技术令牌原样显示，利于排障。 */
const triggerText = computed(() => monitorStats.value?.triggerReason ?? "—");

const canStartRecording = computed(() => cameraOpen.value && status.value?.state === "capturing");

/** 录制完成后的保存提示（传输条上方）：文件名 + 时长。 */
const savedClip = computed(() => {
  const result = recordingResult.value;
  if (!result || isRecording.value) return null;
  const name = result.path.split(/[\\/]/).pop() ?? result.path;
  return { name, seconds: (result.durationMs / 1000).toFixed(1), segments: result.segmentCount };
});

function polygonPoints(detection: BarcodeDetection): string {
  return detection.corners?.map(([x, y]) => `${x},${y}`).join(" ") ?? "";
}

/** 检测框标签：解码成功显示「格式 · 内容」，失败显示解码中。 */
function detectionLabel(detection: BarcodeDetection): string {
  if (detection.text) return `${detection.format ?? detection.className} · ${detection.text}`;
  return detection.decodeError ? "解码失败" : "解码中…";
}

/** 标签锚点：框左上角上方；OBB 取四角最小 x/y。 */
function labelAnchor(detection: BarcodeDetection): [number, number] {
  if (detection.corners?.length === 4) {
    const xs = detection.corners.map(([x]) => x);
    const ys = detection.corners.map(([, y]) => y);
    return [Math.min(...xs), Math.min(...ys) - labelSize.value * 0.7];
  }
  return [detection.x, detection.y - labelSize.value * 0.7];
}
</script>

<template>
  <main class="stage-root" aria-label="实时预览">
    <template v-if="previewUrl">
      <img class="stage-video" :src="previewUrl" alt="摄像头实时预览">
      <div class="stage-shade" aria-hidden="true"></div>
      <div class="stage-hud" aria-hidden="true"><i></i><i></i><i></i><i></i></div>

      <!-- 顶部 HUD：CAM / 采集指标 / REC -->
      <div class="stage-tag stage-cam"><span>CAM 01</span><strong>{{ deviceName }}</strong></div>
      <div class="stage-tag stage-metrics" aria-label="采集管道指标">
        <span>已捕获<b>{{ (status?.capturedFrames ?? 0).toLocaleString("zh-CN") }}</b></span>
        <span>已编码<b>{{ (status?.encodedFrames ?? 0).toLocaleString("zh-CN") }}</b></span>
        <span>已丢弃<b>{{ status?.droppedFrames ?? 0 }}</b></span>
      </div>
      <div v-if="isRecording" class="stage-tag stage-rec"><span aria-hidden="true"></span>REC <b>{{ recordingClockText }}</b></div>

      <!-- 左缘 HUD：监听状态 + 识别区读数 -->
      <div class="stage-side stage-side-left">
        <div v-if="monitorRunning" class="stage-chip is-live">
          <span class="stage-chip-title"><span class="stage-chip-dot" aria-hidden="true"></span>监听中</span>
          <span class="stage-chip-row">模式 <b>{{ monitorModeText }}</b></span>
          <span class="stage-chip-row">YOLO <b>{{ monitorStats?.inferenceFrames ?? 0 }}</b> · ROI <b>{{ monitorStats?.roiFrames ?? 0 }}</b> · 跳过 <b>{{ monitorStats?.yoloSkipped ?? 0 }}</b></span>
          <span class="stage-chip-row is-dim">触发 {{ triggerText }} · {{ lastInferenceText }}</span>
        </div>
        <div v-if="showScanWindow" class="stage-chip">
          <span class="stage-chip-title">识别区</span>
          <span class="stage-chip-row">{{ windowPx.width }} × {{ windowPx.height }} · 居中固定</span>
          <span class="stage-chip-row is-dim">左右留静区 · 只横向放大</span>
        </div>
      </div>

      <!-- 右缘 HUD：上传链路（只显统计，地址归上传设置弹窗） -->
      <div v-if="uploadSnap?.enabled" class="stage-side stage-side-right">
        <div class="stage-chip">
          <span class="stage-chip-title">上传链路 <i class="stage-chip-ok" aria-hidden="true"></i></span>
          <span class="stage-chip-row">已上报 <b>{{ uploadSnap.uploaded }}</b> · 失败 <b>{{ uploadSnap.failed }}</b></span>
          <span class="stage-chip-row">积压 <b>{{ uploadSnap.pending }}</b> · 死信 <b>{{ uploadSnap.dead }}</b></span>
        </div>
      </div>

      <!-- 识别区 + 检测框 SVG（viewBox = 原图像素坐标，与 object-fit: contain 对齐） -->
      <svg
        v-if="frameWidth > 0 && frameHeight > 0"
        class="stage-overlay"
        :viewBox="`0 0 ${frameWidth} ${frameHeight}`"
        preserveAspectRatio="xMidYMid meet"
        aria-hidden="true"
      >
        <template v-if="showScanWindow">
          <rect class="stage-scan-fill" :x="windowPx.x" :y="windowPx.y" :width="windowPx.width" :height="windowPx.height"/>
          <text class="stage-scan-label" :x="windowPx.x + windowPx.width / 2" :y="windowPx.y + labelSize * 1.4" :font-size="labelSize">{{ windowPx.width }}×{{ windowPx.height }}</text>
        </template>
        <g v-for="(detection, index) in detections" :key="index">
          <polygon
            v-if="detection.corners?.length === 4"
            :class="detection.text ? 'stage-detect-box' : 'stage-detect-box is-failed'"
            :points="polygonPoints(detection)"
          />
          <rect
            v-else
            :class="detection.text ? 'stage-detect-box' : 'stage-detect-box is-failed'"
            :x="detection.x" :y="detection.y" :width="detection.width" :height="detection.height"
          />
          <text
            :class="detection.text ? 'stage-detect-label' : 'stage-detect-label is-failed'"
            :x="labelAnchor(detection)[0]" :y="labelAnchor(detection)[1]" :font-size="labelSize"
          >{{ detectionLabel(detection) }}</text>
        </g>
      </svg>
    </template>

    <!-- 空状态 -->
    <div v-else class="stage-empty">
      <span class="stage-empty-icon" aria-hidden="true">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/><circle cx="10" cy="10.5" r="2.5"/></svg>
      </span>
      <h2>{{ cameraOpen ? "正在等待预览画面" : "预览尚未开启" }}</h2>
      <p>{{ cameraOpen ? "采集链路已建立，收到首帧后自动显示。" : "点下方「摄像头」或顶栏「信号源」配置后开启。" }}</p>
    </div>

    <!-- 告警 toast：浮于预览顶部，不推动布局 -->
    <div v-if="alertText" class="stage-alert" role="alert">
      <i aria-hidden="true"></i>
      <p>{{ alertText }}</p>
      <button class="stage-alert-close" type="button" aria-label="关闭告警" @click="emit('dismissAlert')">×</button>
    </div>

    <!-- 底部 HUD：帧信息（左） / 时间戳（右） -->
    <div class="stage-meta">
      <span class="stage-meta-left">
        <span>RGB24 → H.264</span>
        <i aria-hidden="true"></i>
        <span>FRAME <b>{{ frameText }}</b></span>
        <i aria-hidden="true"></i>
        <span>推理 {{ lastInferenceText }}</span>
      </span>
      <span class="stage-meta-right">{{ previewTimestamp }}</span>
    </div>

    <!-- 录制完成提示：传输条上方 -->
    <div v-if="savedClip" class="stage-saved" role="status">
      <span>已保存 {{ savedClip.seconds }}s · {{ savedClip.segments }} 段 · <b>{{ savedClip.name }}</b></span>
      <button class="stage-saved-open" type="button" :disabled="openingPath" @click="camera.openRecording">打开目录</button>
    </div>

    <!-- 底部悬浮主操作条 -->
    <div class="stage-transport" role="group" aria-label="主操作">
      <button
        class="stage-tp" :class="{ 'is-on': cameraOpen }" type="button"
        :disabled="busy || (!cameraOpen && !canOpen)"
        :aria-pressed="cameraOpen"
        @click="cameraOpen ? camera.closeCamera() : camera.openCamera()"
      >
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        <span class="stage-tp-text"><b>摄像头</b><i>{{ operation === "open" ? "正在打开…" : operation === "close" ? "正在关闭…" : cameraOpen ? "已开启" : "已关闭" }}</i></span>
      </button>
      <span class="stage-tp-divider" aria-hidden="true"></span>
      <button
        class="stage-tp" :class="{ 'is-rec': isRecording }" type="button"
        :disabled="busy || (!isRecording && !canStartRecording)"
        :aria-pressed="isRecording"
        @click="isRecording ? camera.stopRecording() : camera.startRecording()"
      >
        <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="12" cy="12" r="6"/></svg>
        <span class="stage-tp-text"><b>录制</b><i>{{ operation === "start" ? "正在开始…" : operation === "stop" ? "正在停止…" : isRecording ? recordingClockText : "待机" }}</i></span>
      </button>
      <span class="stage-tp-divider" aria-hidden="true"></span>
      <button
        class="stage-tp" :class="{ 'is-on': monitorRunning }" type="button"
        :disabled="busy || !cameraOpen"
        :aria-pressed="monitorRunning"
        @click="monitorRunning ? monitor.stopMonitoring() : monitor.startMonitoring()"
      >
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M4 8V6a2 2 0 0 1 2-2h2M16 4h2a2 2 0 0 1 2 2v2M20 16v2a2 2 0 0 1-2 2h-2M8 20H6a2 2 0 0 1-2-2v-2"/><path d="M7 12h10"/></svg>
        <span class="stage-tp-text"><b>监听</b><i>{{ monitorStateText }}</i></span>
      </button>
    </div>
  </main>
</template>

<style scoped>
.stage-root { position: relative; isolation: isolate; flex: 1; min-height: 0; overflow: hidden; background: var(--color-preview); }
.stage-video { width: 100%; height: 100%; object-fit: contain; }
.stage-shade { position: absolute; inset: 0; pointer-events: none; background: linear-gradient(180deg, hsl(220 30% 5% / 16%), transparent 24%, transparent 78%, hsl(220 30% 5% / 24%)); }
/* 四角对位标记 */
.stage-hud { position: absolute; inset: var(--space-3); pointer-events: none; }
.stage-hud i { position: absolute; width: 24px; height: 24px; border-color: var(--color-primary); border-style: solid; }
.stage-hud i:nth-child(1) { top: 0; left: 0; border-width: 1px 0 0 1px; }
.stage-hud i:nth-child(2) { top: 0; right: 0; border-width: 1px 1px 0 0; }
.stage-hud i:nth-child(3) { bottom: 0; left: 0; border-width: 0 0 1px 1px; }
.stage-hud i:nth-child(4) { right: 0; bottom: 0; border-width: 0 1px 1px 0; }

/* 顶部标签组 */
.stage-tag { position: absolute; top: var(--space-4); display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); white-space: nowrap; }
.stage-cam { left: var(--space-4); }
.stage-cam span { color: var(--color-primary-bright); }
.stage-cam strong { max-width: 260px; overflow: hidden; font-weight: 500; text-overflow: ellipsis; }
.stage-metrics { left: 50%; transform: translateX(-50%); gap: var(--space-2h); pointer-events: none; }
.stage-metrics span { display: inline-flex; align-items: baseline; gap: var(--space-1); color: var(--color-video-muted); }
.stage-metrics b { color: var(--color-video-ink); font-weight: 600; font-variant-numeric: tabular-nums; }
.stage-rec { right: var(--space-4); }
.stage-rec > span { width: 7px; height: 7px; border-radius: 50%; background: var(--color-record); animation: stage-blink 1.2s steps(2, start) infinite; }
.stage-rec b { font-weight: 500; font-variant-numeric: tabular-nums; }
@keyframes stage-blink { 50% { opacity: .15; } }

/* 左右缘状态芯片：纵向堆叠，避开画面中心识别区 */
.stage-side { position: absolute; top: 64px; display: flex; flex-direction: column; gap: var(--space-2); max-width: 300px; pointer-events: none; }
.stage-side-left { left: var(--space-4); }
.stage-side-right { right: var(--space-4); align-items: flex-end; }
.stage-chip { display: flex; flex-direction: column; gap: var(--space-1); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); color: var(--color-video-ink); font: 500 var(--text-xs)/1.5 var(--font-mono); border-left: 2px solid transparent; }
.stage-chip.is-live { border-left-color: var(--color-primary-bright); }
.stage-chip-title { display: flex; align-items: center; gap: var(--space-2); color: var(--color-primary-bright); font-weight: 600; letter-spacing: .04em; }
.stage-chip-dot { width: 6px; height: 6px; background: var(--color-primary-bright); animation: stage-blink 1.6s steps(2, start) infinite; }
.stage-chip-ok { width: 6px; height: 6px; background: hsl(150 60% 45%); }
.stage-chip-row { color: var(--color-video-muted); }
.stage-chip-row b { color: var(--color-video-ink); font-weight: 600; font-variant-numeric: tabular-nums; }
.stage-chip-row.is-dim { color: hsl(220 8% 52%); font-size: 11px; }

/* 识别区与检测框叠加层 */
.stage-overlay { position: absolute; inset: 0; z-index: 5; width: 100%; height: 100%; pointer-events: none; }
.stage-scan-fill { fill: hsl(2 88% 58% / 8%); stroke: var(--color-primary-bright); stroke-width: 2; stroke-dasharray: 10 6; vector-effect: non-scaling-stroke; }
.stage-scan-label { fill: var(--color-primary-bright); font-family: var(--font-mono); font-weight: 600; text-anchor: middle; paint-order: stroke; stroke: hsl(220 30% 8% / 72%); stroke-width: 5px; }
.stage-detect-box { fill: hsl(2 88% 58% / 10%); stroke: var(--color-primary-bright); stroke-width: 2; vector-effect: non-scaling-stroke; }
.stage-detect-box.is-failed { fill: none; stroke: var(--color-video-muted); stroke-dasharray: 6 4; }
.stage-detect-label { fill: var(--color-primary-bright); font-family: var(--font-mono); font-weight: 600; paint-order: stroke; stroke: hsl(220 30% 8% / 72%); stroke-width: 5px; }
.stage-detect-label.is-failed { fill: var(--color-video-muted); font-weight: 400; }

/* 告警 toast */
.stage-alert { position: absolute; top: 60px; left: 50%; transform: translateX(-50%); z-index: 8; display: flex; align-items: flex-start; gap: var(--space-2); max-width: 520px; padding: var(--space-2) var(--space-2h); background: var(--color-overlay); border-left: 2px solid var(--color-record); color: var(--color-video-ink); font-size: var(--text-xs); }
.stage-alert i { flex: none; width: 8px; height: 8px; margin-top: 4px; background: var(--color-record); }
.stage-alert p { flex: 1; overflow-wrap: anywhere; }
.stage-alert-close { flex: none; border: 0; background: none; padding: 0 2px; color: var(--color-video-muted); font-size: 14px; line-height: 1; cursor: pointer; }
.stage-alert-close:hover { color: var(--color-video-ink); }

/* 底部帧信息 */
.stage-meta { position: absolute; right: var(--space-4); bottom: var(--space-4); left: var(--space-4); display: flex; justify-content: space-between; gap: var(--space-3); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); text-shadow: 0 1px 3px var(--color-preview); pointer-events: none; }
.stage-meta-left { display: flex; align-items: center; gap: var(--space-2); }
.stage-meta-left i { width: 1px; height: 12px; background: var(--color-video-muted); }
.stage-meta-left b { font-weight: 500; font-variant-numeric: tabular-nums; }

/* 录制完成提示 */
.stage-saved { position: absolute; bottom: 112px; left: 50%; transform: translateX(-50%); z-index: 9; display: flex; align-items: center; gap: var(--space-2h); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); color: var(--color-video-muted); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.stage-saved b { color: var(--color-video-ink); font-weight: 500; }
.stage-saved-open { border: 1px solid var(--color-video-muted); background: transparent; color: var(--color-video-ink); padding: 2px var(--space-2); font-size: var(--text-xs); cursor: pointer; }
.stage-saved-open:hover:not(:disabled) { border-color: var(--color-primary-bright); color: var(--color-primary-bright); }
.stage-saved-open:disabled { opacity: .45; cursor: not-allowed; }

/* 悬浮主操作条 */
.stage-transport { position: absolute; bottom: 44px; left: 50%; transform: translateX(-50%); z-index: 9; display: flex; align-items: stretch; background: var(--color-overlay); border: 1px solid hsl(220 30% 8% / 40%); }
.stage-tp { display: flex; align-items: center; gap: var(--space-2h); min-height: 56px; padding: 0 var(--space-4); border: 0; background: transparent; color: var(--color-video-muted); cursor: pointer; transition: background 180ms, color 180ms; }
.stage-tp:hover:not(:disabled) { background: hsl(220 30% 18% / 80%); color: var(--color-video-ink); }
.stage-tp:disabled { opacity: .45; cursor: not-allowed; }
.stage-tp svg { width: 20px; height: 20px; flex: none; }
.stage-tp-text { display: flex; flex-direction: column; align-items: flex-start; line-height: 1.3; }
.stage-tp-text b { font-size: var(--text-xs); font-weight: 650; color: var(--color-video-ink); }
.stage-tp-text i { font-style: normal; font: 500 11px/1.2 var(--font-mono); color: var(--color-video-muted); font-variant-numeric: tabular-nums; }
.stage-tp.is-on .stage-tp-text i { color: var(--color-primary-bright); }
.stage-tp.is-rec svg { color: var(--color-record); }
.stage-tp.is-rec .stage-tp-text i { color: var(--color-record); }
.stage-tp-divider { width: 1px; background: hsl(0 0% 98% / 14%); }

/* 空状态 */
.stage-empty { position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; padding: var(--space-4); color: var(--color-video-ink); text-align: center; }
.stage-empty-icon { display: grid; place-items: center; width: 64px; height: 64px; margin-bottom: var(--space-3); border: 1px solid var(--color-video-muted); color: var(--color-primary-bright); }
.stage-empty-icon svg { width: 32px; height: 32px; }
.stage-empty h2 { font: 600 var(--text-lg)/1.4 var(--font-display); }
.stage-empty p { margin-top: var(--space-2); color: var(--color-video-muted); font-size: var(--text-sm); }
</style>
