<script setup lang="ts">
import { computed } from "vue";
import type { BarcodeDetection } from "../types";

// 检测列表：最近一帧的条码识别结果。
const props = defineProps<{
  detections: BarcodeDetection[];
  monitorRunning: boolean;
}>();

const detectionCount = computed(() => String(props.detections.length).padStart(2, "0"));
</script>

<template>
  <div class="app-detections">
    <header class="app-detail-head"><div class="app-panel-title"><span>05</span><h2>检测列表</h2><b>{{ detectionCount }}</b></div><span class="app-code">最近一帧</span></header>
    <div v-if="detections.length" class="app-table-wrap">
      <table>
        <thead><tr><th>识别文本</th><th>格式</th><th>类别</th><th>置信度</th><th>位置 X / Y</th><th>尺寸 W × H</th><th>解码</th></tr></thead>
        <tbody>
          <tr v-for="(detection, index) in detections" :key="`${detection.classId}-${index}`">
            <td class="app-barcode-text"><strong :title="detection.text ?? undefined">{{ detection.text || "—" }}</strong><span v-if="detection.duplicate" class="app-duplicate">重复</span><span v-else-if="detection.stale" class="app-duplicate">旧值</span><small v-if="detection.decodeError" class="app-decode-error">{{ detection.decodeError }}</small></td>
            <td>{{ detection.format || "—" }}</td>
            <td><span class="app-class-marker"></span>{{ detection.className }} <small>#{{ detection.classId }}</small></td>
            <td>{{ (detection.confidence * 100).toFixed(1) }}%</td><td>{{ detection.x }} / {{ detection.y }}</td><td>{{ detection.width }} × {{ detection.height }}</td><td>{{ detection.decodeLatencyMs != null ? `${detection.decodeLatencyMs} ms` : "—" }}</td>
          </tr>
        </tbody>
      </table>
    </div>
    <div v-else class="app-no-detections"><strong>{{ monitorRunning ? "当前帧未检测到条码" : "暂无检测结果" }}</strong><span>{{ monitorRunning ? "监听正在运行，检测结果会自动刷新。" : "开启摄像头与条码监听后，检测数据会显示在这里。" }}</span></div>
  </div>
</template>

<style scoped>
.app-table-wrap { overflow-x: auto; }
table { width: 100%; border-collapse: collapse; font-size: var(--text-xs); white-space: nowrap; }
th, td { height: 40px; padding: 0 var(--space-2h); border-bottom: var(--border-w) solid var(--color-line); text-align: left; }
th { background: var(--color-surface-2); color: var(--color-ink-3); font-weight: 550; }
td { color: var(--color-ink-2); font-family: var(--font-mono); font-variant-numeric: tabular-nums; }
td:first-child, td:nth-child(3) { color: var(--color-ink); font-family: var(--font-body); }
tbody tr:last-child td { border-bottom: 0; }
tbody tr { transition: background 180ms; }
tbody tr:hover { background: var(--color-surface-2); }
td small { color: var(--color-ink-3); }
.app-barcode-text { max-width: 220px; }
.app-barcode-text > strong { display: block; overflow: hidden; font-weight: 600; text-overflow: ellipsis; }
.app-duplicate { margin-left: var(--space-2); padding: 1px var(--space-1); border: 1px solid var(--color-line); color: var(--color-ink-3); font-size: var(--text-xs); }
.app-decode-error { display: block; margin-top: var(--space-1); color: var(--color-accent-ink); white-space: normal; }
.app-class-marker { display: inline-block; width: 6px; height: 6px; margin-right: var(--space-2); background: var(--color-primary); }
.app-no-detections { display: flex; min-height: 120px; flex-direction: column; align-items: center; justify-content: center; gap: var(--space-2); padding: var(--space-3); color: var(--color-ink-2); text-align: center; }
.app-no-detections strong { font-size: var(--text-sm); }
.app-no-detections span { color: var(--color-ink-3); font-size: var(--text-xs); }
</style>
