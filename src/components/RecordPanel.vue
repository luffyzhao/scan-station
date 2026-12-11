<script setup lang="ts">
import type { Operation } from "../types";

// 录制输出面板：计时、开始/停止、输出路径与打开文件。
defineProps<{
  recordingClockText: string;
  recordingCaption: string;
  isRecording: boolean;
  canStart: boolean;
  busy: boolean;
  operation: Operation;
  outputPath?: string | null;
  openingPath: boolean;
}>();
const emit = defineEmits<{ start: []; stop: []; openFile: [] }>();
</script>

<template>
  <section class="app-control-section app-record-section" aria-labelledby="record-title">
    <header class="app-control-head"><div class="app-panel-title"><span>03</span><h2 id="record-title">录制输出</h2></div><span class="app-code">MP4 / H.264</span></header>
    <div class="app-record-row">
      <div class="app-record-time"><strong>{{ recordingClockText }}</strong><span>{{ recordingCaption }}</span></div>
      <button v-if="!isRecording" class="app-button app-button-primary" type="button" :disabled="busy || !canStart" @click="emit('start')">
        <span class="app-record-dot" aria-hidden="true"></span>{{ operation === "start" ? "正在开始…" : "开始录制" }}
      </button>
      <button v-else class="app-button app-button-stop" type="button" :disabled="busy" @click="emit('stop')">
        <span class="app-stop-icon" aria-hidden="true"></span>{{ operation === "stop" ? "正在停止…" : "停止" }}
      </button>
    </div>
    <div class="app-output">
      <code :title="outputPath ?? undefined">{{ outputPath ?? "尚未生成录制文件" }}</code>
      <button class="app-icon-button" type="button" :disabled="!outputPath || openingPath || isRecording" aria-label="打开最近录制文件" title="打开文件" @click="emit('openFile')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M3 7v11a2 2 0 0 0 2 2h14a2 2 0 0 0 2-2V9a2 2 0 0 0-2-2h-7l-2-3H5a2 2 0 0 0-2 2v1Z"/><path d="M3 9h18"/></svg>
      </button>
    </div>
  </section>
</template>

<style scoped>
.app-record-section { background: var(--color-surface); }
.app-record-row { display: flex; align-items: center; justify-content: space-between; gap: var(--space-3); }
.app-record-time { display: flex; min-width: 0; flex-direction: column; }
.app-record-time strong { font: 600 var(--text-xl)/1.2 var(--font-mono); letter-spacing: -.04em; font-variant-numeric: tabular-nums; }
.app-record-time span { margin-top: var(--space-1); overflow: hidden; color: var(--color-ink-3); font-size: var(--text-xs); text-overflow: ellipsis; white-space: nowrap; }
.app-record-dot { width: 8px; height: 8px; border-radius: 50%; background: currentColor; }
.app-stop-icon { width: 8px; height: 8px; background: currentColor; }
.app-output { display: flex; align-items: center; gap: var(--space-2); margin-top: var(--space-2); padding-top: var(--space-2); border-top: 1px solid var(--color-line); }
.app-output code { flex: 1; min-width: 0; overflow: hidden; color: var(--color-ink-2); font: var(--text-xs)/1.5 var(--font-mono); text-overflow: ellipsis; white-space: nowrap; }
</style>
