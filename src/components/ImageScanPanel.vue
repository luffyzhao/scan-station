<script setup lang="ts">
import { computed, useTemplateRef } from "vue";
import type { BarcodeDetection, ImageScanResult } from "../types";

// 图片扫码面板：上传静态图片 → YOLO 全图检测 → ROI 解码，结果叠加在预览图上。
const props = defineProps<{
  previewUrl: string;
  fileName: string;
  scanning: boolean;
  result: ImageScanResult | null;
  errorMessage: string;
  detections: BarcodeDetection[];
  decodedCount: number;
  canRescan: boolean;
}>();
const emit = defineEmits<{ pick: [file: File]; rescan: [] }>();

const fileInput = useTemplateRef<HTMLInputElement>("fileInput");

/** 框内序号字体随图缩放，保证小图可读、大图不糊。 */
const labelSize = computed(() =>
  props.result ? Math.max(props.result.width, props.result.height) * 0.022 : 16,
);

const stateText = computed(() => {
  if (props.scanning) return "解析中";
  if (props.result) return "已完成";
  return "待上传";
});

function polygonPoints(detection: BarcodeDetection): string {
  return detection.corners?.map(([x, y]) => `${x},${y}`).join(" ") ?? "";
}

function onFileChange(event: Event) {
  const input = event.target as HTMLInputElement;
  const file = input.files?.[0];
  if (file) emit("pick", file);
  // 清空 value：允许连续选择同一文件触发重扫。
  input.value = "";
}
</script>

<template>
  <section class="app-control-section" aria-labelledby="image-scan-title">
    <header class="app-control-head">
      <div class="app-panel-title"><span>05</span><h2 id="image-scan-title">图片扫码</h2></div>
      <span class="app-scan-state" :class="{ 'is-busy': scanning }"><i aria-hidden="true"></i>{{ stateText }}</span>
    </header>

    <div v-if="previewUrl" class="app-image-stage">
      <img class="app-image-preview" :src="previewUrl" :alt="fileName">
      <svg
        v-if="result"
        class="app-image-overlay"
        :viewBox="`0 0 ${result.width} ${result.height}`"
        preserveAspectRatio="none"
        aria-hidden="true"
      >
        <g v-for="(detection, index) in detections" :key="index">
          <polygon
            v-if="detection.corners?.length === 4"
            :class="detection.text ? 'app-image-box' : 'app-image-box is-failed'"
            :points="polygonPoints(detection)"
          />
          <rect
            v-else
            :class="detection.text ? 'app-image-box' : 'app-image-box is-failed'"
            :x="detection.x"
            :y="detection.y"
            :width="detection.width"
            :height="detection.height"
          />
          <text
            class="app-image-box-label"
            :x="detection.x"
            :y="Math.max(detection.y - labelSize * 0.4, labelSize)"
            :font-size="labelSize"
          >{{ index + 1 }}</text>
        </g>
      </svg>
    </div>

    <p v-if="result" class="app-image-summary">
      检出 <strong>{{ detections.length }}</strong> 个 · 解码 <strong>{{ decodedCount }}</strong> 个 · YOLO <strong>{{ result.inferenceMs }} ms</strong>
    </p>
    <ul v-if="detections.length" class="app-image-results">
      <li v-for="(detection, index) in detections" :key="index">
        <b>{{ index + 1 }}</b>
        <span class="app-image-text" :title="detection.text ?? undefined">{{ detection.text || "—" }}</span>
        <small>{{ detection.format || detection.className }} · {{ (detection.confidence * 100).toFixed(0) }}%<template v-if="detection.decodeError"> · {{ detection.decodeError }}</template></small>
      </li>
    </ul>
    <p v-else-if="result" class="app-image-empty">整图未检测到条码。</p>

    <div class="app-image-actions">
      <button class="app-button app-button-primary" type="button" :disabled="scanning" @click="fileInput?.click()">
        {{ scanning ? "正在解析…" : previewUrl ? "重新选择图片" : "上传图片" }}
      </button>
      <button v-if="result || errorMessage" class="app-button app-button-ghost" type="button" :disabled="!canRescan" @click="emit('rescan')">重新解析</button>
    </div>
    <input ref="fileInput" type="file" accept="image/*" hidden @change="onFileChange">
    <p v-if="errorMessage" class="app-inline-error" role="alert">{{ errorMessage }}</p>
  </section>
</template>

<style scoped>
.app-scan-state { display: flex; align-items: center; gap: var(--space-1); color: var(--color-ink-2); font-size: var(--text-xs); }
.app-scan-state i { width: 6px; height: 6px; background: var(--color-ink-3); }
.app-scan-state.is-busy i { background: var(--color-primary); }
.app-image-stage { position: relative; overflow: hidden; margin-bottom: var(--space-2); background: var(--color-preview); }
.app-image-preview { display: block; width: 100%; max-height: 260px; object-fit: contain; }
.app-image-overlay { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; }
.app-image-box { fill: hsl(2 88% 58% / 10%); stroke: var(--color-primary-bright); stroke-width: 2; vector-effect: non-scaling-stroke; }
.app-image-box.is-failed { fill: none; stroke: var(--color-video-muted); stroke-dasharray: 6 4; }
.app-image-box-label { fill: var(--color-primary-bright); font-family: var(--font-mono); font-weight: 600; }
.app-image-summary { margin-block: var(--space-1) var(--space-2); color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.app-image-summary strong { color: var(--color-ink-2); font-weight: 500; }
.app-image-results { display: flex; flex-direction: column; gap: var(--space-1); margin: 0 0 var(--space-2); padding: 0; list-style: none; }
.app-image-results li { display: flex; align-items: baseline; gap: var(--space-2); min-width: 0; font-size: var(--text-xs); }
.app-image-results b { color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.app-image-text { overflow: hidden; color: var(--color-ink); font-weight: 500; text-overflow: ellipsis; white-space: nowrap; }
.app-image-results small { margin-left: auto; padding-left: var(--space-2); color: var(--color-ink-3); font-family: var(--font-mono); white-space: nowrap; }
.app-image-empty { margin-block: var(--space-1) var(--space-2); color: var(--color-ink-3); font-size: var(--text-xs); }
.app-image-actions { display: flex; gap: var(--space-2); }
.app-image-actions .app-button-primary { flex: 1; }
</style>
