<script setup lang="ts">
import type { CameraContext } from "../composables/useCamera";

// 信号源设置弹窗：本机设备 / 网络 RTSP 两种源；RTSP 的分辨率由码流决定，只保留录制帧率。
// 表单值与 useCamera 双向绑定（v-model 到 ref），改动即生效于下次打开。
const props = defineProps<{
  open: boolean;
  camera: CameraContext;
}>();
const emit = defineEmits<{ close: [] }>();

const {
  sourceMode, rtspUrl, selectedDeviceIndex, selectedFormatIndex,
  width, height, fps, devices, formats, selectedDevice,
  controlsLocked, refreshing, cameraOpen,
} = props.camera;

// 切换设备后格式选择失效，回到手动参数。
function onDeviceChange() {
  selectedFormatIndex.value = -1;
}

// 选中采集格式时把宽高帧率同步到表单。
function applySelectedFormat() {
  const format = formats.value[selectedFormatIndex.value];
  if (!format) return;
  width.value = format.width;
  height.value = format.height;
  fps.value = format.fps;
}
</script>

<template>
  <div class="ui-modal" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="msrc-title" :aria-hidden="!open" @click.self="emit('close')">
    <div class="ui-modal-panel">
      <header class="ui-modal-head">
        <div class="ui-modal-title"><span>01</span><h2 id="msrc-title">信号源</h2></div>
        <button class="ui-modal-close" type="button" aria-label="关闭信号源设置" @click="emit('close')">×</button>
      </header>
      <div class="ui-modal-body">
        <div class="ui-field">
          <label>信号源类型</label>
          <div class="ui-segmented" role="group" aria-label="信号源类型">
            <button type="button" :class="{ 'is-active': sourceMode === 'device' }" :disabled="controlsLocked" :aria-pressed="sourceMode === 'device'" @click="sourceMode = 'device'">本机设备</button>
            <button type="button" :class="{ 'is-active': sourceMode === 'rtsp' }" :disabled="controlsLocked" :aria-pressed="sourceMode === 'rtsp'" @click="sourceMode = 'rtsp'">网络 RTSP</button>
          </div>
        </div>

        <template v-if="sourceMode === 'device'">
          <div class="ui-field">
            <label for="msrc-device">摄像头设备</label>
            <div class="msrc-device-row">
              <select id="msrc-device" v-model.number="selectedDeviceIndex" :disabled="controlsLocked || refreshing" @change="onDeviceChange">
                <option :value="-1" disabled>{{ devices.length ? "请选择设备" : "未发现摄像头设备" }}</option>
                <option v-for="device in devices" :key="device.index" :value="device.index">{{ device.name }} · {{ device.backend }}</option>
              </select>
              <button class="msrc-refresh" type="button" :disabled="refreshing || cameraOpen" aria-label="刷新摄像头设备" title="刷新设备" @click="camera.refreshDevices">
                <svg :class="{ 'is-refreshing': refreshing }" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M20 6v5h-5"/><path d="M4 18v-5h5"/><path d="M6.1 9a7 7 0 0 1 11.5-2.6L20 11M4 13l2.4 4.6A7 7 0 0 0 17.9 15"/></svg>
              </button>
            </div>
            <p v-if="selectedDevice?.description" class="ui-field-help" :title="selectedDevice.description">{{ selectedDevice.description }}</p>
          </div>
          <div class="ui-field">
            <label for="msrc-format">采集格式</label>
            <select id="msrc-format" v-model.number="selectedFormatIndex" :disabled="controlsLocked || !formats.length" @change="applySelectedFormat">
              <option :value="-1">手动设置参数</option>
              <option v-for="(format, index) in formats" :key="`${format.width}-${format.height}-${format.fps}-${format.format}-${index}`" :value="index">
                {{ format.width }} × {{ format.height }} · {{ format.fps }} FPS · {{ format.format }}
              </option>
            </select>
          </div>
          <div class="msrc-params">
            <div class="ui-field"><label for="msrc-w">宽度</label><div class="msrc-unit"><input id="msrc-w" v-model.number="width" type="number" min="1" step="1" :disabled="controlsLocked"><span>px</span></div></div>
            <div class="ui-field"><label for="msrc-h">高度</label><div class="msrc-unit"><input id="msrc-h" v-model.number="height" type="number" min="1" step="1" :disabled="controlsLocked"><span>px</span></div></div>
            <div class="ui-field"><label for="msrc-fps">帧率</label><div class="msrc-unit"><input id="msrc-fps" v-model.number="fps" type="number" min="1" step="1" :disabled="controlsLocked"><span>FPS</span></div></div>
          </div>
        </template>

        <template v-else>
          <div class="ui-field">
            <label for="msrc-rtsp">RTSP 地址</label>
            <input id="msrc-rtsp" v-model.trim="rtspUrl" type="text" inputmode="url" placeholder="rtsp://192.168.1.10:554/live" :disabled="controlsLocked" spellcheck="false" autocomplete="off">
            <p class="ui-field-help" :class="{ 'is-warning': rtspUrl.length > 0 && !camera.rtspUrlValid.value }">
              {{ camera.rtspUrlValid.value ? "分辨率与帧率取自码流，强制 TCP 传输" : "需以 rtsp:// 或 rtsps:// 开头，不能包含空格" }}
            </p>
          </div>
          <div class="ui-field">
            <label for="msrc-rfps">录制帧率基准</label>
            <div class="msrc-unit"><input id="msrc-rfps" v-model.number="fps" type="number" min="1" max="120" step="1" :disabled="controlsLocked"><span>FPS</span></div>
          </div>
        </template>

        <p class="msrc-note">摄像头开启中修改源将先生效于下次打开；模型路径与置信度等监听参数只认 config.json。</p>
        <button class="ui-button ui-button-primary ui-button-full" type="button" @click="emit('close')">应用并关闭</button>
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
@keyframes msrc-spin { to { transform: rotate(360deg); } }
.msrc-note { margin: var(--space-2) 0 var(--space-3); padding-top: var(--space-2); border-top: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font-size: var(--text-xs); }
</style>
