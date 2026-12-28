<script setup lang="ts">
import { computed } from "vue";
import type { BarcodeDetection } from "../types";
import type { CameraChannelContext } from "../composables/useCamera";
import type { MonitorContext } from "../composables/useMonitor";
import type { UploadContext } from "../composables/useUpload";

const props = defineProps<{
  a: CameraChannelContext;
  monitor: MonitorContext;
  upload: UploadContext;
  alertText: string;
}>();
const emit = defineEmits<{ dismissAlert: []; openSource: [] }>();

const { previewUrl, detections, status, cameraOpen, disconnected, canOpen, busy, operation, frameText, previewTimestamp } = props.a;
const { frameWidth, frameHeight, showScanWindow, monitorRunning, monitorStateText, monitorModeText, lastInferenceText } = props.monitor;
const uploadSnap = props.upload.upload;
const MAX_SCAN_WINDOW = 1280;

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
const labelSize = computed(() => Math.max(frameWidth.value, frameHeight.value) * 0.022);
const monitorStats = computed(() => status.value.monitor);
const triggerText = computed(() => monitorStats.value.triggerReason ?? "—");

function polygonPoints(detection: BarcodeDetection): string {
  return detection.corners?.map(([x, y]) => `${x},${y}`).join(" ") ?? "";
}
function detectionLabel(detection: BarcodeDetection): string {
  if (detection.text) return `${detection.format ?? detection.className} · ${detection.text}`;
  return detection.decodeError ? "解码失败" : "解码中…";
}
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
    <button class="stage-source" type="button" @click="emit('openSource')">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
      信号源
    </button>
    <template v-if="previewUrl">
      <img class="stage-video" :src="previewUrl" alt="摄像头 A 实时预览">
      <div class="stage-shade" aria-hidden="true"></div>
      <div class="stage-tag stage-cam"><span>CAM A</span><strong>{{ a.deviceName.value }}</strong></div>
      <div class="stage-tag stage-metrics" aria-label="采集管道指标">
        <span>已捕获<b>{{ status.capturedFrames.toLocaleString("zh-CN") }}</b></span>
        <span>已编码<b>{{ status.encodedFrames.toLocaleString("zh-CN") }}</b></span>
        <span>已丢弃<b>{{ status.droppedFrames }}</b></span>
      </div>

      <div v-if="disconnected" class="stage-disconnected" role="alert">
        <span class="stage-disconnected-icon" aria-hidden="true">!</span>
        <h2>摄像头连接中断</h2>
        <p>{{ status.lastError }}</p>
        <div class="stage-disconnected-actions">
          <button type="button" :disabled="busy" @click="a.restartCamera()">
            {{ operation === "restart" ? "正在重连…" : "重新连接" }}
          </button>
          <button type="button" :disabled="busy" @click="a.closeCamera()">关闭摄像头</button>
        </div>
      </div>

      <div v-if="monitorRunning" class="stage-side stage-side-left">
        <div class="stage-chip is-live">
          <span class="stage-chip-title"><span class="stage-chip-dot" aria-hidden="true"></span>{{ disconnected ? "断连暂停" : "监听中" }}</span>
          <span class="stage-chip-row">模式 <b>{{ monitorModeText }}</b></span>
          <span class="stage-chip-row">YOLO <b>{{ monitorStats.inferenceFrames }}</b> · ROI <b>{{ monitorStats.roiFrames }}</b> · 跳过 <b>{{ monitorStats.yoloSkipped ?? 0 }}</b></span>
          <span class="stage-chip-row is-dim">触发 {{ triggerText }} · 推理 {{ lastInferenceText }}</span>
        </div>
        <div v-if="showScanWindow" class="stage-chip">
          <span class="stage-chip-title">识别区</span>
          <span class="stage-chip-row">{{ windowPx.width }} × {{ windowPx.height }} · 居中固定</span>
          <span class="stage-chip-row is-dim">左右留静区 · 只横向放大</span>
        </div>
      </div>

      <div v-if="uploadSnap.enabled" class="stage-side stage-side-right">
        <div class="stage-chip">
          <span class="stage-chip-title">上传链路 <i class="stage-chip-ok" aria-hidden="true"></i></span>
          <span class="stage-chip-row">已上报 <b>{{ uploadSnap.uploaded }}</b> · 失败 <b>{{ uploadSnap.failed }}</b></span>
          <span class="stage-chip-row">积压 <b>{{ uploadSnap.pending }}</b> · 死信 <b>{{ uploadSnap.dead }}</b></span>
        </div>
      </div>

      <svg v-if="monitorRunning && frameWidth > 0 && frameHeight > 0" class="stage-overlay" :viewBox="`0 0 ${frameWidth} ${frameHeight}`" preserveAspectRatio="xMidYMid meet" aria-hidden="true">
        <template v-if="showScanWindow">
          <rect class="stage-scan-fill" :x="windowPx.x" :y="windowPx.y" :width="windowPx.width" :height="windowPx.height"/>
          <text class="stage-scan-label" :x="windowPx.x + windowPx.width / 2" :y="windowPx.y + labelSize * 1.4" :font-size="labelSize">{{ windowPx.width }}×{{ windowPx.height }}</text>
        </template>
        <g v-for="(detection, index) in detections" :key="index">
          <polygon v-if="detection.corners?.length === 4" :class="detection.text ? 'stage-detect-box' : 'stage-detect-box is-failed'" :points="polygonPoints(detection)"/>
          <rect v-else :class="detection.text ? 'stage-detect-box' : 'stage-detect-box is-failed'" :x="detection.x" :y="detection.y" :width="detection.width" :height="detection.height"/>
          <text :class="detection.text ? 'stage-detect-label' : 'stage-detect-label is-failed'" :x="labelAnchor(detection)[0]" :y="labelAnchor(detection)[1]" :font-size="labelSize">{{ detectionLabel(detection) }}</text>
        </g>
      </svg>
    </template>

    <div v-else class="stage-empty">
      <span class="stage-empty-icon" aria-hidden="true"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/><circle cx="10" cy="10.5" r="2.5"/></svg></span>
      <h2>{{ cameraOpen ? "正在等待预览画面" : "预览尚未开启" }}</h2>
      <p>{{ cameraOpen ? "采集链路已建立，收到首帧后自动显示。" : "点下方「摄像头 A」或右上角「信号源」配置后开启。" }}</p>
    </div>

    <div v-if="alertText" class="stage-alert" role="alert">
      <i aria-hidden="true"></i><p>{{ alertText }}</p>
      <button class="stage-alert-close" type="button" aria-label="关闭告警" @click="emit('dismissAlert')">×</button>
    </div>

    <div class="stage-meta">
      <span class="stage-meta-left"><span>RGB24 → H.264</span><i aria-hidden="true"></i><span>FRAME <b>{{ frameText }}</b></span><i aria-hidden="true"></i><span>推理 {{ lastInferenceText }}</span></span>
      <span class="stage-meta-right">{{ previewTimestamp }}</span>
    </div>

    <div class="stage-transport" role="group" aria-label="监听摄像头操作">
      <button class="stage-tp" :class="{ 'is-on': cameraOpen }" type="button" :disabled="busy || (!cameraOpen && !canOpen)" :aria-pressed="cameraOpen" @click="cameraOpen ? a.closeCamera() : a.openCamera()">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        <span class="stage-tp-text"><b>摄像头 A</b><i>{{ operation === "open" ? "正在打开…" : operation === "restart" ? "正在重连…" : operation === "close" ? "正在关闭…" : disconnected ? "连接中断" : cameraOpen ? "已开启" : "已关闭" }}</i></span>
      </button>
      <span class="stage-tp-divider" aria-hidden="true"></span>
      <button class="stage-tp" :class="{ 'is-on': monitorRunning }" type="button" :disabled="busy || !cameraOpen || (disconnected && !monitorRunning)" :aria-pressed="monitorRunning" @click="monitorRunning ? monitor.stopMonitoring() : monitor.startMonitoring()">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M4 8V6a2 2 0 0 1 2-2h2M16 4h2a2 2 0 0 1 2 2v2M20 16v2a2 2 0 0 1-2 2h-2M8 20H6a2 2 0 0 1-2-2v-2"/><path d="M7 12h10"/></svg>
        <span class="stage-tp-text"><b>监听</b><i>{{ monitorStateText }}</i></span>
      </button>
    </div>
  </main>
