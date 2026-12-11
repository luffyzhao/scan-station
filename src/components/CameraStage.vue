<script setup lang="ts">
import { computed, onBeforeUnmount, ref } from "vue";
import type { Operation, ScanWindow } from "../types";

// 实时预览面板：预览图、HUD、CAM/REC 标签、空状态与高分辨率识别区 SVG 叠加。
const props = defineProps<{
  previewUrl: string;
  /** 帧真实宽高，作为识别区 SVG 的 viewBox，保证与 object-fit: contain 的图像严格对齐。 */
  frameWidth: number;
  frameHeight: number;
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
  scanWindow: ScanWindow;
  showScanWindow: boolean;
  /** 监听运行中锁定识别区，禁止拖动/缩放。 */
  scanWindowLocked: boolean;
}>();
const emit = defineEmits<{
  open: [];
  "update:scanWindow": [value: ScanWindow];
}>();

// ---- 识别区拖动/缩放 ----

type DragMode = "move" | "n" | "s" | "e" | "w" | "nw" | "ne" | "sw" | "se";

interface DragState {
  mode: DragMode;
  startX: number;
  startY: number;
  /** 拖动起始时的识别区（帧像素坐标）。 */
  origin: { x: number; y: number; width: number; height: number };
}

const svgRef = ref<SVGSVGElement | null>(null);
const drag = ref<DragState | null>(null);

/** 识别区的帧像素坐标（viewBox 坐标系）。 */
const windowPx = computed(() => ({
  x: props.scanWindow.x * props.frameWidth,
  y: props.scanWindow.y * props.frameHeight,
  width: props.scanWindow.width * props.frameWidth,
  height: props.scanWindow.height * props.frameHeight,
}));

const handleSize = computed(
  () => Math.max(props.frameWidth, props.frameHeight) * 0.018,
);

const HANDLE_CURSORS: Record<DragMode, string> = {
  move: "move",
  n: "ns-resize",
  s: "ns-resize",
  e: "ew-resize",
  w: "ew-resize",
  nw: "nwse-resize",
  se: "nwse-resize",
  ne: "nesw-resize",
  sw: "nesw-resize",
};

/** 四角 + 四边中点控制点。 */
const handles = computed(() => {
  const { x, y, width, height } = windowPx.value;
  const positions: Array<[DragMode, number, number]> = [
    ["nw", x, y],
    ["n", x + width / 2, y],
    ["ne", x + width, y],
    ["e", x + width, y + height / 2],
    ["se", x + width, y + height],
    ["s", x + width / 2, y + height],
    ["sw", x, y + height],
    ["w", x, y + height / 2],
  ];
  return positions.map(([mode, cx, cy]) => ({
    mode,
    x: cx - handleSize.value / 2,
    y: cy - handleSize.value / 2,
    cursor: HANDLE_CURSORS[mode],
  }));
});

const clamp = (value: number, min: number, max: number) =>
  Math.min(max, Math.max(min, value));

/** 指针坐标 → SVG viewBox（帧像素）坐标，自动处理 contain 留白。 */
function toFramePoint(event: PointerEvent) {
  const svg = svgRef.value;
  const matrix = svg?.getScreenCTM();
  if (!svg || !matrix) return null;
  const point = new DOMPoint(event.clientX, event.clientY).matrixTransform(
    matrix.inverse(),
  );
  return { x: point.x, y: point.y };
}

function startDrag(mode: DragMode, event: PointerEvent) {
  if (props.scanWindowLocked) return;
  const point = toFramePoint(event);
  if (!point) return;
  drag.value = { mode, startX: point.x, startY: point.y, origin: { ...windowPx.value } };
  window.addEventListener("pointermove", onDrag);
  window.addEventListener("pointerup", endDrag);
  event.preventDefault();
  event.stopPropagation();
}

function onDrag(event: PointerEvent) {
  const current = drag.value;
  if (!current) return;
  const point = toFramePoint(event);
  if (!point) return;
  const dx = point.x - current.startX;
  const dy = point.y - current.startY;
  const frameW = props.frameWidth;
  const frameH = props.frameHeight;
  // 最小尺寸：帧宽高的 5%，避免缩成不可见的点。
  const minW = frameW * 0.05;
  const minH = frameH * 0.05;
  let { x, y, width, height } = current.origin;
  const mode = current.mode;
  if (mode === "move") {
    x = clamp(x + dx, 0, frameW - width);
    y = clamp(y + dy, 0, frameH - height);
  } else {
    if (mode.includes("w")) {
      const nextX = clamp(x + dx, 0, x + width - minW);
      width += x - nextX;
      x = nextX;
    }
    if (mode.includes("e")) width = clamp(width + dx, minW, frameW - x);
    if (mode.includes("n")) {
      const nextY = clamp(y + dy, 0, y + height - minH);
      height += y - nextY;
      y = nextY;
    }
    if (mode.includes("s")) height = clamp(height + dy, minH, frameH - y);
  }
  emit("update:scanWindow", {
    x: x / frameW,
    y: y / frameH,
    width: width / frameW,
    height: height / frameH,
  });
}

function endDrag() {
  drag.value = null;
  window.removeEventListener("pointermove", onDrag);
  window.removeEventListener("pointerup", endDrag);
}

// 拖拽中途组件卸载时移除全局监听，避免泄漏。
onBeforeUnmount(endDrag);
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
        <div class="app-stage-meta"><span>RGB24 → H.264</span><span>{{ previewTimestamp }}</span></div>
        <svg
          v-if="showScanWindow && frameWidth > 0 && frameHeight > 0"
          ref="svgRef"
          class="app-scan-window"
          :class="{ 'is-locked': scanWindowLocked }"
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
            @pointerdown="startDrag('move', $event)"
          />
          <template v-if="!scanWindowLocked">
            <rect
              v-for="handle in handles"
              :key="handle.mode"
              class="app-scan-handle"
              :x="handle.x"
              :y="handle.y"
              :width="handleSize"
              :height="handleSize"
              :style="{ cursor: handle.cursor }"
              @pointerdown="startDrag(handle.mode, $event)"
            />
          </template>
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
.app-stage { position: relative; isolation: isolate; overflow: hidden; aspect-ratio: 16 / 9; background: var(--color-preview); }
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
/* 识别区叠加层：与预览图同坐标系（viewBox = 帧真实宽高），不干扰后端烧录的检测框。 */
.app-scan-window { position: absolute; inset: 0; z-index: 5; width: 100%; height: 100%; pointer-events: none; }
.app-scan-fill { fill: hsl(2 88% 58% / 8%); stroke: var(--color-primary-bright); stroke-width: 2; stroke-dasharray: 10 6; vector-effect: non-scaling-stroke; pointer-events: all; cursor: move; }
.app-scan-window.is-locked .app-scan-fill { fill: hsl(2 88% 58% / 5%); stroke-dasharray: 4 6; pointer-events: none; cursor: default; }
.app-scan-handle { fill: var(--color-primary-bright); stroke: var(--color-video-ink); stroke-width: 1.5; vector-effect: non-scaling-stroke; pointer-events: all; }
</style>
