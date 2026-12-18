<script setup lang="ts">
import { computed, ref } from "vue";
import type { CameraChannelContext } from "../composables/useCamera";

const props = defineProps<{
  camera: CameraChannelContext;
  index: number;
  active: boolean;
  expanded: boolean;
  removing: boolean;
}>();
const emit = defineEmits<{ toggle: []; remove: [] }>();
const camera = props.camera;
const dismissedResultPath = ref("");
const channelLabel = computed(() => camera.channelId.toUpperCase());
const numberLabel = computed(() => String(props.index + 1).padStart(2, "0"));
const selectedDevice = computed(() => camera.selectedDevice.value);
const formats = computed(() => camera.formats.value);
const savedClip = computed(() => {
  const result = camera.recordingResult.value;
  if (!result || camera.isRecording.value || result.path === dismissedResultPath.value) return null;
  return {
    path: result.path,
    name: result.path.split(/[\\/]/).pop() ?? result.path,
    seconds: (result.durationMs / 1000).toFixed(1),
    segments: result.segmentCount,
  };
});
const recordDisabled = computed(
  () =>
    camera.busy.value ||
    props.removing ||
    !camera.cameraOpen.value ||
    camera.status.value.state === "stopping" ||
    (!camera.isRecording.value && camera.status.value.state !== "capturing"),
);
const recordText = computed(() => {
  if (camera.operation.value === "start") return "正在开始…";
  if (camera.operation.value === "stop" || camera.status.value.state === "stopping") return "收尾中…";
  return camera.status.value.state === "recording" ? camera.recordingClockText.value : "待机";
});
const cameraText = computed(() => {
  if (camera.operation.value === "open") return "正在打开…";
  if (camera.operation.value === "close") return "正在关闭…";
  return camera.cameraOpen.value ? "已开启" : "已关闭";
});

function applySelectedFormat() {
  const format = formats.value[camera.draft.formatIndex];
  if (!format) return;
  camera.draft.width = format.width;
  camera.draft.height = format.height;
  camera.draft.fps = format.fps;
}
</script>

