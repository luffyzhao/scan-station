import { computed } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { MonitorStatus } from "../types";
import { emptyMonitorStatus, errorText, type CameraChannelContext } from "./useCamera";

/** 监听 composable 只绑定 monitor 角色通道；V4 传入 a。 */
export function useMonitor(camera: CameraChannelContext) {
  const { status, cameraOpen, disconnected, busy, operation, errorMessage, clearError, disposed } = camera;

  const monitorRunning = computed(() => status.value.monitor.running);
  const monitorStateText = computed(() => {
    if (operation.value === "monitor-start") return "正在启动…";
    if (operation.value === "monitor-stop") return "正在停止…";
    if (disconnected.value && monitorRunning.value) return "断连暂停";
    return monitorRunning.value ? "监听中" : "已停止";
  });
  const frameWidth = computed(() => status.value.width ?? camera.draft.width);
  const frameHeight = computed(() => status.value.height ?? camera.draft.height);
  const showScanWindow = computed(() => Math.max(frameWidth.value, frameHeight.value) > 1280);
  const monitorModeText = computed(() =>
    status.value.monitor.mode === "roi"
      ? "ROI 跟踪"
      : showScanWindow.value
        ? "YOLO + ROI"
        : "全图 YOLO",
  );
  const lastInferenceText = computed(() => {
    const value = status.value.monitor.lastInferenceMs;
    return monitorRunning.value && value != null ? `${value.toFixed(1)} ms` : "—";
  });

  async function startMonitoring() {
    if (camera.role !== "monitor" || busy.value || !cameraOpen.value || disconnected.value || monitorRunning.value) return;
    operation.value = "monitor-start";
    camera.markMutation();
    clearError();
    try {
      const result = await invoke<MonitorStatus>("start_monitoring", {
        channelId: camera.channelId,
      });
      if (!disposed.value) status.value.monitor = result;
    } catch (error) {
      if (!disposed.value) errorMessage.value = `启动条码监听失败：${errorText(error)}`;
    } finally {
      camera.markMutation();
      operation.value = "";
    }
  }

  async function stopMonitoring() {
    if (camera.role !== "monitor" || busy.value || !monitorRunning.value) return;
    operation.value = "monitor-stop";
    camera.markMutation();
    clearError();
    try {
      await invoke<void>("stop_monitoring", { channelId: camera.channelId });
      if (!disposed.value) {
        status.value.monitor = emptyMonitorStatus();
        camera.detections.value = [];
      }
    } catch (error) {
      if (!disposed.value) errorMessage.value = `停止条码监听失败：${errorText(error)}`;
    } finally {
      camera.markMutation();
      operation.value = "";
    }
  }

  return {
    monitorRunning,
    monitorStateText,
    monitorModeText,
    lastInferenceText,
    frameWidth,
    frameHeight,
    showScanWindow,
    startMonitoring,
    stopMonitoring,
  };
}

export type MonitorContext = ReturnType<typeof useMonitor>;
