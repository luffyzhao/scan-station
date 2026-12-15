<script setup lang="ts">
import { computed } from "vue";
import type { BarcodeDetection, Operation } from "../types";

// 实时预览面板：MJPEG 预览图、HUD、CAM/REC/采集指标标签、空状态、
// 高分辨率识别区与检测框两层 SVG 叠加（viewBox 均为原图像素坐标）。
const props = defineProps<{
  previewUrl: string;
  /** 帧真实宽高，作为识别区 SVG 的 viewBox，保证与 object-fit: contain 的图像严格对齐。 */
  frameWidth: number;
  frameHeight: number;
  /** 检测框（原图像素坐标），与 <img> 的 object-fit: contain 对齐叠加。 */
  detections: BarcodeDetection[];
  deviceName: string;
  cameraOpen: boolean;
  canOpen: boolean;
  busy: boolean;
  operation: Operation;
  isRecording: boolean;
  recordingClockText: string;
  previewTimestamp: string;
  formatLabel: string;
  frameText: string;
  lastInferenceText: string;
  capturedFrames: number;
  encodedFrames: number;
  droppedFrames: number;
  showScanWindow: boolean;
}>();
const emit = defineEmits<{
  open: [];
}>();

/** YOLO 识别区每维上限（与后端 MAX_SCAN_WINDOW 一致）。 */
const MAX_SCAN_WINDOW = 640;

/** 固定居中的识别区（帧像素坐标，viewBox 坐标系）：逐维取 min(640, 帧尺寸)。 */
const windowPx = computed(() => {
  const width = Math.min(MAX_SCAN_WINDOW, props.frameWidth);
  const height = Math.min(MAX_SCAN_WINDOW, props.frameHeight);
  return {
    x: (props.frameWidth - width) / 2,
    y: (props.frameHeight - height) / 2,
    width,
    height,
  };
});

/** 识别区标签字号：viewBox 随帧分辨率缩放，字号按帧尺寸等比取值。 */
const labelSize = computed(
  () => Math.max(props.frameWidth, props.frameHeight) * 0.024,
);

function polygonPoints(detection: BarcodeDetection): string {
  return detection.corners?.map(([x, y]) => `${x},${y}`).join(" ") ?? "";
}
</script>

