<script setup lang="ts">
import { computed, ref, watch } from "vue";
import type { SourceDraft } from "../types";
import { isRtspUrl, isRtspsUrl, validStreamUrl, type WorkbenchContext } from "../composables/useCamera";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{ open: boolean; workbench: WorkbenchContext }>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
const draft = ref<SourceDraft>({ ...props.workbench.a.draft });
const applying = ref(false);
const applyError = ref("");

watch(
  () => props.open,
  (open) => {
    if (!open) return;
    draft.value = { ...props.workbench.a.draft };
    applyError.value = "";
  },
  { immediate: true },
);
useDialogFocus(() => props.open, root, () => emit("close"));

const selectedDevice = computed(() =>
  props.workbench.devices.value.find((device) => device.index === draft.value.deviceIndex),
);
const formats = computed(() => selectedDevice.value?.formats ?? []);
const rtspValid = computed(() => validStreamUrl(draft.value.rtspUrl));
const showTransport = computed(() => isRtspUrl(draft.value.rtspUrl));
const rtspsOnly = computed(() => isRtspsUrl(draft.value.rtspUrl));
// RTSPS 只有 TCP 形态：切到 rtsps 地址时把已选的 UDP 选项回正。
watch(
  () => draft.value.rtspUrl,
  (url) => {
    if (isRtspsUrl(url)) draft.value.rtspTransport = "tcp";
  },
);

function onDeviceChange() {
  draft.value.formatIndex = -1;
}
function applySelectedFormat() {
  const format = formats.value[draft.value.formatIndex];
  if (!format) return;
  draft.value.width = format.width;
  draft.value.height = format.height;
  draft.value.fps = format.fps;
}
async function refreshDevices() {
  await props.workbench.refreshDevices();
  const devices = props.workbench.devices.value;
  if (!devices.some((device) => device.index === draft.value.deviceIndex)) {
    draft.value.deviceIndex = devices[0]?.index ?? -1;
    draft.value.formatIndex = -1;
  }
}
async function apply() {
  if (applying.value) return;
  applying.value = true;
  applyError.value = "";
  try {
    await props.workbench.applySource("a", { ...draft.value });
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
        <div class="ui-modal-title"><span>01</span><h2 id="msrc-title">监听信号源</h2><b class="msrc-channel">CAM A</b></div>
        <button class="ui-modal-close" type="button" aria-label="关闭监听信号源设置" @click="emit('close')">×</button>
      </header>
      <div class="ui-modal-body">
        <div class="ui-field">
          <label>信号源类型</label>
          <div class="ui-segmented" role="group" aria-label="监听信号源类型">
            <button data-autofocus type="button" :class="{ 'is-active': draft.mode === 'device' }" :aria-pressed="draft.mode === 'device'" @click="draft.mode = 'device'">本机设备</button>
            <button type="button" :class="{ 'is-active': draft.mode === 'rtsp' }" :aria-pressed="draft.mode === 'rtsp'" @click="draft.mode = 'rtsp'">网络流</button>
          </div>
        </div>

        <template v-if="draft.mode === 'device'">
          <div class="ui-field">
            <label for="msrc-device">摄像头设备</label>
            <div class="msrc-device-row">
              <select id="msrc-device" v-model.number="draft.deviceIndex" :disabled="workbench.refreshing.value" @change="onDeviceChange">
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
            <select id="msrc-format" v-model.number="draft.formatIndex" :disabled="!formats.length" @change="applySelectedFormat">
              <option :value="-1">手动设置参数</option>
              <option v-for="(format, index) in formats" :key="`${format.width}-${format.height}-${format.fps}-${format.format}-${index}`" :value="index">{{ format.width }} × {{ format.height }} · {{ format.fps }} FPS · {{ format.format }}</option>
            </select>
          </div>
          <div class="msrc-params">
            <div class="ui-field"><label for="msrc-w">宽度</label><div class="msrc-unit"><input id="msrc-w" v-model.number="draft.width" type="number" min="16" max="7680" step="2" @input="draft.formatIndex = -1"><span>px</span></div></div>
            <div class="ui-field"><label for="msrc-h">高度</label><div class="msrc-unit"><input id="msrc-h" v-model.number="draft.height" type="number" min="16" max="4320" step="2" @input="draft.formatIndex = -1"><span>px</span></div></div>
            <div class="ui-field"><label for="msrc-fps">帧率</label><div class="msrc-unit"><input id="msrc-fps" v-model.number="draft.fps" type="number" min="1" max="120" step="1" @input="draft.formatIndex = -1"><span>FPS</span></div></div>
          </div>
        </template>

        <template v-else>
          <div class="ui-field">
            <label for="msrc-rtsp">流地址</label>
            <input id="msrc-rtsp" v-model.trim="draft.rtspUrl" type="text" inputmode="url" placeholder="rtsp://、rtmp:// 或 https://…/index.m3u8" spellcheck="false" autocomplete="off">
            <p class="ui-field-help" :class="{ 'is-warning': draft.rtspUrl.length > 0 && !rtspValid }">{{ rtspValid || !draft.rtspUrl ? "支持 RTSP / RTMP / HLS / HTTP-FLV，分辨率与帧率取自码流" : "需以 rtsp://、rtmp://、http(s):// 等开头，不能包含空格" }}</p>
          </div>
          <div v-if="showTransport" class="ui-field">
            <label for="msrc-transport">RTSP 传输</label>
            <select id="msrc-transport" v-model="draft.rtspTransport">
              <option value="tcp">TCP（兼容性最好）</option>
              <option value="udp" :disabled="rtspsOnly">UDP（低延迟，丢包会花屏）</option>
              <option value="udp_multicast" :disabled="rtspsOnly">UDP 组播（一对多）</option>
            </select>
            <p v-if="rtspsOnly" class="ui-field-help">RTSPS 为 TLS 加密连接，仅支持 TCP 传输</p>
          </div>
          <div class="ui-field">
            <label for="msrc-rfps">帧率基准</label>
            <div class="msrc-unit"><input id="msrc-rfps" v-model.number="draft.fps" type="number" min="1" max="120" step="1"><span>FPS</span></div>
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
.msrc-channel { padding: 2px 6px; background: var(--color-surface-2); color: var(--color-ink-2); font: 500 var(--text-xs)/1.4 var(--font-mono); }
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
