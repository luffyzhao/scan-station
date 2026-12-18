<script setup lang="ts">
import { computed, reactive, ref, watch } from "vue";
import type { SourceDraft } from "../types";
import { validRtspUrl, type WorkbenchContext } from "../composables/useCamera";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{ open: boolean; workbench: WorkbenchContext }>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
const activeChannel = ref("a");
const drafts = reactive<Record<string, SourceDraft>>({});
const applying = ref(false);
const applyError = ref("");

function cloneDraft(draft: SourceDraft): SourceDraft {
  return { ...draft };
}
function resetDrafts() {
  for (const channel of props.workbench.channels) {
    drafts[channel.channelId] = cloneDraft(channel.draft);
  }
  activeChannel.value = props.workbench.channels[0]?.channelId ?? "a";
  applyError.value = "";
}
watch(
  () => props.open,
  (open) => {
    if (open) resetDrafts();
  },
  { immediate: true },
);
useDialogFocus(() => props.open, root, () => emit("close"));

const current = computed(() => drafts[activeChannel.value]);
const selectedDevice = computed(() =>
  props.workbench.devices.value.find((device) => device.index === current.value?.deviceIndex),
);
const formats = computed(() => selectedDevice.value?.formats ?? []);
const rtspValid = computed(() => validRtspUrl(current.value?.rtspUrl ?? ""));

function onDeviceChange() {
  current.value.formatIndex = -1;
}
function applySelectedFormat() {
  const format = formats.value[current.value.formatIndex];
  if (!format) return;
  current.value.width = format.width;
  current.value.height = format.height;
  current.value.fps = format.fps;
}
async function refreshDevices() {
  await props.workbench.refreshDevices();
  const devices = props.workbench.devices.value;
  for (const draft of Object.values(drafts)) {
    if (!devices.some((device) => device.index === draft.deviceIndex)) {
      draft.deviceIndex = devices[0]?.index ?? -1;
      draft.formatIndex = -1;
    }
  }
}
async function apply() {
  if (applying.value || !current.value) return;
  applying.value = true;
  applyError.value = "";
  try {
    await props.workbench.applySource(activeChannel.value, cloneDraft(current.value));
    emit("close");
  } catch (error) {
    applyError.value = error instanceof Error ? error.message : String(error);
  } finally {
    applying.value = false;
  }
}
</script>