<template>
  <article class="mrec-item" :class="{ 'is-expanded': expanded }">
    <div class="mrec-preview" :class="{ 'is-off': !camera.previewUrl.value }">
      <img v-if="active && camera.previewUrl.value" class="mrec-preview-image" :src="camera.previewUrl.value" :alt="`录制源 ${channelLabel} 实时预览`">
      <div v-if="active && camera.previewUrl.value" class="mrec-preview-shade" aria-hidden="true"></div>
      <span v-if="camera.cameraOpen.value" class="mrec-preview-chip">CAM {{ channelLabel }} · {{ camera.deviceName.value || "未选择信号源" }}</span>
      <span v-if="camera.status.value.state === 'recording'" class="mrec-preview-rec"><i aria-hidden="true"></i>REC <b>{{ camera.recordingClockText.value }}</b></span>
      <span v-if="camera.cameraOpen.value" class="mrec-preview-meta">{{ camera.formatLabel.value }}</span>
      <span v-if="!camera.previewUrl.value" class="mrec-preview-off">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        {{ camera.cameraOpen.value ? "正在等待预览画面" : `录制源 ${channelLabel} 未开启` }}
      </span>
    </div>

    <div class="mrec-controls" role="group" :aria-label="`录制源 ${channelLabel} 操作`">
      <button :class="{ 'is-on': camera.cameraOpen.value }" type="button" :disabled="camera.busy.value || removing || (!camera.cameraOpen.value && !camera.canOpen.value)" :aria-pressed="camera.cameraOpen.value" @click="camera.cameraOpen.value ? camera.closeCamera() : camera.openCamera()">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        <span><b>摄像头 {{ channelLabel }}</b><i>{{ cameraText }}</i></span>
      </button>
      <button :class="{ 'is-rec': camera.status.value.state === 'recording' }" type="button" :disabled="recordDisabled" :aria-pressed="camera.status.value.state === 'recording'" @click="camera.status.value.state === 'recording' ? camera.stopRecording() : camera.startRecording()">
        <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="12" cy="12" r="6"/></svg>
        <span><b>录制</b><i>{{ recordText }}</i></span>
      </button>
    </div>

    <div v-if="savedClip" class="mrec-saved" role="status">
      <span>已保存 {{ savedClip.seconds }}s · {{ savedClip.segments }} 段 · <b>{{ savedClip.name }}</b></span>
      <button type="button" :disabled="camera.openingPath.value" @click="camera.openRecording">打开目录</button>
      <button type="button" aria-label="关闭录制完成提示" @click="dismissedResultPath = savedClip.path">×</button>
    </div>

    <button class="mrec-item-head" type="button" :aria-expanded="expanded" @click="emit('toggle')">
      <span class="mrec-item-index">{{ numberLabel }}</span>
      <span class="mrec-item-copy"><strong>录制源 {{ numberLabel }}</strong><small>{{ camera.deviceName.value || camera.draft.rtspUrl || "尚未配置" }}</small></span>
      <span class="mrec-codec">{{ camera.draft.mode === "rtsp" ? "RTSP" : formats[camera.draft.formatIndex]?.format ?? "MJPEG" }}</span>
      <svg class="mrec-chevron" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="m8 10 4 4 4-4"/></svg>
    </button>

    <fieldset v-show="expanded" class="mrec-config" :disabled="camera.busy.value || removing">
      <div class="ui-field">
        <label>信号源类型</label>
        <div class="ui-segmented" role="group" :aria-label="`录制源 ${channelLabel} 类型`">
          <button type="button" :class="{ 'is-active': camera.draft.mode === 'device' }" :aria-pressed="camera.draft.mode === 'device'" @click="camera.draft.mode = 'device'">本机设备</button>
          <button type="button" :class="{ 'is-active': camera.draft.mode === 'rtsp' }" :aria-pressed="camera.draft.mode === 'rtsp'" @click="camera.draft.mode = 'rtsp'">网络 RTSP</button>
        </div>
      </div>

      <template v-if="camera.draft.mode === 'device'">
        <div class="ui-field">
          <label :for="`mrec-${camera.channelId}-device`">摄像头设备</label>
          <select :id="`mrec-${camera.channelId}-device`" v-model.number="camera.draft.deviceIndex" @change="camera.draft.formatIndex = -1">
            <option :value="-1" disabled>请选择设备</option>
            <option v-for="device in camera.devices.value" :key="device.index" :value="device.index">{{ device.name }} · {{ device.backend }}</option>
          </select>
          <p v-if="selectedDevice?.description" class="ui-field-help" :title="selectedDevice.description">{{ selectedDevice.description }}</p>
        </div>
        <div class="ui-field">
          <label :for="`mrec-${camera.channelId}-format`">采集格式</label>
          <select :id="`mrec-${camera.channelId}-format`" v-model.number="camera.draft.formatIndex" :disabled="!formats.length" @change="applySelectedFormat">
            <option :value="-1">手动设置参数</option>
            <option v-for="(format, index) in formats" :key="`${format.width}-${format.height}-${format.fps}-${format.format}-${index}`" :value="index">{{ format.width }} × {{ format.height }} · {{ format.fps }} FPS · {{ format.format }}</option>
          </select>
        </div>
        <div class="mrec-params">
          <div class="ui-field"><label :for="`mrec-${camera.channelId}-w`">宽度</label><div class="mrec-unit"><input :id="`mrec-${camera.channelId}-w`" v-model.number="camera.draft.width" type="number" min="16" max="7680" step="2" @input="camera.draft.formatIndex = -1"><span>px</span></div></div>
          <div class="ui-field"><label :for="`mrec-${camera.channelId}-h`">高度</label><div class="mrec-unit"><input :id="`mrec-${camera.channelId}-h`" v-model.number="camera.draft.height" type="number" min="16" max="4320" step="2" @input="camera.draft.formatIndex = -1"><span>px</span></div></div>
          <div class="ui-field"><label :for="`mrec-${camera.channelId}-fps`">帧率</label><div class="mrec-unit"><input :id="`mrec-${camera.channelId}-fps`" v-model.number="camera.draft.fps" type="number" min="1" max="120" step="1" @input="camera.draft.formatIndex = -1"><span>FPS</span></div></div>
        </div>
      </template>

      <template v-else>
        <div class="ui-field">
          <label :for="`mrec-${camera.channelId}-rtsp`">RTSP 地址</label>
          <input :id="`mrec-${camera.channelId}-rtsp`" v-model.trim="camera.draft.rtspUrl" type="text" inputmode="url" placeholder="rtsp://192.168.1.10:554/live" spellcheck="false" autocomplete="off">
          <p class="ui-field-help" :class="{ 'is-warning': camera.draft.rtspUrl.length > 0 && !camera.rtspUrlValid.value }">{{ camera.rtspUrlValid.value || !camera.draft.rtspUrl ? "分辨率与帧率取自码流 · 强制 TCP" : "需以 rtsp:// 或 rtsps:// 开头，不能包含空格" }}</p>
        </div>
        <div class="ui-field">
          <label :for="`mrec-${camera.channelId}-rfps`">录制帧率基准</label>
          <div class="mrec-unit"><input :id="`mrec-${camera.channelId}-rfps`" v-model.number="camera.draft.fps" type="number" min="1" max="120" step="1"><span>FPS</span></div>
        </div>
      </template>

      <p class="mrec-note">参数修改将在下次开启时生效。</p>
      <p v-if="camera.errorMessage.value || camera.status.value.lastError" class="mrec-error" role="alert">{{ camera.errorMessage.value || camera.status.value.lastError }}</p>
      <div class="mrec-item-foot">
        <span class="mrec-state" :class="{ 'is-live': camera.isRecording.value }"><i aria-hidden="true"></i>{{ camera.navText.value }}</span>
        <button type="button" :disabled="camera.busy.value || removing" @click="emit('remove')">{{ removing ? "移除中…" : "移除" }}</button>
      </div>
    </fieldset>
  </article>
