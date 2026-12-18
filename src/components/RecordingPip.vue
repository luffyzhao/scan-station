<script setup lang="ts">
import { computed, nextTick, onBeforeUnmount, onMounted, reactive, ref } from "vue";
import type { CameraChannelContext } from "../composables/useCamera";

const props = defineProps<{ camera: CameraChannelContext }>();
const camera = props.camera;
const pip = ref<HTMLElement | null>(null);
const dragging = ref(false);
const position = reactive<{ left: number | null; top: number | null }>({ left: null, top: null });
const geometry = reactive({ left: 724, top: 480, width: 256, stageWidth: 1000 });
const dismissedResultPath = ref("");
let drag: { pointerId: number; offsetX: number; offsetY: number } | null = null;
let resizeObserver: ResizeObserver | null = null;

const pipStyle = computed(() =>
  position.left == null || position.top == null
    ? { right: "20px", bottom: "44px" }
    : { left: `${position.left}px`, top: `${position.top}px`, right: "auto", bottom: "auto" },
);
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
const savedStyle = computed(() => {
  const width = Math.min(520, geometry.stageWidth - 32);
  const desiredLeft = geometry.left + geometry.width - width;
  const clampedLeft = Math.min(Math.max(desiredLeft, 16), geometry.stageWidth - width - 16);
  return {
    width: `${width}px`,
    left: `${clampedLeft - geometry.left}px`,
    ...(geometry.top < 130 ? { top: "calc(100% + 8px)" } : { bottom: "calc(100% + 16px)" }),
  };
});
const recordDisabled = computed(
  () =>
    camera.busy.value ||
    !camera.cameraOpen.value ||
    camera.status.value.state === "stopping" ||
    (!camera.isRecording.value && camera.status.value.state !== "capturing"),
);
const recordText = computed(() => {
  if (camera.operation.value === "start") return "正在开始…";
  if (camera.operation.value === "stop" || camera.status.value.state === "stopping") return "收尾中…";
  return camera.status.value.state === "recording" ? camera.recordingClockText.value : "待机";
});

function refreshGeometry() {
  const element = pip.value;
  const stage = element?.parentElement;
  if (!element || !stage) return;
  if (position.left != null && position.top != null) {
    const maxX = Math.max(16, stage.clientWidth - element.offsetWidth - 16);
    const maxY = Math.max(16, stage.clientHeight - element.offsetHeight - 16);
    position.left = Math.min(Math.max(position.left, 16), maxX);
    position.top = Math.min(Math.max(position.top, 16), maxY);
  }
  const rect = element.getBoundingClientRect();
  const stageRect = stage.getBoundingClientRect();
  geometry.left = position.left ?? rect.left - stageRect.left;
  geometry.top = position.top ?? rect.top - stageRect.top;
  geometry.width = rect.width;
  geometry.stageWidth = stage.clientWidth;
}

function onPointerDown(event: PointerEvent) {
  if (event.button !== 0 || (event.target as HTMLElement).closest("button")) return;
  const element = pip.value;
  if (!element) return;
  const rect = element.getBoundingClientRect();
  drag = { pointerId: event.pointerId, offsetX: event.clientX - rect.left, offsetY: event.clientY - rect.top };
  event.currentTarget instanceof HTMLElement && event.currentTarget.setPointerCapture(event.pointerId);
  dragging.value = true;
  document.body.classList.add("is-dragging-pip");
  event.preventDefault();
}

function onPointerMove(event: PointerEvent) {
  if (!drag || drag.pointerId !== event.pointerId || !pip.value?.parentElement) return;
  const stage = pip.value.parentElement;
  const rect = stage.getBoundingClientRect();
  const maxX = Math.max(16, stage.clientWidth - pip.value.offsetWidth - 16);
  const maxY = Math.max(16, stage.clientHeight - pip.value.offsetHeight - 16);
  position.left = Math.min(Math.max(event.clientX - rect.left - drag.offsetX, 16), maxX);
  position.top = Math.min(Math.max(event.clientY - rect.top - drag.offsetY, 16), maxY);
  geometry.left = position.left;
  geometry.top = position.top;
  geometry.width = pip.value.offsetWidth;
  geometry.stageWidth = stage.clientWidth;
}

function endDrag(event: PointerEvent) {
  if (!drag || drag.pointerId !== event.pointerId) return;
  if (event.currentTarget instanceof HTMLElement && event.currentTarget.hasPointerCapture(event.pointerId)) {
    event.currentTarget.releasePointerCapture(event.pointerId);
  }
  drag = null;
  dragging.value = false;
  document.body.classList.remove("is-dragging-pip");
  refreshGeometry();
}

async function resetPosition() {
  position.left = null;
  position.top = null;
  await nextTick();
  refreshGeometry();
}

