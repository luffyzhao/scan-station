<script setup lang="ts">
import { computed, ref, watch } from "vue";
import { errorText, type WorkbenchContext } from "../composables/useCamera";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{ open: boolean; workbench: WorkbenchContext; channelId: string }>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
const removing = ref(false);
const removeError = ref("");
const channelLabel = computed(() => props.channelId.toUpperCase());

watch(
  () => props.open,
  (open) => {
    if (open) removeError.value = "";
  },
);
useDialogFocus(() => props.open, root, () => emit("close"));

async function confirmRemove() {
  if (removing.value) return;
  removing.value = true;
  removeError.value = "";
  try {
    await props.workbench.removeRecorder(props.channelId);
    emit("close");
  } catch (error) {
    removeError.value = errorText(error);
  } finally {
    removing.value = false;
  }
}
</script>

<template>
  <div ref="root" class="ui-modal mrem-modal" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="mrem-title" :aria-hidden="!open" :inert="!open" @click.self="emit('close')">
    <div class="ui-modal-panel mrem-panel">
      <header class="ui-modal-head">
        <div class="ui-modal-title">
          <span>02</span>
          <h2 id="mrem-title">移除录制源</h2>
          <b class="mrem-channel">CAM {{ channelLabel }}</b>
        </div>
        <button class="ui-modal-close" type="button" aria-label="关闭移除确认" @click="emit('close')">×</button>
      </header>
      <div class="ui-modal-body">
        <p class="mrem-text">移除录制源 {{ channelLabel }} 将停止其录制并关闭摄像头；已保存的录像文件不受影响。</p>
        <p v-if="removeError" class="mrem-error" role="alert">{{ removeError }}</p>
        <div class="mrem-actions">
          <button class="ui-button ui-button-ghost" type="button" :disabled="removing" @click="emit('close')">取消</button>
          <button class="ui-button ui-button-stop" data-autofocus type="button" :disabled="removing" @click="confirmRemove">{{ removing ? "移除中…" : "移除" }}</button>
        </div>
      </div>
    </div>
  </div>
</template>

<style scoped>
.mrem-modal { z-index: 80; }
.mrem-panel { width: 420px; }
.mrem-channel { padding: 2px 6px; background: var(--color-surface-2); color: var(--color-ink-2); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.mrem-text { color: var(--color-ink-2); font-size: var(--text-sm); line-height: 1.6; }
.mrem-error { margin-top: var(--space-2); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.mrem-actions { display: flex; justify-content: flex-end; gap: var(--space-2); margin-top: var(--space-3); padding-top: var(--space-2h); border-top: var(--border-w) solid var(--color-line); }
</style>
