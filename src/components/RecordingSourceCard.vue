<script setup lang="ts">
import { computed, ref } from "vue";
import type { CameraChannelContext } from "../composables/useCamera";

const props = defineProps<{
  camera: CameraChannelContext;
  active: boolean;
}>();
const emit = defineEmits<{ edit: []; remove: [] }>();
const camera = props.camera;
const dismissedResultPath = ref("");
const channelLabel = computed(() => camera.channelId.toUpperCase());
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
    !camera.cameraOpen.value ||
    (camera.disconnected.value && !camera.isRecording.value) ||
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
  if (camera.operation.value === "restart") return "正在重连…";
  if (camera.operation.value === "close") return "正在关闭…";
  if (camera.disconnected.value) return "连接中断";
  return camera.cameraOpen.value ? "已开启" : "已关闭";
});
</script>

<template>
  <article class="mrec-item">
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
      <div v-if="camera.disconnected.value" class="mrec-disconnected" role="alert">
        <strong>连接中断</strong>
        <span>可重新连接或关闭</span>
        <div>
          <button type="button" :disabled="camera.busy.value" @click="camera.restartCamera()">{{ camera.operation.value === "restart" ? "重连中…" : "重新连接" }}</button>
          <button type="button" :disabled="camera.busy.value" @click="camera.closeCamera()">关闭</button>
        </div>
      </div>
      <div class="mrec-hover">
        <button class="mrec-hover-btn" type="button" :aria-label="`编辑录制源 ${channelLabel}`" @click="emit('edit')">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M12 20h9"/><path d="M16.5 3.5a2.1 2.1 0 0 1 3 3L7 19l-4 1 1-4Z"/></svg>
          编辑
        </button>
        <button class="mrec-hover-btn is-danger" type="button" :aria-label="`移除录制源 ${channelLabel}`" @click="emit('remove')">
          <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M3 6h18"/><path d="M8 6V4a1 1 0 0 1 1-1h6a1 1 0 0 1 1 1v2"/><path d="M19 6v14a2 2 0 0 1-2 2H7a2 2 0 0 1-2-2V6"/></svg>
          移除
        </button>
      </div>
    </div>

    <div class="mrec-controls" role="group" :aria-label="`录制源 ${channelLabel} 操作`">
      <button :class="{ 'is-on': camera.cameraOpen.value }" type="button" :disabled="camera.busy.value || (!camera.cameraOpen.value && !camera.canOpen.value)" :aria-pressed="camera.cameraOpen.value" @click="camera.cameraOpen.value ? camera.closeCamera() : camera.openCamera()">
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
  </article>
</template>

<style scoped>
.mrec-item { border-bottom: var(--border-w) solid var(--color-line); }
.mrec-preview { position: relative; aspect-ratio: 16 / 9; overflow: hidden; background: var(--color-preview); color: var(--color-video-ink); }
.mrec-preview-image { width: 100%; height: 100%; object-fit: cover; }
.mrec-preview-shade { position: absolute; inset: 0; background: linear-gradient(180deg, hsl(220 30% 5% / 62%), transparent 46%, transparent 58%, hsl(220 30% 5% / 72%)); pointer-events: none; }
.mrec-preview-chip { position: absolute; top: var(--space-2); left: var(--space-2); max-width: calc(100% - 112px); overflow: hidden; padding: var(--space-1) var(--space-2); background: var(--color-overlay); font: 500 var(--text-xs)/1.4 var(--font-mono); text-overflow: ellipsis; white-space: nowrap; }
.mrec-preview-rec { position: absolute; top: var(--space-2); right: var(--space-2); display: inline-flex; align-items: center; gap: 6px; padding: var(--space-1) var(--space-2); background: var(--color-overlay); font: 500 var(--text-xs)/1.4 var(--font-mono); font-variant-numeric: tabular-nums; }
.mrec-preview-rec i { width: 6px; height: 6px; border-radius: 50%; background: var(--color-record); animation: mrec-blink 1.2s steps(2, start) infinite; }
.mrec-preview-meta { position: absolute; bottom: var(--space-2); left: var(--space-2); padding: var(--space-1) var(--space-2); background: var(--color-overlay); color: var(--color-video-muted); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.mrec-preview-off { position: absolute; inset: 0; display: grid; place-items: center; align-content: center; gap: var(--space-2); color: var(--color-video-muted); font-size: var(--text-xs); pointer-events: none; }
.mrec-preview-off svg { width: 28px; height: 28px; color: var(--color-primary-bright); }
.mrec-disconnected { position: absolute; inset: 0; z-index: 3; display: flex; flex-direction: column; align-items: center; justify-content: center; gap: var(--space-2); padding: var(--space-3); background: hsl(220 30% 8% / 88%); color: var(--color-video-ink); text-align: center; }
.mrec-disconnected strong { font-size: var(--text-sm); }
.mrec-disconnected > span { color: var(--color-video-muted); font-size: var(--text-xs); }
.mrec-disconnected > div { display: flex; gap: var(--space-2); }
.mrec-disconnected button { min-height: 30px; padding: 0 var(--space-2h); border: 1px solid hsl(0 0% 98% / 24%); background: var(--color-overlay); color: var(--color-video-ink); font-size: var(--text-xs); cursor: pointer; }
.mrec-disconnected button:first-child { border-color: var(--color-primary-bright); color: var(--color-primary-bright); }
.mrec-disconnected button:disabled { opacity: .45; cursor: not-allowed; }
.mrec-hover { position: absolute; top: var(--space-2); right: var(--space-2); left: var(--space-2); z-index: 2; display: grid; grid-template-columns: 1fr 1fr; gap: var(--space-2); opacity: 0; pointer-events: none; transition: opacity 180ms; }
.mrec-preview:hover .mrec-hover, .mrec-hover:focus-within { opacity: 1; pointer-events: auto; }
.mrec-hover-btn { justify-self: start; display: inline-flex; align-items: center; gap: var(--space-1); min-height: 30px; padding: 0 var(--space-2); border: var(--border-w) solid hsl(0 0% 98% / 24%); background: var(--color-overlay); color: var(--color-video-ink); font-size: var(--text-xs); font-weight: 600; cursor: pointer; transition: border-color 180ms, background 180ms, color 180ms; }
.mrec-hover-btn.is-danger { justify-self: end; }
.mrec-hover-btn:hover { border-color: var(--color-primary-bright); background: hsl(220 30% 12% / 92%); color: var(--color-primary-bright); }
.mrec-hover-btn.is-danger:hover { border-color: var(--color-record); color: var(--color-record); }
.mrec-hover-btn svg { width: 14px; height: 14px; }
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
@keyframes mrec-blink { 50% { opacity: .15; } }
</style>