<template>
  <div ref="root" class="ui-modal" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="msrc-title" :aria-hidden="!open" :inert="!open" @click.self="emit('close')">
    <div class="ui-modal-panel">
      <header class="ui-modal-head">
        <div class="ui-modal-title"><span>01</span><h2 id="msrc-title">信号源</h2></div>
        <button class="ui-modal-close" type="button" aria-label="关闭信号源设置" @click="emit('close')">×</button>
      </header>
      <div v-if="current" class="ui-modal-body">
        <div class="ui-field">
          <label>应用到</label>
          <div class="ui-segmented" role="group" aria-label="目标摄像头">
            <button v-for="(channel, index) in workbench.channels" :key="channel.channelId" type="button" :class="{ 'is-active': activeChannel === channel.channelId }" :aria-pressed="activeChannel === channel.channelId" :data-autofocus="index === 0 ? true : undefined" @click="activeChannel = channel.channelId; applyError = ''">
              摄像头 {{ channel.channelId.toUpperCase() }} · {{ channel.role === 'monitor' ? '监听' : '录制' }}
            </button>
          </div>
        </div>

        <div class="ui-field">
          <label>信号源类型</label>
          <div class="ui-segmented" role="group" aria-label="信号源类型">
            <button type="button" :class="{ 'is-active': current.mode === 'device' }" :aria-pressed="current.mode === 'device'" @click="current.mode = 'device'">本机设备</button>
            <button type="button" :class="{ 'is-active': current.mode === 'rtsp' }" :aria-pressed="current.mode === 'rtsp'" @click="current.mode = 'rtsp'">网络 RTSP</button>
          </div>
        </div>

        <template v-if="current.mode === 'device'">
          <div class="ui-field">
            <label for="msrc-device">摄像头设备</label>
            <div class="msrc-device-row">
              <select id="msrc-device" v-model.number="current.deviceIndex" :disabled="workbench.refreshing.value" @change="onDeviceChange">
                <option :value="-1" disabled>{{ workbench.devices.value.length ? "请选择设备" : "未发现摄像头设备" }}</option>
                <option v-for="device in workbench.devices.value" :key="device.index" :value="device.index">{{ device.name }} · {{ device.backend }}</option>
              </select>
              <button class="msrc-refresh" type="button" :disabled="workbench.refreshing.value" aria-label="刷新摄像头设备" title="刷新设备" @click="refreshDevices">
                <svg :class="{ 'is-refreshing': workbench.refreshing.value }" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M20 6v5h-5"/><path d="M4 18v-5h5"/><path d="M6.1 9a7 7 0 0 1 11.5-2.6L20 11M4 13l2.4 4.6A7 7 0 0 0 17.9 15"/></svg>
              </button>
            </div>
            <p v-if="selectedDevice?.description" class="ui-field-help" :title="selectedDevice.description">{{ selectedDevice.description }}</p>
          </div>
          <div class="ui-field">
            <label for="msrc-format">采集格式</label>
            <select id="msrc-format" v-model.number="current.formatIndex" :disabled="!formats.length" @change="applySelectedFormat">
              <option :value="-1">手动设置参数</option>
              <option v-for="(format, index) in formats" :key="`${format.width}-${format.height}-${format.fps}-${format.format}-${index}`" :value="index">{{ format.width }} × {{ format.height }} · {{ format.fps }} FPS · {{ format.format }}</option>
            </select>
          </div>
          <div class="msrc-params">
            <div class="ui-field"><label for="msrc-w">宽度</label><div class="msrc-unit"><input id="msrc-w" v-model.number="current.width" type="number" min="16" max="7680" step="2" @input="current.formatIndex = -1"><span>px</span></div></div>
            <div class="ui-field"><label for="msrc-h">高度</label><div class="msrc-unit"><input id="msrc-h" v-model.number="current.height" type="number" min="16" max="4320" step="2" @input="current.formatIndex = -1"><span>px</span></div></div>
            <div class="ui-field"><label for="msrc-fps">帧率</label><div class="msrc-unit"><input id="msrc-fps" v-model.number="current.fps" type="number" min="1" max="120" step="1" @input="current.formatIndex = -1"><span>FPS</span></div></div>
          </div>
        </template>

        <template v-else>
          <div class="ui-field">
            <label for="msrc-rtsp">RTSP 地址</label>
            <input id="msrc-rtsp" v-model.trim="current.rtspUrl" type="text" inputmode="url" placeholder="rtsp://192.168.1.10:554/live" spellcheck="false" autocomplete="off">
            <p class="ui-field-help" :class="{ 'is-warning': current.rtspUrl.length > 0 && !rtspValid }">{{ rtspValid || !current.rtspUrl ? "分辨率与帧率取自码流，强制 TCP 传输" : "需以 rtsp:// 或 rtsps:// 开头，不能包含空格" }}</p>
          </div>
          <div class="ui-field">
            <label for="msrc-rfps">录制帧率基准</label>
            <div class="msrc-unit"><input id="msrc-rfps" v-model.number="current.fps" type="number" min="1" max="120" step="1"><span>FPS</span></div>
          </div>
        </template>

        <p class="msrc-note">摄像头开启中修改源将先生效于下次打开；模型路径与置信度等监听参数只认 config.json。</p>
        <p v-if="applyError" class="msrc-apply-error" role="alert">{{ applyError }}</p>
        <button class="ui-button ui-button-primary ui-button-full" type="button" :disabled="applying" @click="apply">{{ applying ? "应用中…" : "应用并关闭" }}</button>
      </div>
    </div>
  </div>
</template>

<style scoped>
.msrc-params { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--space-2); }
.msrc-unit { position: relative; }
.msrc-unit input { padding-right: 32px; font-family: var(--font-mono); font-variant-numeric: tabular-nums; }
.msrc-unit span { position: absolute; top: 50%; right: var(--space-2); transform: translateY(-50%); color: var(--color-ink-3); font: var(--text-xs)/1 var(--font-mono); pointer-events: none; }
.msrc-device-row { display: flex; gap: var(--space-1); }
.msrc-device-row select { flex: 1; min-width: 0; }
.msrc-refresh { display: inline-grid; place-items: center; width: 36px; height: 36px; flex: none; border: var(--border-w) solid var(--color-line); background: var(--color-surface); color: var(--color-ink-2); cursor: pointer; transition: background 180ms, color 180ms; }
.msrc-refresh:hover:not(:disabled) { background: var(--color-surface-2); color: var(--color-accent-ink); }
.msrc-refresh:disabled { opacity: .4; cursor: not-allowed; }
.msrc-refresh svg { width: 18px; height: 18px; }
.msrc-refresh svg.is-refreshing { animation: msrc-spin 700ms linear infinite; }
.msrc-note { margin: var(--space-2) 0 var(--space-3); padding-top: var(--space-2); border-top: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font-size: var(--text-xs); }
.msrc-apply-error { margin-bottom: var(--space-2); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
@keyframes msrc-spin { to { transform: rotate(360deg); } }
</style>