</template>

<style scoped>
.stage-root { position: relative; isolation: isolate; flex: 1; min-height: 0; overflow: hidden; background: var(--color-preview); }
.stage-video { width: 100%; height: 100%; object-fit: contain; }
.stage-shade { position: absolute; inset: 0; pointer-events: none; background: linear-gradient(180deg, hsl(220 30% 5% / 28%), transparent 26%, transparent 76%, hsl(220 30% 5% / 44%)); }
.stage-tag { position: absolute; top: var(--space-4); display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); white-space: nowrap; }
.stage-cam { left: var(--space-4); }
.stage-cam span { color: var(--color-primary-bright); font-weight: 600; }
.stage-cam strong { max-width: 260px; overflow: hidden; font-weight: 500; text-overflow: ellipsis; }
.stage-metrics { left: 50%; transform: translateX(-50%); gap: var(--space-2h); pointer-events: none; }
.stage-metrics span { display: inline-flex; align-items: baseline; gap: var(--space-1); color: var(--color-video-muted); }
.stage-metrics b { color: var(--color-video-ink); font-weight: 600; font-variant-numeric: tabular-nums; }
.stage-disconnected { position: absolute; z-index: 7; top: 50%; left: 50%; transform: translate(-50%, -50%); display: flex; flex-direction: column; align-items: center; width: min(420px, calc(100% - 32px)); padding: var(--space-4); border: 1px solid hsl(0 0% 98% / 20%); background: hsl(220 30% 8% / 94%); color: var(--color-video-ink); text-align: center; box-shadow: 0 16px 48px hsl(220 30% 3% / 45%); }
.stage-disconnected-icon { display: grid; place-items: center; width: 36px; height: 36px; margin-bottom: var(--space-2); border: 1px solid var(--color-record); color: var(--color-record); font: 600 var(--text-lg)/1 var(--font-mono); }
.stage-disconnected h2 { font: 600 var(--text-lg)/1.4 var(--font-display); }
.stage-disconnected p { margin-top: var(--space-2); color: var(--color-video-muted); font-size: var(--text-sm); line-height: 1.6; overflow-wrap: anywhere; }
.stage-disconnected-actions { display: flex; gap: var(--space-2); margin-top: var(--space-4); }
.stage-disconnected-actions button { min-height: 36px; padding: 0 var(--space-3); border: 1px solid hsl(0 0% 98% / 24%); background: transparent; color: var(--color-video-ink); font-size: var(--text-xs); font-weight: 600; cursor: pointer; }
.stage-disconnected-actions button:first-child { border-color: var(--color-primary-bright); background: var(--color-primary-bright); color: var(--color-preview); }
.stage-disconnected-actions button:hover:not(:disabled) { filter: brightness(1.12); }
.stage-disconnected-actions button:disabled { opacity: .45; cursor: not-allowed; }
.stage-source { position: absolute; z-index: 9; top: var(--space-4); right: var(--space-4); display: inline-flex; align-items: center; gap: var(--space-2); min-height: 32px; padding: 0 var(--space-2h); border: var(--border-w) solid hsl(0 0% 98% / 24%); background: var(--color-overlay); color: var(--color-video-ink); font-size: var(--text-xs); font-weight: 600; cursor: pointer; transition: border-color 180ms, background 180ms, color 180ms; }
.stage-source:hover { border-color: var(--color-primary-bright); background: hsl(220 30% 12% / 92%); color: var(--color-primary-bright); }
.stage-source:active { background: hsl(220 30% 18% / 92%); }
.stage-source svg { width: 16px; height: 16px; }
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
.stage-chip-row.is-dim { color: hsl(220 8% 56%); }
.stage-overlay { position: absolute; inset: 0; z-index: 5; width: 100%; height: 100%; pointer-events: none; }
.stage-scan-fill { fill: hsl(2 88% 58% / 8%); stroke: var(--color-primary-bright); stroke-width: 2; stroke-dasharray: 10 6; vector-effect: non-scaling-stroke; }
.stage-scan-label { fill: var(--color-primary-bright); font-family: var(--font-mono); font-weight: 600; paint-order: stroke; stroke: hsl(220 30% 8% / 72%); stroke-width: 5px; }
.stage-detect-box { fill: hsl(2 88% 58% / 10%); stroke: var(--color-primary-bright); stroke-width: 2; vector-effect: non-scaling-stroke; }
.stage-detect-box.is-failed { fill: none; stroke: var(--color-video-muted); stroke-dasharray: 6 4; }
.stage-detect-label { fill: var(--color-primary-bright); font-family: var(--font-mono); font-weight: 600; paint-order: stroke; stroke: hsl(220 30% 8% / 72%); stroke-width: 5px; }
.stage-detect-label.is-failed { fill: var(--color-video-muted); font-weight: 400; }
.stage-alert { position: absolute; top: 60px; left: 50%; transform: translateX(-50%); z-index: 8; display: flex; align-items: flex-start; gap: var(--space-2); width: max-content; max-width: 520px; padding: var(--space-2) var(--space-2h); background: var(--color-overlay); border-left: 2px solid var(--color-record); color: var(--color-video-ink); font-size: var(--text-xs); }
.stage-alert i { flex: none; width: 8px; height: 8px; margin-top: 5px; background: var(--color-record); }
.stage-alert p { flex: 1; overflow-wrap: anywhere; }
.stage-alert-close { flex: none; border: 0; background: none; padding: 0 2px; color: var(--color-video-muted); font-size: 14px; line-height: 1; cursor: pointer; }
.stage-meta { position: absolute; right: var(--space-4); bottom: var(--space-4); left: var(--space-4); display: flex; justify-content: space-between; gap: var(--space-3); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); text-shadow: 0 1px 3px var(--color-preview); pointer-events: none; }
.stage-meta-left { display: flex; align-items: center; gap: var(--space-2); }
.stage-meta-left i { width: 1px; height: 12px; background: var(--color-video-muted); }
.stage-meta b { font-weight: 500; font-variant-numeric: tabular-nums; }
.stage-transport { position: absolute; bottom: 44px; left: 50%; transform: translateX(-50%); z-index: 9; display: flex; align-items: stretch; background: var(--color-overlay); border: 1px solid hsl(220 30% 8% / 40%); }
.stage-tp { display: flex; align-items: center; gap: var(--space-2h); min-height: 56px; padding: 0 var(--space-4); border: 0; background: transparent; color: var(--color-video-muted); cursor: pointer; transition: background 180ms, color 180ms; }
.stage-tp:hover:not(:disabled) { background: hsl(220 30% 18% / 80%); color: var(--color-video-ink); }
.stage-tp:disabled { opacity: .45; cursor: not-allowed; }
.stage-tp svg { width: 20px; height: 20px; flex: none; }
.stage-tp-text { display: flex; flex-direction: column; align-items: flex-start; line-height: 1.3; }
.stage-tp-text b { font-size: var(--text-xs); font-weight: 650; color: var(--color-video-ink); }
.stage-tp-text i { font-style: normal; font: 500 var(--text-xs)/1.2 var(--font-mono); color: var(--color-video-muted); font-variant-numeric: tabular-nums; }
.stage-tp.is-on .stage-tp-text i { color: var(--color-primary-bright); }
.stage-tp-divider { width: 1px; background: hsl(0 0% 98% / 14%); }
.stage-empty { position: absolute; inset: 0; z-index: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; padding: var(--space-4); color: var(--color-video-ink); text-align: center; }
.stage-empty-icon { display: grid; place-items: center; width: 64px; height: 64px; margin-bottom: var(--space-3); border: 1px solid var(--color-video-muted); color: var(--color-primary-bright); }
.stage-empty-icon svg { width: 32px; height: 32px; }
.stage-empty h2 { font: 600 var(--text-lg)/1.4 var(--font-display); }
.stage-empty p { margin-top: var(--space-2); color: var(--color-video-muted); font-size: var(--text-sm); }
@keyframes stage-blink { 50% { opacity: .15; } }
</style>
