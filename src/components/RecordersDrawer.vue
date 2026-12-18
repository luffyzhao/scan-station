<script setup lang="ts">
import { nextTick, ref, watch } from "vue";
import RecordingSourceCard from "./RecordingSourceCard.vue";
import { errorText, type WorkbenchContext } from "../composables/useCamera";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{ open: boolean; workbench: WorkbenchContext }>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
const list = ref<HTMLElement | null>(null);
const expandedId = ref(props.workbench.recorders.value[0]?.channelId ?? "");
const removingId = ref("");
const actionError = ref("");
useDialogFocus(() => props.open, root, () => emit("close"));

watch(
  () => props.open,
  (open) => {
    if (!open) return;
    actionError.value = "";
    if (!props.workbench.recorders.value.some((item) => item.channelId === expandedId.value)) {
      expandedId.value = props.workbench.recorders.value[0]?.channelId ?? "";
    }
  },
);

async function addRecorder() {
  if (props.workbench.addingRecorder.value) return;
  actionError.value = "";
  try {
    const channelId = await props.workbench.addRecorder();
    if (!channelId) return;
    expandedId.value = channelId;
    await nextTick();
    if (list.value) list.value.scrollTop = list.value.scrollHeight;
  } catch (error) {
    actionError.value = errorText(error);
  }
}

async function removeRecorder(channelId: string) {
  if (removingId.value) return;
  removingId.value = channelId;
  actionError.value = "";
  try {
    await props.workbench.removeRecorder(channelId);
    if (expandedId.value === channelId) {
      expandedId.value = props.workbench.recorders.value[0]?.channelId ?? "";
    }
  } catch (error) {
    actionError.value = errorText(error);
  } finally {
    removingId.value = "";
  }
}
</script>

<template>
  <div class="drawer-layer" :class="{ 'is-open': open }" :inert="!open">
    <div class="drawer-backdrop" aria-hidden="true" @click="emit('close')"></div>
    <aside ref="root" class="drawer-root" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="mrec-title" :aria-hidden="!open">
      <header class="mrec-head">
        <div class="mrec-title"><span>02</span><h2 id="mrec-title">录制源</h2><b>{{ workbench.recorders.value.length }}</b></div>
        <button class="ui-modal-close" data-autofocus type="button" aria-label="关闭录制源设置" @click="emit('close')">×</button>
      </header>
      <div class="mrec-settings">
        <div><span>录制设置</span><strong>采集 · MJPEG</strong></div>
        <p>输出 H.264 · fMP4 · 分段录制</p>
      </div>
      <p v-if="actionError" class="mrec-action-error" role="alert">{{ actionError }}</p>
      <div v-if="workbench.recorders.value.length" ref="list" class="mrec-list">
        <RecordingSourceCard
          v-for="(camera, index) in workbench.recorders.value"
          :key="camera.channelId"
          :camera="camera"
          :index="index"
          :active="open"
          :expanded="expandedId === camera.channelId"
          :removing="removingId === camera.channelId"
          @toggle="expandedId = expandedId === camera.channelId ? '' : camera.channelId"
          @remove="removeRecorder(camera.channelId)"
        />
      </div>
      <div v-else class="mrec-empty">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><rect x="3" y="6" width="13" height="12"/><path d="m16 10 5-3v10l-5-3"/></svg>
        <strong>尚未添加录制源</strong>
        <span>从下方添加本机设备或网络 RTSP。</span>
      </div>
      <footer class="mrec-foot">
        <button class="ui-button ui-button-primary ui-button-full" type="button" :disabled="workbench.addingRecorder.value || Boolean(removingId)" @click="addRecorder">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M12 5v14M5 12h14"/></svg>
          {{ workbench.addingRecorder.value ? "正在添加…" : "添加录制源" }}
        </button>
        <span>支持多路同时录制 · 每路独立配置</span>
      </footer>
    </aside>
  </div>
</template>

<style scoped>
.drawer-layer { position: absolute; inset: 0; z-index: 70; overflow: clip; pointer-events: none; }
.drawer-layer.is-open { pointer-events: auto; }
.drawer-backdrop { position: absolute; inset: 0; background: transparent; }
.drawer-root { position: absolute; top: 0; right: 0; bottom: 0; width: 400px; max-width: 92%; display: flex; flex-direction: column; visibility: hidden; border-left: var(--border-w) solid var(--color-ink); background: var(--color-surface); transform: translateX(100%); transition: transform 240ms cubic-bezier(0.16,1,0.3,1), visibility 0s linear 240ms; }
.drawer-root.is-open { visibility: visible; transform: translateX(0); transition: transform 240ms cubic-bezier(0.16,1,0.3,1), visibility 0s; }
.mrec-head { flex: none; display: flex; align-items: center; justify-content: space-between; gap: var(--space-2h); min-height: 52px; padding-inline: var(--space-3); border-bottom: var(--border-w) solid var(--color-line); }
.mrec-title { display: flex; align-items: center; gap: var(--space-2); }
.mrec-title > span { color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.mrec-title h2 { font: 650 var(--text-base)/1.3 var(--font-display); }
.mrec-title > b { display: inline-grid; place-items: center; min-width: 24px; height: 20px; padding-inline: var(--space-1); background: var(--color-surface-2); color: var(--color-ink-2); font: 500 var(--text-xs)/1 var(--font-mono); }
.mrec-settings { flex: none; padding: var(--space-2h) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); background: var(--color-bg); }
.mrec-settings > div { display: flex; align-items: center; justify-content: space-between; gap: var(--space-2); }
.mrec-settings span { color: var(--color-ink-2); font-size: var(--text-xs); font-weight: 600; }
.mrec-settings strong { color: var(--color-accent-ink); font: 600 var(--text-xs)/1.4 var(--font-mono); }
.mrec-settings p { margin-top: var(--space-1); color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.mrec-action-error { flex: none; padding: var(--space-2) var(--space-3); border-bottom: var(--border-w) solid var(--color-line); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.mrec-list { flex: 1; min-height: 0; overflow-y: auto; overscroll-behavior: contain; }
.mrec-empty { flex: 1; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--space-2); padding: var(--space-5); color: var(--color-ink-3); text-align: center; }
.mrec-empty svg { width: 32px; height: 32px; margin-bottom: var(--space-2); }
.mrec-empty strong { color: var(--color-ink-2); font-size: var(--text-sm); }
.mrec-empty span { font-size: var(--text-xs); }
.mrec-foot { flex: none; padding: var(--space-3); border-top: var(--border-w) solid var(--color-line); background: var(--color-surface); }
.mrec-foot .ui-button svg { width: 16px; height: 16px; }
.mrec-foot > span { display: block; margin-top: var(--space-2); color: var(--color-ink-3); font-size: var(--text-xs); text-align: center; }
</style>
