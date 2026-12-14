<script setup lang="ts">
import type { CameraDevice, CameraFormatDto, Operation } from "../types";

// 信号源面板：本机设备 / 网络 RTSP 两种源；RTSP 的分辨率由码流决定，只保留录制帧率。
const props = defineProps<{
  devices: CameraDevice[];
  formats: CameraFormatDto[];
  selectedDeviceDescription?: string;
  controlsLocked: boolean;
  refreshing: boolean;
  cameraOpen: boolean;
  busy: boolean;
  operation: Operation;
  /** 当前源是否具备打开条件（设备已选或 RTSP 地址合法）。 */
  canOpen: boolean;
  rtspUrlValid: boolean;
}>();
const emit = defineEmits<{ refresh: []; open: []; close: [] }>();

const sourceMode = defineModel<"device" | "rtsp">("sourceMode", { required: true });
const rtspUrl = defineModel<string>("rtspUrl", { required: true });
const selectedDeviceIndex = defineModel<number>("selectedDeviceIndex", { required: true });
const selectedFormatIndex = defineModel<number>("selectedFormatIndex", { required: true });
const width = defineModel<number>("width", { required: true });
const height = defineModel<number>("height", { required: true });
const fps = defineModel<number>("fps", { required: true });

// 切换设备后格式选择失效，回到手动参数。
function onDeviceChange() {
  selectedFormatIndex.value = -1;
}

// 选中采集格式时把宽高帧率同步到表单。
function applySelectedFormat() {
  const format = props.formats[selectedFormatIndex.value];
  if (!format) return;
  width.value = format.width;
  height.value = format.height;
  fps.value = format.fps;
}
</script>

<template>
  <section class="app-control-section" aria-labelledby="source-title">
    <header class="app-control-head">
      <div class="app-panel-title"><span>02</span><h2 id="source-title">信号源</h2></div>
      <button class="app-icon-button" type="button" :disabled="refreshing || busy || cameraOpen || sourceMode === 'rtsp'" aria-label="刷新摄像头设备" title="刷新设备" @click="emit('refresh')">
        <svg :class="{ 'is-refreshing': refreshing }" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M20 6v5h-5"/><path d="M4 18v-5h5"/><path d="M6.1 9a7 7 0 0 1 11.5-2.6L20 11M4 13l2.4 4.6A7 7 0 0 0 17.9 15"/></svg>
      </button>
    </header>

    <div class="app-field">
      <label>信号源类型</label>
      <div class="app-segmented" role="group" aria-label="信号源类型">
        <button type="button" :class="{ 'is-active': sourceMode === 'device' }" :disabled="controlsLocked" :aria-pressed="sourceMode === 'device'" @click="sourceMode = 'device'">本机设备</button>
        <button type="button" :class="{ 'is-active': sourceMode === 'rtsp' }" :disabled="controlsLocked" :aria-pressed="sourceMode === 'rtsp'" @click="sourceMode = 'rtsp'">网络 RTSP</button>
      </div>
    </div>

    <template v-if="sourceMode === 'device'">
      <div class="app-field">
        <label for="camera-device">摄像头设备</label>
        <select id="camera-device" v-model.number="selectedDeviceIndex" :disabled="controlsLocked || refreshing" @change="onDeviceChange">
          <option :value="-1" disabled>{{ devices.length ? "请选择设备" : "未发现摄像头设备" }}</option>
          <option v-for="device in devices" :key="device.index" :value="device.index">{{ device.name }} · {{ device.backend }}</option>
        </select>
        <p v-if="selectedDeviceDescription" class="app-field-help" :title="selectedDeviceDescription">{{ selectedDeviceDescription }}</p>
      </div>
      <div class="app-field">
        <label for="camera-format">采集格式</label>
        <select id="camera-format" v-model.number="selectedFormatIndex" :disabled="controlsLocked || !formats.length" @change="applySelectedFormat">
          <option :value="-1">手动设置参数</option>
          <option v-for="(format, index) in formats" :key="`${format.width}-${format.height}-${format.fps}-${format.format}-${index}`" :value="index">
            {{ format.width }} × {{ format.height }} · {{ format.fps }} FPS · {{ format.format }}
          </option>
        </select>
      </div>
      <div class="app-params">
        <div class="app-field"><label for="camera-width">宽度</label><div class="app-unit"><input id="camera-width" v-model.number="width" type="number" min="1" step="1" :disabled="controlsLocked"><span>px</span></div></div>
        <div class="app-field"><label for="camera-height">高度</label><div class="app-unit"><input id="camera-height" v-model.number="height" type="number" min="1" step="1" :disabled="controlsLocked"><span>px</span></div></div>
        <div class="app-field"><label for="camera-fps">帧率</label><div class="app-unit"><input id="camera-fps" v-model.number="fps" type="number" min="1" step="1" :disabled="controlsLocked"><span>FPS</span></div></div>
      </div>
    </template>

    <template v-else>
      <div class="app-field">
        <label for="camera-rtsp">RTSP 地址</label>
        <input id="camera-rtsp" v-model.trim="rtspUrl" type="text" inputmode="url" placeholder="rtsp://192.168.1.10:554/live" :disabled="controlsLocked" spellcheck="false" autocomplete="off">
        <p class="app-field-help" :class="{ 'is-warning': rtspUrl.length > 0 && !rtspUrlValid }">
          {{ rtspUrlValid ? "分辨率与帧率取自码流，强制 TCP 传输" : "需以 rtsp:// 或 rtsps:// 开头，不能包含空格" }}
        </p>
      </div>
      <div class="app-field">
        <label for="rtsp-fps">录制帧率基准</label>
        <div class="app-unit"><input id="rtsp-fps" v-model.number="fps" type="number" min="1" max="120" step="1" :disabled="controlsLocked"><span>FPS</span></div>
      </div>
    </template>

    <button v-if="!cameraOpen" class="app-button app-button-primary app-button-full" type="button" :disabled="busy || !canOpen" @click="emit('open')">
      {{ operation === "open" ? (sourceMode === "rtsp" ? "正在连接…" : "正在打开…") : (sourceMode === "rtsp" ? "连接 RTSP" : "打开摄像头") }}
    </button>
    <button v-else class="app-button app-button-ghost app-button-full" type="button" :disabled="busy" @click="emit('close')">
      {{ operation === "close" ? "正在关闭…" : "关闭摄像头" }}
    </button>
  </section>
</template>
