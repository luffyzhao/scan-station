<script setup lang="ts">
import { computed } from "vue";
import AppHeader from "./components/AppHeader.vue";
import AlertBar from "./components/AlertBar.vue";
import CameraStage from "./components/CameraStage.vue";
import SourcePanel from "./components/SourcePanel.vue";
import RecordPanel from "./components/RecordPanel.vue";
import MonitorPanel from "./components/MonitorPanel.vue";
import DetectionTable from "./components/DetectionTable.vue";
import PipelineMetrics from "./components/PipelineMetrics.vue";
import { useCamera } from "./composables/useCamera";
import { useMonitor } from "./composables/useMonitor";

// 组合根：状态全部来自 composable，模板只做组件组装。
const camera = useCamera();
const monitor = useMonitor(camera);

const canStartRecording = computed(
  () => camera.cameraOpen.value && camera.status.value?.state === "capturing",
);
const stageDeviceName = computed(
  () => camera.status.value?.deviceName ?? camera.selectedDevice.value?.name ?? "",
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
          :can-open="camera.selectedDeviceIndex.value >= 0"
          :busy="camera.busy.value"
          :operation="camera.operation.value"
          :is-recording="camera.isRecording.value"
          :recording-clock-text="camera.recordingClockText.value"
          :preview-timestamp="camera.previewTimestamp.value"
          :format-label="camera.formatLabel.value"
          :frame-text="camera.frameText.value"
          :last-inference-text="monitor.lastInferenceText.value"
          :scan-window="monitor.scanWindow.value"
          :show-scan-window="monitor.showScanWindow.value"
          :scan-window-locked="monitor.monitorConfigLocked.value"
          @open="camera.openCamera"
          @update:scan-window="monitor.scanWindow.value = $event"
        />

        <aside class="app-panel app-controls" aria-label="摄像头控制台">
          <SourcePanel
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
            v-model:scan-window="monitor.scanWindow.value"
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
            @reset-scan-window="monitor.resetScanWindow"
          />
        </aside>
      </div>

      <section class="app-panel app-details" aria-label="检测与采集详情">
        <DetectionTable
          :detections="monitor.monitorDetections.value"
          :monitor-running="monitor.monitorRunning.value"
        />
        <PipelineMetrics
          :captured-frames="camera.status.value?.capturedFrames ?? 0"
          :encoded-frames="camera.status.value?.encodedFrames ?? 0"
          :dropped-frames="camera.status.value?.droppedFrames ?? 0"
          :dropped-rate="camera.droppedRate.value"
        />
      </section>
      <p class="app-note"><span>预览叠加检测框；MP4 始终保留原始画面。</span><span>状态每秒自动更新 · 关闭页面时自动关闭摄像头</span></p>
    </main>

    <footer class="app-footer"><div class="app-inner"><span>LUFFY WORKSTATION / SWISS COMPACT</span><span>停止录制后将完成编码器 drain 与文件封装</span></div></footer>
  </div>
</template>
