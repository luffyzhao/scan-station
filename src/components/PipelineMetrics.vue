<script setup lang="ts">
// 采集管道指标：已捕获/已编码/已丢弃与编码链路标签。
defineProps<{
  capturedFrames: number;
  encodedFrames: number;
  droppedFrames: number;
  droppedRate: string;
}>();
</script>

<template>
  <div class="app-pipeline">
    <header class="app-detail-head"><div class="app-panel-title"><span>06</span><h2>采集管道</h2></div><span class="app-code">1S REFRESH</span></header>
    <div class="app-metrics">
      <div><span>已捕获</span><strong>{{ capturedFrames.toLocaleString("zh-CN") }}</strong><small>FRAMES</small></div>
      <div><span>已编码</span><strong>{{ encodedFrames.toLocaleString("zh-CN") }}</strong><small>FRAMES</small></div>
      <div><span>已丢弃</span><strong>{{ droppedFrames }}</strong><small>{{ droppedRate }}</small></div>
    </div>
    <p><span>RGB24</span><i></i><span>SWSCALE</span><i></i><span>LIBX264</span></p>
  </div>
</template>

<style scoped>
.app-metrics { display: grid; grid-template-columns: repeat(3, 1fr); padding: var(--space-3); }
.app-metrics > div { display: flex; flex-direction: column; gap: var(--space-1); padding-left: var(--space-3); border-left: var(--border-w) solid var(--color-line); }
.app-metrics > div:first-child { padding-left: 0; border-left: 0; }
.app-metrics span { color: var(--color-ink-2); font-size: var(--text-xs); }
.app-metrics strong { font: 600 var(--text-lg)/1.3 var(--font-mono); font-variant-numeric: tabular-nums; }
.app-metrics small { color: var(--color-ink-3); font: var(--text-xs)/1 var(--font-mono); }
.app-pipeline > p { display: flex; align-items: center; justify-content: center; gap: var(--space-2); padding: 0 var(--space-3) var(--space-3); color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.app-pipeline > p i { flex: 1; max-width: 32px; height: 1px; background: var(--color-primary); }
</style>