onMounted(() => {
  refreshGeometry();
  if (pip.value?.parentElement) {
    resizeObserver = new ResizeObserver(refreshGeometry);
    resizeObserver.observe(pip.value.parentElement);
  }
  window.addEventListener("resize", refreshGeometry);
});
onBeforeUnmount(() => {
  resizeObserver?.disconnect();
  resizeObserver = null;
  window.removeEventListener("resize", refreshGeometry);
  document.body.classList.remove("is-dragging-pip");
});
</script>

<template>
  <div
    ref="pip"
    class="stage-pip"
    :class="{ 'is-b-off': !camera.cameraOpen.value, 'is-rec-off': camera.status.value.state !== 'recording', 'is-dragging': dragging }"
    :style="pipStyle"
  >
    <div v-if="savedClip" class="stage-saved" role="status" :style="savedStyle">
      <span>已保存 {{ savedClip.seconds }}s · {{ savedClip.segments }} 段 · <b>{{ savedClip.name }}</b></span>
      <button type="button" :disabled="camera.openingPath.value" @click="camera.openRecording">打开目录</button>
      <button type="button" aria-label="关闭录制完成提示" @click="dismissedResultPath = savedClip.path">×</button>
    </div>

    <div
      class="stage-pip-view"
      title="按住拖动小窗"
      @pointerdown="onPointerDown"
      @pointermove="onPointerMove"
      @pointerup="endDrag"
      @pointercancel="endDrag"
      @lostpointercapture="endDrag"
      @dragstart.prevent
    >
      <img v-if="camera.previewUrl.value" class="stage-pip-video" :src="camera.previewUrl.value" alt="摄像头 B 录制画面">
      <div v-if="camera.previewUrl.value" class="stage-pip-shade" aria-hidden="true"></div>
      <span class="stage-pip-chip">
        <svg class="stage-pip-grip" viewBox="0 0 10 14" fill="currentColor" aria-hidden="true"><circle cx="2.5" cy="2.5" r="1.3"/><circle cx="7.5" cy="2.5" r="1.3"/><circle cx="2.5" cy="7" r="1.3"/><circle cx="7.5" cy="7" r="1.3"/><circle cx="2.5" cy="11.5" r="1.3"/><circle cx="7.5" cy="11.5" r="1.3"/></svg>
        CAM B · {{ camera.deviceName.value || "未选择信号源" }}
      </span>
      <button class="stage-pip-reset" type="button" aria-label="小窗复位到右下角" title="复位到右下角" @click="resetPosition">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="M3 12a9 9 0 1 0 3-6.7"/><path d="M3 4v5h5"/></svg>
      </button>
      <span v-if="camera.cameraOpen.value" class="stage-pip-meta">
        <span>{{ camera.formatLabel.value }}</span>
        <span v-if="camera.status.value.state === 'recording'" class="stage-pip-rec"><i aria-hidden="true"></i>REC <b>{{ camera.recordingClockText.value }}</b></span>
      </span>
      <span v-if="!camera.cameraOpen.value" class="stage-pip-off">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.6"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        摄像头 B 未开启
      </span>
    </div>

    <div class="stage-pip-bar" role="group" aria-label="录制摄像头操作">
      <button class="pip-tp" :class="{ 'is-on': camera.cameraOpen.value }" type="button" :disabled="camera.busy.value || (!camera.cameraOpen.value && !camera.canOpen.value)" :aria-pressed="camera.cameraOpen.value" @click="camera.cameraOpen.value ? camera.closeCamera() : camera.openCamera()">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        <span class="pip-tp-text"><b>摄像头 B</b><i>{{ camera.operation.value === "open" ? "正在打开…" : camera.operation.value === "close" ? "正在关闭…" : camera.cameraOpen.value ? "已开启" : "已关闭" }}</i></span>
      </button>
      <span class="pip-divider" aria-hidden="true"></span>
      <button class="pip-tp" :class="{ 'is-rec': camera.status.value.state === 'recording' }" type="button" :disabled="recordDisabled" :aria-pressed="camera.status.value.state === 'recording'" @click="camera.status.value.state === 'recording' ? camera.stopRecording() : camera.startRecording()">
        <svg viewBox="0 0 24 24" fill="currentColor" aria-hidden="true"><circle cx="12" cy="12" r="6"/></svg>
        <span class="pip-tp-text"><b>录制</b><i>{{ recordText }}</i></span>
      </button>
    </div>
  </div>
</template>

