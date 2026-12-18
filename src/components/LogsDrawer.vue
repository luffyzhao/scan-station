<script setup lang="ts">
import { computed, ref, toRef } from "vue";
import { useLogs } from "../composables/useLogs";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{ open: boolean }>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
const { logs, error } = useLogs(toRef(props, "open"));
useDialogFocus(() => props.open, root, () => emit("close"));

const counts = computed(() => ({
  info: logs.value.filter((entry) => entry.level === "INFO").length,
  warn: logs.value.filter((entry) => entry.level === "WARN").length,
  error: logs.value.filter((entry) => entry.level === "ERROR").length,
}));

function shortTarget(target: string): string {
  const segments = target.split("::");
  return segments[segments.length - 1] || target;
}
</script>

<template>
  <div class="drawer-layer" :class="{ 'is-open': open }" :inert="!open">
    <div class="drawer-backdrop" aria-hidden="true" @click="emit('close')"></div>
    <aside ref="root" class="drawer-root" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="log-drawer-title" :aria-hidden="!open">
      <header class="drawer-head">
        <div class="drawer-title"><span>04</span><h2 id="log-drawer-title">运行日志</h2><b>{{ logs.length }}</b></div>
        <button class="ui-modal-close" data-autofocus type="button" aria-label="关闭运行日志" @click="emit('close')">×</button>
      </header>
      <div class="log-summary" aria-label="当前缓存日志级别统计">
        <span><i class="is-info"></i>INFO <strong>{{ counts.info }}</strong></span>
        <span><i class="is-warn"></i>WARN <strong>{{ counts.warn }}</strong></span>
        <span><i class="is-error"></i>ERROR <strong>{{ counts.error }}</strong></span>
      </div>
      <p v-if="error" class="log-error" role="alert">{{ error }}</p>
      <ul v-if="logs.length" class="log-list" aria-live="polite">
        <li v-for="entry in logs" :key="entry.seq" class="log-item" :data-level="entry.level">
          <div class="log-item-head">
            <time>{{ entry.time }}</time>
            <span class="log-level">{{ entry.level }}</span>
            <code :title="entry.target">{{ shortTarget(entry.target) }}</code>
          </div>
          <p>{{ entry.message }}</p>
        </li>
      </ul>
      <div v-else class="drawer-empty">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M4 5h16v14H4zM8 9h8M8 13h5"/></svg>
        <strong>暂无运行日志</strong>
        <span>桌面端产生的 tracing 事件将在这里显示。</span>
      </div>
      <footer class="drawer-foot"><span>每日滚动 · 单文件 10 MiB</span><span>最新在前 · 自动刷新</span></footer>
    </aside>
  </div>
</template>

<style scoped>
.drawer-layer { position: absolute; inset: 0; z-index: 70; overflow: clip; pointer-events: none; }
.drawer-layer.is-open { pointer-events: auto; }
.drawer-backdrop { position: absolute; inset: 0; background: transparent; }
.drawer-root { position: absolute; top: 0; right: 0; bottom: 0; width: 440px; max-width: 92%; display: flex; flex-direction: column; visibility: hidden; border-left: var(--border-w) solid var(--color-ink); background: var(--color-surface); transform: translateX(100%); transition: transform 240ms cubic-bezier(0.16,1,0.3,1), visibility 0s linear 240ms; }
.drawer-root.is-open { visibility: visible; transform: translateX(0); transition: transform 240ms cubic-bezier(0.16,1,0.3,1), visibility 0s; }
.drawer-head { flex: none; display: flex; align-items: center; justify-content: space-between; gap: var(--space-2h); min-height: 52px; padding-inline: var(--space-3); border-bottom: var(--border-w) solid var(--color-line); }
.drawer-title { display: flex; align-items: center; gap: var(--space-2); }
.drawer-title > span { color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.drawer-title h2 { font: 650 var(--text-base)/1.3 var(--font-display); }
.drawer-title > b { display: inline-grid; place-items: center; min-width: 24px; height: 20px; padding-inline: var(--space-1); background: var(--color-surface-2); color: var(--color-ink-2); font: 500 var(--text-xs)/1 var(--font-mono); }
.log-summary { flex: none; display: flex; gap: var(--space-4); padding: var(--space-2) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.log-summary span { display: inline-flex; align-items: center; gap: var(--space-1); }
.log-summary i { width: 6px; height: 6px; background: var(--color-ink-3); }
.log-summary i.is-warn { background: hsl(38 92% 44%); }
.log-summary i.is-error { background: var(--color-record); }
.log-summary strong { color: var(--color-ink-2); font-weight: 500; font-variant-numeric: tabular-nums; }
.log-error { flex: none; padding: var(--space-2) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.log-list { flex: 1; min-height: 0; overflow-y: auto; padding: 0; list-style: none; overscroll-behavior: contain; }
.log-item { padding: var(--space-2h) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); border-left: 2px solid transparent; }
.log-item:hover { background: var(--color-bg); }
.log-item[data-level="WARN"] { border-left-color: hsl(38 92% 44%); }
.log-item[data-level="ERROR"] { border-left-color: var(--color-record); }
.log-item-head { display: flex; align-items: center; gap: var(--space-2); min-width: 0; }
.log-item-head time { color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); font-variant-numeric: tabular-nums; }
.log-level { flex: none; min-width: 42px; color: var(--color-ink-2); font: 600 var(--text-xs)/1.4 var(--font-mono); }
.log-item[data-level="WARN"] .log-level { color: hsl(38 92% 36%); }
.log-item[data-level="ERROR"] .log-level { color: var(--color-accent-ink); }
.log-item-head code { min-width: 0; overflow: hidden; color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); text-overflow: ellipsis; white-space: nowrap; }
.log-item p { margin-top: var(--space-1); color: var(--color-ink-2); font: 400 var(--text-xs)/1.65 var(--font-body); overflow-wrap: anywhere; white-space: pre-wrap; }
.drawer-empty { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--space-2); padding: var(--space-5); color: var(--color-ink-3); text-align: center; }
.drawer-empty svg { width: 32px; height: 32px; margin-bottom: var(--space-2); }
.drawer-empty strong { color: var(--color-ink-2); font-size: var(--text-sm); }
.drawer-empty span { font-size: var(--text-xs); }
.drawer-foot { flex: none; display: flex; justify-content: space-between; gap: var(--space-3); padding: var(--space-2) var(--space-3); border-top: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font: 500 var(--text-xs)/1.6 var(--font-mono); }
</style>