</template>

<style scoped>
.mrec-item { border-bottom: var(--border-w) solid var(--color-line); }
.mrec-item.is-expanded { background: var(--color-bg); }
.mrec-preview { position: relative; aspect-ratio: 16 / 9; overflow: hidden; background: var(--color-preview); color: var(--color-video-ink); }
.mrec-preview-image { width: 100%; height: 100%; object-fit: cover; }
.mrec-preview-shade { position: absolute; inset: 0; background: linear-gradient(180deg, hsl(220 30% 5% / 62%), transparent 46%, transparent 58%, hsl(220 30% 5% / 72%)); pointer-events: none; }
.mrec-preview-chip { position: absolute; top: var(--space-2); left: var(--space-2); max-width: calc(100% - 112px); overflow: hidden; padding: var(--space-1) var(--space-2); background: var(--color-overlay); font: 500 var(--text-xs)/1.4 var(--font-mono); text-overflow: ellipsis; white-space: nowrap; }
.mrec-preview-rec { position: absolute; top: var(--space-2); right: var(--space-2); display: inline-flex; align-items: center; gap: 6px; padding: var(--space-1) var(--space-2); background: var(--color-overlay); font: 500 var(--text-xs)/1.4 var(--font-mono); font-variant-numeric: tabular-nums; }
.mrec-preview-rec i { width: 6px; height: 6px; border-radius: 50%; background: var(--color-record); animation: mrec-blink 1.2s steps(2, start) infinite; }
.mrec-preview-meta { position: absolute; bottom: var(--space-2); left: var(--space-2); padding: var(--space-1) var(--space-2); background: var(--color-overlay); color: var(--color-video-muted); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.mrec-preview-off { position: absolute; inset: 0; display: grid; place-items: center; align-content: center; gap: var(--space-2); color: var(--color-video-muted); font-size: var(--text-xs); pointer-events: none; }
.mrec-preview-off svg { width: 28px; height: 28px; color: var(--color-primary-bright); }
.mrec-controls { display: grid; grid-template-columns: 1fr 1fr; min-height: 52px; background: var(--color-preview); }
.mrec-controls button { display: flex; align-items: center; justify-content: center; gap: var(--space-2); min-width: 0; border: 0; background: transparent; color: var(--color-video-muted); cursor: pointer; transition: background 180ms, color 180ms; }
.mrec-controls button + button { border-left: var(--border-w) solid hsl(0 0% 98% / 14%); }
.mrec-controls button:hover:not(:disabled) { background: hsl(220 30% 18% / 80%); color: var(--color-video-ink); }
.mrec-controls button:disabled { opacity: .45; cursor: not-allowed; }
.mrec-controls svg { flex: none; width: 18px; height: 18px; }
.mrec-controls button > span { display: flex; flex-direction: column; align-items: flex-start; }
.mrec-controls b { color: var(--color-video-ink); font-size: var(--text-xs); font-weight: 650; white-space: nowrap; }
.mrec-controls i { font-style: normal; font: 500 var(--text-xs)/1.3 var(--font-mono); white-space: nowrap; }
.mrec-controls .is-on i { color: var(--color-primary-bright); }
.mrec-controls .is-rec svg, .mrec-controls .is-rec i { color: var(--color-record); }
.mrec-saved { display: flex; align-items: center; gap: var(--space-2); padding: var(--space-2) var(--space-3); border-top: var(--border-w) solid var(--color-line); background: var(--color-bg); color: var(--color-ink-3); font-size: var(--text-xs); }
.mrec-saved span { flex: 1; min-width: 0; overflow-wrap: anywhere; }
.mrec-saved b { color: var(--color-ink-2); font-weight: 500; }
.mrec-saved button { flex: none; border: 0; background: transparent; color: var(--color-accent-ink); font-size: var(--text-xs); cursor: pointer; }
.mrec-saved button:hover { text-decoration: underline; }
.mrec-item-head { width: 100%; display: flex; align-items: center; gap: var(--space-2h); min-height: 68px; padding: var(--space-2h) var(--space-3); border: 0; background: var(--color-surface); text-align: left; cursor: pointer; transition: background 180ms; }
.mrec-item-head:hover { background: var(--color-surface-2); }
.mrec-item-index { align-self: flex-start; margin-top: 3px; color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.mrec-item-copy { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: var(--space-1); }
.mrec-item-copy strong { color: var(--color-ink); font-size: var(--text-sm); font-weight: 650; line-height: 1.4; }
.mrec-item-copy small { overflow: hidden; color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); text-overflow: ellipsis; white-space: nowrap; }
.mrec-codec { flex: none; padding: 2px 6px; border: var(--border-w) solid var(--color-line); color: var(--color-ink-2); font: 600 var(--text-xs)/1.4 var(--font-mono); }
.mrec-chevron { flex: none; width: 16px; height: 16px; color: var(--color-ink-3); transition: transform 180ms; }
.mrec-item.is-expanded .mrec-chevron { transform: rotate(180deg); }
.mrec-config { min-width: 0; padding: var(--space-3); border: 0; border-top: var(--border-w) solid var(--color-line); }
.mrec-config .ui-field { margin-bottom: var(--space-2h); }
.mrec-config .ui-field-help { white-space: normal; }
.mrec-params { display: grid; grid-template-columns: repeat(3, minmax(0, 1fr)); gap: var(--space-2); }
.mrec-unit { position: relative; }
.mrec-unit input { padding-right: 36px; font-family: var(--font-mono); }
.mrec-unit span { position: absolute; top: 50%; right: var(--space-2); transform: translateY(-50%); color: var(--color-ink-3); font: var(--text-xs)/1 var(--font-mono); pointer-events: none; }
.mrec-note { color: var(--color-ink-3); font-size: var(--text-xs); }
.mrec-error { margin-top: var(--space-2); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.mrec-item-foot { display: flex; align-items: center; justify-content: space-between; gap: var(--space-2); margin-top: var(--space-3); padding-top: var(--space-2h); border-top: var(--border-w) solid var(--color-line); }
.mrec-state { display: inline-flex; align-items: center; gap: var(--space-2); color: var(--color-ink-3); font-size: var(--text-xs); }
.mrec-state i { width: 6px; height: 6px; border-radius: 50%; background: var(--color-ink-3); }
.mrec-state.is-live { color: var(--color-accent-ink); }
.mrec-state.is-live i { background: var(--color-record); }
.mrec-item-foot > button { min-height: 28px; padding: 0 var(--space-2); border: var(--border-w) solid transparent; background: transparent; color: var(--color-ink-3); font-size: var(--text-xs); cursor: pointer; transition: border-color 180ms, color 180ms; }
.mrec-item-foot > button:hover:not(:disabled) { border-color: var(--color-primary); color: var(--color-accent-ink); }
.mrec-item-foot > button:disabled { opacity: .45; cursor: not-allowed; }
@keyframes mrec-blink { 50% { opacity: .15; } }
</style>
