<script setup lang="ts">
import type { Operation } from "../types";

// 条码监听面板：模型参数、YOLO/ROI 统计与启停。识别区固定居中 640×640，无需配置。
const props = defineProps<{
  monitorRunning: boolean;
  monitorStateText: string;
  monitorConfigLocked: boolean;
  busy: boolean;
  cameraOpen: boolean;
  operation: Operation;
  modeText: string;
  inferenceFrames: number;
  roiFrames: number;
  yoloSkipped: number;
  triggerReason?: string | null;
  lastError?: string | null;
  showScanWindow: boolean;
}>();
const emit = defineEmits<{ start: []; stop: [] }>();

const modelPath = defineModel<string>("modelPath", { required: true });
const confidence = defineModel<number>("confidence", { required: true });
const iou = defineModel<number>("iou", { required: true });
</script>

<template>
  <section class="app-control-section" aria-labelledby="monitor-title">
    <header class="app-control-head">
      <div class="app-panel-title"><span>04</span><h2 id="monitor-title">条码监听</h2></div>
      <span class="app-monitor-state" :class="{ 'is-running': monitorRunning }"><i aria-hidden="true"></i>{{ monitorStateText }}</span>
    </header>
    <div class="app-field"><label for="monitor-model-path">ONNX 模型路径</label><input id="monitor-model-path" v-model="modelPath" type="text" :disabled="monitorConfigLocked" placeholder="models/barcode-yolo.onnx"></div>
    <div class="app-monitor-params">
      <div class="app-field"><label for="monitor-confidence">置信度阈值</label><input id="monitor-confidence" v-model.number="confidence" type="number" min="0" max="1" step="0.05" :disabled="monitorConfigLocked"></div>
      <div class="app-field"><label for="monitor-iou">IoU 阈值</label><input id="monitor-iou" v-model.number="iou" type="number" min="0" max="1" step="0.05" :disabled="monitorConfigLocked"></div>
    </div>
    <p v-if="showScanWindow" class="app-scan-hint">识别区固定居中，每维上限 640px；小分辨率整幅送检。</p>
    <div class="app-monitor-stats" aria-label="监听处理统计">
      <span>模式 <strong>{{ modeText }}</strong></span><span>YOLO <strong>{{ inferenceFrames }}</strong></span><span>ROI <strong>{{ roiFrames }}</strong></span><span>跳过 <strong>{{ yoloSkipped }}</strong></span>
    </div>
    <div class="app-monitor-bottom">
      <span :title="`高分辨率只把识别区送 YOLO，健康 Track 帧只做 ROI 解码跟踪；空场景自动退避。最近触发：${triggerReason ?? '—'}`">识别区 YOLO + ROI 跟踪</span>
      <button v-if="!monitorRunning" class="app-button app-button-primary" type="button" :disabled="busy || !cameraOpen" @click="emit('start')">{{ operation === "monitor-start" ? "正在启动…" : "启动监听" }}</button>
      <button v-else class="app-button app-button-stop" type="button" :disabled="busy" @click="emit('stop')">{{ operation === "monitor-stop" ? "正在停止…" : "停止监听" }}</button>
    </div>
    <p v-if="lastError" class="app-inline-error" role="alert">{{ lastError }}</p>
  </section>
</template>

<style scoped>
.app-monitor-state { display: flex; align-items: center; gap: var(--space-1); color: var(--color-ink-2); font-size: var(--text-xs); }
.app-monitor-state i { width: 6px; height: 6px; background: var(--color-ink-3); }
.app-monitor-state.is-running i { background: var(--color-primary); }
.app-monitor-params { display: grid; grid-template-columns: 1fr 1fr; gap: var(--space-2h); }
.app-monitor-params input { font-family: var(--font-mono); }
.app-scan-hint { margin: var(--space-1) 0 0; color: var(--color-ink-3); font-size: var(--text-xs); }
.app-monitor-stats { display: flex; flex-wrap: wrap; gap: var(--space-2) var(--space-3); margin-block: var(--space-2); color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.app-monitor-stats strong { margin-left: var(--space-1); color: var(--color-ink-2); font-weight: 500; }
.app-monitor-bottom { display: flex; align-items: center; justify-content: space-between; gap: var(--space-2); }
.app-monitor-bottom > span { color: var(--color-ink-3); font-size: var(--text-xs); }
</style>
