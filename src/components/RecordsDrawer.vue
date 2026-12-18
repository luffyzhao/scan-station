<script setup lang="ts">
import { ref } from "vue";
import type { DetectionRecord, UploadSnapshot } from "../types";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{
  open: boolean;
  records: DetectionRecord[];
  upload?: UploadSnapshot;
}>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
useDialogFocus(() => props.open, root, () => emit("close"));
</script>

<template>
  <div class="drawer-layer" :class="{ 'is-open': open }" :inert="!open">
    <div class="drawer-backdrop" aria-hidden="true" @click="emit('close')"></div>
    <aside ref="root" class="drawer-root" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="drawer-title" :aria-hidden="!open">
      <header class="drawer-head">
        <div class="drawer-title"><span>03</span><h2 id="drawer-title">检测记录</h2><b>{{ records.length }}</b></div>
        <button class="ui-modal-close" data-autofocus type="button" aria-label="关闭检测记录" @click="emit('close')">×</button>
      </header>
      <div class="drawer-summary">
        <span>已上报 <strong>{{ upload?.uploaded ?? 0 }}</strong></span>
        <span>积压 <strong>{{ upload?.pending ?? 0 }}</strong></span>
        <span>失败 <strong>{{ upload?.failed ?? 0 }}</strong></span>
      </div>
      <ul v-if="records.length" class="drawer-list">
        <li v-for="record in records" :key="record.id" class="drawer-item">
          <div class="drawer-item-main"><code>{{ record.text ?? "—" }}</code><span class="drawer-badge" :class="record.ok ? 'is-ok' : 'is-fail'">{{ record.ok ? "已识别" : "解码失败" }}</span></div>
          <div class="drawer-item-meta"><span>{{ record.format ?? "条码" }}</span><span>置信 {{ record.confidence.toFixed(2) }}</span><time>{{ record.time }}</time></div>
          <p v-if="record.error" class="drawer-item-error">{{ record.error }}</p>
        </li>
      </ul>
      <div v-else class="drawer-empty">暂无检测记录 · 启动监听后识别结果将出现在这里</div>
      <footer class="drawer-foot"><span>去重窗口 3s · 仅本会话</span><span>最新在前</span></footer>
    </aside>
  </div>
</template>

<style scoped>
.drawer-layer { position: absolute; inset: 0; z-index: 70; overflow: hidden; pointer-events: none; }
.drawer-layer.is-open { pointer-events: auto; }
.drawer-backdrop { position: absolute; inset: 0; background: transparent; }
.drawer-root { position: absolute; top: 0; right: 0; bottom: 0; width: 400px; max-width: 92%; display: flex; flex-direction: column; visibility: hidden; border-left: var(--border-w) solid var(--color-ink); background: var(--color-surface); transform: translateX(100%); transition: transform 240ms cubic-bezier(0.16,1,0.3,1), visibility 0s linear 240ms; }
.drawer-root.is-open { visibility: visible; transform: translateX(0); transition: transform 240ms cubic-bezier(0.16,1,0.3,1), visibility 0s; }
.drawer-head { flex: none; display: flex; align-items: center; justify-content: space-between; gap: var(--space-2h); min-height: 52px; padding-inline: var(--space-3); border-bottom: var(--border-w) solid var(--color-line); }
.drawer-title { display: flex; align-items: center; gap: var(--space-2); }
.drawer-title > span { color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.drawer-title h2 { font: 650 var(--text-base)/1.3 var(--font-display); }
.drawer-title > b { display: inline-grid; place-items: center; min-width: 24px; height: 20px; padding-inline: var(--space-1); background: var(--color-surface-2); color: var(--color-ink-2); font: 500 var(--text-xs)/1 var(--font-mono); }
.drawer-summary { flex: none; display: flex; gap: var(--space-3); padding: var(--space-2) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.drawer-summary strong { margin-left: var(--space-1); color: var(--color-ink-2); font-weight: 500; }
.drawer-list { flex: 1; overflow-y: auto; list-style: none; padding: 0; }
.drawer-item { padding: var(--space-2) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); }
.drawer-item:hover { background: var(--color-surface-2); }
.drawer-item-main { display: flex; align-items: center; justify-content: space-between; gap: var(--space-2); }
.drawer-item-main code { font: 500 var(--text-sm)/1.4 var(--font-mono); color: var(--color-ink); letter-spacing: .02em; overflow-wrap: anywhere; }
.drawer-badge { flex: none; padding: 1px 6px; font: 600 var(--text-xs)/1.5 var(--font-mono); }
.drawer-badge.is-ok { border: 1px solid var(--color-primary); color: var(--color-accent-ink); }
.drawer-badge.is-fail { border: 1px solid var(--color-ink-3); color: var(--color-ink-3); }
.drawer-item-meta { display: flex; gap: var(--space-3); margin-top: var(--space-1); color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.drawer-item-meta time { margin-left: auto; font-variant-numeric: tabular-nums; }
.drawer-item-error { margin-top: var(--space-1); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.drawer-empty { flex: 1; display: grid; place-items: center; padding: var(--space-4); color: var(--color-ink-3); font-size: var(--text-xs); text-align: center; }
.drawer-foot { flex: none; display: flex; justify-content: space-between; gap: var(--space-3); padding: var(--space-2) var(--space-3); border-top: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font: 500 var(--text-xs)/1.6 var(--font-mono); }
</style>