<template>
  <section class="app-panel app-preview" aria-labelledby="preview-title">
    <header class="app-panel-head">
      <div class="app-panel-title">
        <span>01</span><h1 id="preview-title">实时预览</h1>
        <span class="app-live-tag" :class="{ 'is-recording': isRecording }">{{ isRecording ? "REC" : cameraOpen ? "LIVE" : "IDLE" }}</span>
      </div>
      <span class="app-tech-label">{{ formatLabel }}</span>
    </header>

    <div class="app-stage">
      <template v-if="previewUrl">
        <img class="app-video" :src="previewUrl" alt="摄像头实时预览">
        <div class="app-video-shade" aria-hidden="true"></div>
        <div class="app-stage-hud" aria-hidden="true"><i></i><i></i><i></i><i></i></div>
        <div class="app-camera-tag"><span>CAM 01</span><strong>{{ deviceName }}</strong></div>
        <div v-if="isRecording" class="app-recording-tag"><span aria-hidden="true"></span>REC <b>{{ recordingClockText }}</b></div>
        <div class="app-metrics-tag" aria-label="采集管道指标">
          <span>已捕获<b>{{ capturedFrames.toLocaleString("zh-CN") }}</b></span>
          <span>已编码<b>{{ encodedFrames.toLocaleString("zh-CN") }}</b></span>
          <span>已丢弃<b>{{ droppedFrames }}</b></span>
        </div>
        <div class="app-stage-meta"><span>RGB24 → H.264</span><span>{{ previewTimestamp }}</span></div>
        <svg
          v-if="detections.length && frameWidth > 0 && frameHeight > 0"
          class="app-detection-overlay"
          :viewBox="`0 0 ${frameWidth} ${frameHeight}`"
          preserveAspectRatio="xMidYMid meet"
          aria-hidden="true"
        >
          <g v-for="(detection, index) in detections" :key="index">
            <polygon
              v-if="detection.corners?.length === 4"
              :class="detection.text ? 'app-detection-box' : 'app-detection-box is-failed'"
              :points="polygonPoints(detection)"
            />
            <rect
              v-else
              :class="detection.text ? 'app-detection-box' : 'app-detection-box is-failed'"
              :x="detection.x"
              :y="detection.y"
              :width="detection.width"
              :height="detection.height"
            />
          </g>
        </svg>
        <svg
          v-if="showScanWindow && frameWidth > 0 && frameHeight > 0"
          class="app-scan-window"
          :viewBox="`0 0 ${frameWidth} ${frameHeight}`"
          preserveAspectRatio="xMidYMid meet"
          aria-label="识别区"
        >
          <rect
            class="app-scan-fill"
            :x="windowPx.x"
            :y="windowPx.y"
            :width="windowPx.width"
            :height="windowPx.height"
          />
          <text
            class="app-scan-label"
            :x="windowPx.x + windowPx.width / 2"
            :y="windowPx.y + labelSize * 1.4"
            :font-size="labelSize"
          >{{ windowPx.width }}×{{ windowPx.height }}</text>
        </svg>
      </template>
      <div v-else class="app-empty">
        <span class="app-empty-icon" aria-hidden="true">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/><circle cx="10" cy="10.5" r="2.5"/></svg>
        </span>
        <h2>{{ cameraOpen ? "正在等待预览画面" : "预览尚未开启" }}</h2>
        <p>{{ cameraOpen ? "采集链路已建立，收到首帧后自动显示。" : "选择设备与采集格式，建立本地画面链路。" }}</p>
        <button v-if="!cameraOpen" class="app-button app-button-primary" type="button" :disabled="busy || !canOpen" @click="emit('open')">
          {{ operation === "open" ? "正在打开…" : "打开摄像头" }}
        </button>
      </div>
    </div>

    <footer class="app-preview-foot">
      <span>
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        <span>{{ deviceName || "未选择摄像头" }}</span>
      </span>
      <span class="app-frame">FRAME <b>{{ frameText }}</b><i></i><span>{{ lastInferenceText }}</span></span>
    </footer>
  </section>
</template>

