<script setup lang="ts">
import { computed, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import AppHeader from "./components/AppHeader.vue";
import AlertBar from "./components/AlertBar.vue";
import CameraStage from "./components/CameraStage.vue";
import SourcePanel from "./components/SourcePanel.vue";
import RecordPanel from "./components/RecordPanel.vue";
import MonitorPanel from "./components/MonitorPanel.vue";
import ImageScanPanel from "./components/ImageScanPanel.vue";
import DetectionTable from "./components/DetectionTable.vue";
import { useCamera } from "./composables/useCamera";
import { useMonitor } from "./composables/useMonitor";
import { useImageScan } from "./composables/useImageScan";
import type { InitialSnapshot } from "./types";

const props = defineProps<{ snapshot?: InitialSnapshot | null }>();

// 组合根：状态全部来自 composable，模板只做组件组装。
// 自检阶段已枚举过的设备与读过的配置直接注入，主窗口不再重复这些耗时操作。
const camera = useCamera(props.snapshot ?? undefined);
const monitor = useMonitor(camera, props.snapshot?.config);
// 图片扫码复用监听面板的模型配置（路径/置信度/IoU）。
const imageScan = useImageScan({
  modelPath: monitor.monitorModelPath,
  confidence: monitor.monitorConfidence,
  iou: monitor.monitorIou,
});

const canStartRecording = computed(
  () => camera.cameraOpen.value && camera.status.value?.state === "capturing",
);
const stageDeviceName = computed(
  () => camera.status.value?.deviceName ?? camera.selectedDevice.value?.name ?? "",
);

// 参数变更后回写 config.json；300ms 防抖，避免输入框逐字触发磁盘写入。
let configSaveTimer: number | undefined;
watch(
  [monitor.monitorModelPath, monitor.monitorConfidence, monitor.monitorIou, camera.rtspUrl],
  () => {
    window.clearTimeout(configSaveTimer);
    configSaveTimer = window.setTimeout(() => {
      void invoke("save_config", {
        config: {
          modelPath: monitor.monitorModelPath.value,
          confidence: monitor.monitorConfidence.value,
          iou: monitor.monitorIou.value,
          rtspUrl: camera.rtspUrl.value,
        },
      }).catch(() => undefined);
    }, 300);
  },
);
</script>

<template>
  <div class="app-shell">
    <AppHeader :status-text="camera.statusText.value" :status-class="camera.statusClass.value" />

    <main class="app-main app-inner">
      <AlertBar
        :error-message="camera.errorMessage.value"
        :device-error="camera.status.value?.lastError"
        @close="camera.clearError"
      />

      <div class="app-workspace">
        <CameraStage
          :preview-url="camera.previewUrl.value"
          :frame-width="monitor.frameWidth.value"
          :frame-height="monitor.frameHeight.value"
          :device-name="stageDeviceName"
          :camera-open="camera.cameraOpen.value"
          :can-open="camera.canOpen.value"
          :busy="camera.busy.value"
          :operation="camera.operation.value"
          :is-recording="camera.isRecording.value"
          :recording-clock-text="camera.recordingClockText.value"
          :preview-timestamp="camera.previewTimestamp.value"
          :format-label="camera.formatLabel.value"
          :frame-text="camera.frameText.value"
          :last-inference-text="monitor.lastInferenceText.value"
          :captured-frames="camera.status.value?.capturedFrames ?? 0"
          :encoded-frames="camera.status.value?.encodedFrames ?? 0"
          :dropped-frames="camera.status.value?.droppedFrames ?? 0"
          :show-scan-window="monitor.showScanWindow.value"
          @open="camera.openCamera"
        />

        <aside class="app-panel app-controls" aria-label="摄像头控制台">
          <SourcePanel
            v-model:source-mode="camera.sourceMode.value"
            v-model:rtsp-url="camera.rtspUrl.value"
            v-model:selected-device-index="camera.selectedDeviceIndex.value"
            v-model:selected-format-index="camera.selectedFormatIndex.value"
            v-model:width="camera.width.value"
            v-model:height="camera.height.value"
            v-model:fps="camera.fps.value"
            :devices="camera.devices.value"
            :formats="camera.formats.value"
            :selected-device-description="camera.selectedDevice.value?.description"
            :controls-locked="camera.controlsLocked.value"
            :refreshing="camera.refreshing.value"
            :camera-open="camera.cameraOpen.value"
            :busy="camera.busy.value"
            :operation="camera.operation.value"
            :can-open="camera.canOpen.value"
            :rtsp-url-valid="camera.rtspUrlValid.value"
            @refresh="camera.refreshDevices"
            @open="camera.openCamera"
            @close="camera.closeCamera"
          />
          <RecordPanel
            :recording-clock-text="camera.recordingClockText.value"
            :recording-caption="camera.recordingCaption.value"
            :is-recording="camera.isRecording.value"
            :can-start="canStartRecording"
            :busy="camera.busy.value"
            :operation="camera.operation.value"
            :output-path="camera.recordingResult.value?.path"
            :opening-path="camera.openingPath.value"
            @start="camera.startRecording"
            @stop="camera.stopRecording"
            @open-file="camera.openRecording"
          />
          <MonitorPanel
            v-model:model-path="monitor.monitorModelPath.value"
            v-model:confidence="monitor.monitorConfidence.value"
            v-model:iou="monitor.monitorIou.value"
            :monitor-running="monitor.monitorRunning.value"
            :monitor-state-text="monitor.monitorStateText.value"
            :monitor-config-locked="monitor.monitorConfigLocked.value"
            :busy="camera.busy.value"
            :camera-open="camera.cameraOpen.value"
            :operation="camera.operation.value"
            :mode-text="monitor.monitorModeText.value"
            :inference-frames="camera.status.value?.monitor.inferenceFrames ?? 0"
            :roi-frames="camera.status.value?.monitor.roiFrames ?? 0"
            :yolo-skipped="camera.status.value?.monitor.yoloSkipped ?? 0"
            :trigger-reason="camera.status.value?.monitor.triggerReason"
            :last-error="camera.status.value?.monitor.lastError"
            :show-scan-window="monitor.showScanWindow.value"
            @start="monitor.startMonitoring"
            @stop="monitor.stopMonitoring"
          />
          <ImageScanPanel
            :preview-url="imageScan.previewUrl.value"
            :file-name="imageScan.fileName.value"
            :scanning="imageScan.scanning.value"
            :result="imageScan.result.value"
            :error-message="imageScan.errorMessage.value"
            :detections="imageScan.detections.value"
            :decoded-count="imageScan.decodedCount.value"
            :can-rescan="imageScan.canRescan.value"
            @pick="imageScan.scanFile"
            @rescan="imageScan.rescan"
          />
        </aside>
      </div>

      <section class="app-panel app-details" aria-label="检测详情">
        <DetectionTable
          :detections="monitor.monitorDetections.value"
          :monitor-running="monitor.monitorRunning.value"
        />
      </section>
      <p class="app-note"><span>预览叠加检测框；MP4 始终保留原始画面。</span><span>状态每秒自动更新 · 关闭页面时自动关闭摄像头</span></p>
    </main>

    <footer class="app-footer"><div class="app-inner"><span>LUFFY WORKSTATION / SWISS COMPACT</span><span>停止录制后将完成编码器 drain 与文件封装</span></div></footer>
  </div>
</template>