<style scoped>
.stage-pip { position: absolute; z-index: 12; width: 256px; background: var(--color-overlay); border: 1px solid hsl(0 0% 98% / 24%); box-shadow: 0 12px 32px hsl(220 30% 5% / 48%); }
.stage-pip.is-dragging { z-index: 20; box-shadow: 0 20px 48px hsl(220 30% 5% / 64%); }
.stage-pip-view { position: relative; aspect-ratio: 16 / 9; overflow: hidden; background: var(--color-preview); cursor: grab; user-select: none; touch-action: none; }
.stage-pip.is-dragging .stage-pip-view { cursor: grabbing; }
.stage-pip-video { width: 100%; height: 100%; object-fit: cover; pointer-events: none; }
.stage-pip-shade { position: absolute; inset: 0; pointer-events: none; background: linear-gradient(180deg, hsl(220 30% 5% / 66%), transparent 44%, transparent 56%, hsl(220 30% 5% / 74%)); }
.stage-pip-chip { position: absolute; top: 6px; left: 6px; max-width: 190px; display: inline-flex; align-items: center; gap: 6px; padding: 4px 6px; overflow: hidden; background: var(--color-overlay); color: var(--color-video-ink); font: 500 var(--text-xs)/1 var(--font-mono); white-space: nowrap; text-overflow: ellipsis; }
.stage-pip-grip { width: 10px; height: 14px; flex: none; color: var(--color-video-muted); }
.stage-pip-reset { position: absolute; top: 6px; right: 6px; display: grid; place-items: center; width: 26px; height: 22px; padding: 0; border: 0; background: var(--color-overlay); color: var(--color-video-ink); opacity: 0; cursor: pointer; transition: opacity 160ms; }
.stage-pip:hover .stage-pip-reset, .stage-pip:focus-within .stage-pip-reset, .stage-pip.is-dragging .stage-pip-reset, .stage-pip-reset:focus-visible { opacity: 1; }
.stage-pip-reset:hover { color: var(--color-primary-bright); }
.stage-pip-reset svg { width: 14px; height: 14px; }
.stage-pip-meta { position: absolute; right: 6px; bottom: 6px; left: 6px; display: flex; align-items: center; justify-content: space-between; gap: 6px; color: var(--color-video-muted); font: 500 var(--text-xs)/1 var(--font-mono); white-space: nowrap; text-shadow: 0 1px 3px var(--color-preview); pointer-events: none; }
.stage-pip-meta > span { padding: 4px 6px; background: hsl(220 30% 8% / 62%); }
.stage-pip-rec { display: inline-flex; align-items: center; gap: 6px; color: var(--color-video-ink); font-variant-numeric: tabular-nums; }
.stage-pip-rec i { width: 7px; height: 7px; border-radius: 50%; background: var(--color-record); animation: pip-blink 1.2s steps(2, start) infinite; }
.stage-pip-off { position: absolute; inset: 0; display: grid; place-items: center; align-content: center; gap: var(--space-2); color: var(--color-video-muted); font-size: var(--text-xs); pointer-events: none; }
.stage-pip-off svg { width: 24px; height: 24px; color: var(--color-primary-bright); }
.stage-pip-bar { display: flex; align-items: stretch; border-top: 1px solid hsl(0 0% 98% / 14%); }
.pip-tp { flex: 1; min-width: 0; min-height: 48px; display: flex; align-items: center; gap: var(--space-2); padding: 0 var(--space-3); border: 0; background: transparent; color: var(--color-video-muted); cursor: pointer; transition: background 180ms, color 180ms; }
.pip-tp:hover:not(:disabled) { background: hsl(220 30% 18% / 80%); color: var(--color-video-ink); }
.pip-tp:disabled { opacity: .45; cursor: not-allowed; }
.pip-tp svg { width: 20px; height: 20px; flex: none; }
.pip-tp-text { min-width: 0; display: flex; flex-direction: column; align-items: flex-start; line-height: 1.3; }
.pip-tp-text b { font-size: var(--text-xs); font-weight: 650; color: var(--color-video-ink); white-space: nowrap; }
.pip-tp-text i { font-style: normal; font: 500 var(--text-xs)/1.2 var(--font-mono); color: var(--color-video-muted); font-variant-numeric: tabular-nums; white-space: nowrap; }
.pip-tp.is-on .pip-tp-text i { color: var(--color-primary-bright); }
.pip-tp.is-rec svg, .pip-tp.is-rec .pip-tp-text i { color: var(--color-record); }
.pip-divider { width: 1px; background: hsl(0 0% 98% / 14%); }
.stage-saved { position: absolute; z-index: 9; display: flex; align-items: center; gap: var(--space-2h); padding: var(--space-2) var(--space-2h); background: var(--color-overlay); border: 1px solid hsl(220 30% 8% / 40%); color: var(--color-video-muted); font: 500 var(--text-xs)/1.4 var(--font-mono); }
.stage-saved span { min-width: 0; overflow-wrap: anywhere; }
.stage-saved b { color: var(--color-video-ink); font-weight: 500; }
.stage-saved button { flex: none; border: 1px solid var(--color-video-muted); background: transparent; color: var(--color-video-ink); padding: 2px var(--space-2); font-size: var(--text-xs); cursor: pointer; }
.stage-saved button:last-child { border: 0; padding: 2px; }
.stage-saved button:hover { border-color: var(--color-primary-bright); color: var(--color-primary-bright); }
:global(body.is-dragging-pip) { cursor: grabbing; user-select: none; }
@keyframes pip-blink { 50% { opacity: .15; } }
</style>