<style scoped>
.app-preview { min-width: 0; overflow: hidden; }
.app-panel-head { display: flex; align-items: center; justify-content: space-between; gap: var(--space-2h); min-height: 52px; padding-inline: var(--space-3); }
.app-live-tag { padding: 2px 6px; border: 1px solid var(--color-primary); color: var(--color-accent-ink); font: 600 var(--text-xs)/1.4 var(--font-mono); letter-spacing: .08em; }
.app-live-tag.is-recording { background: var(--color-primary); color: var(--color-on-primary); }
.app-tech-label { color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); white-space: nowrap; }
.app-stage { position: relative; isolation: isolate; overflow: hidden; aspect-ratio: auto; height: 822px; background: var(--color-preview); }
/* 预览保留原始彩色画面，不再置灰。 */
.app-video { width: 100%; height: 100%; object-fit: contain; }
/* 渐变遮罩降低透明度，保证条码区域亮度足够识别。 */
.app-video-shade { position: absolute; inset: 0; background: linear-gradient(180deg, hsl(220 30% 5% / 16%), transparent 24%, transparent 78%, hsl(220 30% 5% / 24%)); pointer-events: none; }
.app-stage-hud { position: absolute; inset: var(--space-3); pointer-events: none; }
.app-stage-hud i { position: absolute; width: 24px; height: 24px; border-color: var(--color-primary); border-style: solid; }
.app-stage-hud i:nth-child(1) { top: 0; left: 0; border-width: 1px 0 0 1px; }
.app-stage-hud i:nth-child(2) { top: 0; right: 0; border-width: 1px 1px 0 0; }
.app-stage-hud i:nth-child(3) { bottom: 0; left: 0; border-width: 0 0 1px 1px; }
.app-stage-hud i:nth-child(4) { right: 0; bottom: 0; border-width: 0 1px 1px 0; }
.app-camera-tag, .app-recording-tag { position: absolute; top: var(--space-4); display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); }
.app-camera-tag { left: var(--space-4); }
.app-camera-tag span { color: var(--color-primary-bright); }
.app-camera-tag strong { max-width: 280px; overflow: hidden; font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.app-recording-tag { right: var(--space-4); }
.app-recording-tag > span { width: 7px; height: 7px; border-radius: 50%; background: var(--color-record); }
.app-recording-tag b { font-weight: 500; font-variant-numeric: tabular-nums; }
/* 采集指标 HUD：与 CAM/REC 标签同款遮罩底，顶部居中；不拦截识别区拖拽事件。 */
.app-metrics-tag { position: absolute; top: var(--space-4); left: 50%; transform: translateX(-50%); display: flex; align-items: center; gap: var(--space-2h); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); white-space: nowrap; pointer-events: none; }
.app-metrics-tag span { display: inline-flex; align-items: baseline; gap: var(--space-1); color: var(--color-video-muted); }
.app-metrics-tag b { color: var(--color-video-ink); font-weight: 600; font-variant-numeric: tabular-nums; }
.app-stage-meta { position: absolute; right: var(--space-4); bottom: var(--space-3); left: var(--space-4); display: flex; justify-content: space-between; color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); text-shadow: 0 1px 3px var(--color-preview); }
.app-preview-foot { display: flex; align-items: center; justify-content: space-between; gap: var(--space-3); min-height: 44px; padding-inline: var(--space-3); color: var(--color-ink-2); font-size: var(--text-xs); }
.app-preview-foot > span { display: flex; align-items: center; gap: var(--space-2); min-width: 0; }
.app-preview-foot svg { width: 16px; height: 16px; flex: none; }
.app-frame { font-family: var(--font-mono); white-space: nowrap; }
.app-frame b { color: var(--color-ink); font-weight: 500; font-variant-numeric: tabular-nums; }
.app-frame i { width: 1px; height: 12px; background: var(--color-line); }
.app-empty { position: absolute; inset: 0; display: flex; flex-direction: column; align-items: center; justify-content: center; padding: var(--space-4); color: var(--color-video-ink); text-align: center; }
.app-empty-icon { display: grid; place-items: center; width: 64px; height: 64px; margin-bottom: var(--space-3); border: 1px solid var(--color-video-muted); color: var(--color-primary-bright); }
.app-empty-icon svg { width: 32px; height: 32px; }
.app-empty h2 { font: 600 var(--text-lg)/1.4 var(--font-display); }
.app-empty p { margin: var(--space-2) 0 var(--space-4); color: var(--color-video-muted); font-size: var(--text-sm); }
/* 识别区叠加层：与预览图同坐标系（viewBox = 帧真实宽高），固定居中只读，不拦截指针事件。 */
.app-scan-window { position: absolute; inset: 0; z-index: 5; width: 100%; height: 100%; pointer-events: none; }
/* 检测框叠加层：与识别区同一套对齐方式（viewBox = 原图尺寸 + meet），样式沿用图片扫码面板。 */
.app-detection-overlay { position: absolute; inset: 0; z-index: 6; width: 100%; height: 100%; pointer-events: none; }
.app-detection-box { fill: hsl(2 88% 58% / 10%); stroke: var(--color-primary-bright); stroke-width: 2; vector-effect: non-scaling-stroke; }
.app-detection-box.is-failed { fill: none; stroke: var(--color-video-muted); stroke-dasharray: 6 4; }
.app-scan-fill { fill: hsl(2 88% 58% / 8%); stroke: var(--color-primary-bright); stroke-width: 2; stroke-dasharray: 10 6; vector-effect: non-scaling-stroke; }
.app-scan-label { fill: var(--color-primary-bright); font-family: var(--font-mono); font-weight: 600; text-anchor: middle; }
</style>
