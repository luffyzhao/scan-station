import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { openPath } from "@tauri-apps/plugin-opener";
import type {
  CameraDevice,
  CameraPreview,
  CameraStatus,
  MonitorStatus,
  Operation,
  RecordingResult,
} from "../types";

/** 摄像头会话：设备枚举、打开/关闭、状态轮询、预览事件、录制与操作锁。 */
export function useCamera() {
  const devices = ref<CameraDevice[]>([]);
  const selectedDeviceIndex = ref(-1);
  const selectedFormatIndex = ref(-1);
  const width = ref(640);
  const height = ref(480);
  const fps = ref(30);
  const status = ref<CameraStatus | null>(null);
  const cameraOpen = ref(false);
  const previewUrl = ref("");
  const previewCapturedAtMs = ref<number | null>(null);
  const recordingResult = ref<RecordingResult | null>(null);
  const recordingStartedAt = ref<number | null>(null);
  const recordingNow = ref(Date.now());
  const errorMessage = ref("");
  const operation = ref<Operation>("");
  const refreshing = ref(false);
  const openingPath = ref(false);
  /** 组件销毁标记：异步回调落地前统一检查，避免写已卸载状态。 */
  const disposed = ref(false);

  let statusTimer: number | undefined;
  let statusRequestInFlight = false;
  let previewUnlisten: UnlistenFn | null = null;

  const selectedDevice = computed(() =>
    devices.value.find((device) => device.index === selectedDeviceIndex.value),
  );
  const formats = computed(() => selectedDevice.value?.formats ?? []);
  const busy = computed(() => operation.value !== "");
  const controlsLocked = computed(() => cameraOpen.value || busy.value);
  const statusText = computed(() => {
    if (operation.value === "open") return "正在打开摄像头…";
    if (operation.value === "close") return "正在关闭摄像头…";
    if (operation.value === "start") return "正在开始录制…";
    if (operation.value === "stop") return "正在停止录制…";
    if (operation.value === "monitor-start") return "正在启动条码监听…";
    if (operation.value === "monitor-stop") return "正在停止条码监听…";

    const labels: Record<CameraStatus["state"], string> = {
      idle: "未打开",
      capturing: "预览中",
      recording: "录制中",
      stopping: "正在停止",
      error: "摄像头错误",
    };
    return status.value ? labels[status.value.state] : "正在获取状态…";
  });
  const statusClass = computed(() => status.value?.state ?? "idle");
  const isRecording = computed(
    () => status.value?.state === "recording" || status.value?.state === "stopping",
  );
  const formatLabel = computed(() => {
    const currentWidth = status.value?.width ?? width.value;
    const currentHeight = status.value?.height ?? height.value;
    const currentFps = status.value?.fps ?? fps.value;
    return `${currentWidth} × ${currentHeight} / ${currentFps} FPS`;
  });
  const frameText = computed(() => String(status.value?.capturedFrames ?? 0).padStart(6, "0"));
  const previewTimestamp = computed(() => {
    if (previewCapturedAtMs.value == null) return "—";
    const date = new Date(previewCapturedAtMs.value);
    const time = date.toLocaleTimeString("zh-CN", { hour12: false });
    return `${time}.${String(date.getMilliseconds()).padStart(3, "0")}`;
  });
  const recordingClockText = computed(() => {
    let durationMs = recordingResult.value?.durationMs ?? 0;
    if (isRecording.value && recordingStartedAt.value != null) {
      durationMs = Math.max(0, recordingNow.value - recordingStartedAt.value);
    }
    const totalSeconds = Math.floor(durationMs / 1000);
    const hours = Math.floor(totalSeconds / 3600);
    const minutes = Math.floor(totalSeconds / 60) % 60;
    const seconds = totalSeconds % 60;
    return [hours, minutes, seconds].map((value) => String(value).padStart(2, "0")).join(":");
  });
  const durationText = computed(() =>
    recordingResult.value
      ? `${(recordingResult.value.durationMs / 1000).toFixed(2)} 秒`
      : "",
  );
  const recordingCaption = computed(() => {
    if (status.value?.state === "stopping") return "正在完成编码器 drain 与文件封装";
    if (status.value?.state === "recording") return "正在写入本地文件";
    if (recordingResult.value) return `最近录制 · ${durationText.value}`;
    return cameraOpen.value ? "预览正常，可以开始录制" : "等待摄像头连接";
  });
  const droppedRate = computed(() => {
    const captured = status.value?.capturedFrames ?? 0;
    const dropped = status.value?.droppedFrames ?? 0;
    return captured > 0 ? `${((dropped / captured) * 100).toFixed(2)}%` : "0.00%";
  });

  function errorText(error: unknown): string {
    return error instanceof Error ? error.message : String(error);
  }

  function clearError() {
    errorMessage.value = "";
  }

  function emptyMonitorStatus(): MonitorStatus {
    return {
      running: false,
      inferenceFrames: 0,
      roiFrames: 0,
      mode: "yolo",
      lastInferenceMs: null,
      lastError: null,
      detections: [],
      triggerReason: null,
      yoloSkipped: 0,
    };
  }

  async function refreshDevices() {
    if (refreshing.value || busy.value || cameraOpen.value) return;
    refreshing.value = true;
    clearError();
    try {
      const list = await invoke<CameraDevice[]>("list_cameras");
      if (disposed.value) return;
      devices.value = list;
      const selectionExists = list.some(
        (device) => device.index === selectedDeviceIndex.value,
      );
      if (!selectionExists) {
        selectedDeviceIndex.value = list[0]?.index ?? -1;
        selectedFormatIndex.value = -1;
      }
    } catch (error) {
      if (!disposed.value) errorMessage.value = `获取设备失败：${errorText(error)}`;
    } finally {
      refreshing.value = false;
    }
  }

  async function pollStatus() {
    if (statusRequestInFlight || disposed.value) return;
    statusRequestInFlight = true;
    recordingNow.value = Date.now();
    try {
      const current = await invoke<CameraStatus>("get_camera_status");
      if (disposed.value) return;
      cameraOpen.value = current.state !== "idle" && current.deviceName != null;
      if (!cameraOpen.value) {
        current.monitor.running = false;
        current.monitor.detections = [];
      }
      if ((current.state === "recording" || current.state === "stopping") && recordingStartedAt.value == null) {
        recordingStartedAt.value = Date.now();
      }
      if (current.state !== "recording" && current.state !== "stopping" && operation.value !== "start") {
        recordingStartedAt.value = null;
      }
      status.value = current;
    } catch (error) {
      if (!disposed.value) errorMessage.value = `获取状态失败：${errorText(error)}`;
    } finally {
      statusRequestInFlight = false;
    }
  }

  async function openCamera() {
    const device = selectedDevice.value;
    if (!device || busy.value || cameraOpen.value) {
      if (!device) errorMessage.value = "请先选择摄像头设备。";
      return;
    }
    if (width.value <= 0 || height.value <= 0 || fps.value <= 0) {
      errorMessage.value = "宽度、高度和帧率必须大于 0。";
      return;
    }

    operation.value = "open";
    clearError();
    recordingResult.value = null;
    recordingStartedAt.value = null;
    previewUrl.value = "";
    previewCapturedAtMs.value = null;
    try {
      await invoke("open_camera", {
        request: {
          index: device.index,
          width: width.value,
          height: height.value,
          fps: fps.value,
        },
      });
      if (disposed.value) return;
      cameraOpen.value = true;
      status.value = {
        state: "capturing",
        deviceName: device.name,
        width: width.value,
        height: height.value,
        fps: fps.value,
        capturedFrames: 0,
        encodedFrames: 0,
        droppedFrames: 0,
        monitor: emptyMonitorStatus(),
      };
    } catch (error) {
      if (!disposed.value) errorMessage.value = `打开摄像头失败：${errorText(error)}`;
    } finally {
      operation.value = "";
    }
  }

  async function closeCamera() {
    if (busy.value || !cameraOpen.value) return;
    operation.value = "close";
    clearError();
    try {
      await invoke("close_camera");
      if (disposed.value) return;
      cameraOpen.value = false;
      previewUrl.value = "";
      previewCapturedAtMs.value = null;
      recordingStartedAt.value = null;
      status.value = {
        state: "idle",
        capturedFrames: status.value?.capturedFrames ?? 0,
        encodedFrames: status.value?.encodedFrames ?? 0,
        droppedFrames: status.value?.droppedFrames ?? 0,
        monitor: emptyMonitorStatus(),
      };
    } catch (error) {
      if (!disposed.value) errorMessage.value = `关闭摄像头失败：${errorText(error)}`;
    } finally {
      operation.value = "";
    }
  }

  async function startRecording() {
    if (busy.value || !cameraOpen.value || status.value?.state !== "capturing") {
      return;
    }
    operation.value = "start";
    clearError();
    try {
      const result = await invoke<RecordingResult>("start_recording");
      if (disposed.value) return;
      recordingResult.value = result;
      recordingStartedAt.value = Date.now();
      recordingNow.value = recordingStartedAt.value;
      if (status.value) status.value.state = "recording";
    } catch (error) {
      if (!disposed.value) errorMessage.value = `开始录制失败：${errorText(error)}`;
    } finally {
      operation.value = "";
    }
  }

  async function stopRecording() {
    if (busy.value || !cameraOpen.value || status.value?.state !== "recording") {
      return;
    }
    operation.value = "stop";
    clearError();
    if (status.value) status.value.state = "stopping";
    try {
      const result = await invoke<RecordingResult>("stop_recording");
      if (disposed.value) return;
      recordingResult.value = result;
      recordingStartedAt.value = null;
      recordingNow.value = Date.now();
      if (status.value) status.value.state = "capturing";
    } catch (error) {
      if (!disposed.value) {
        errorMessage.value = `停止录制失败：${errorText(error)}`;
        if (status.value) status.value.state = "recording";
      }
    } finally {
      operation.value = "";
    }
  }

  async function openRecording() {
    const path = recordingResult.value?.path;
    if (!path || openingPath.value) return;
    openingPath.value = true;
    clearError();
    try {
      await openPath(path);
    } catch (error) {
      if (!disposed.value) errorMessage.value = `打开录制文件失败：${errorText(error)}`;
    } finally {
      openingPath.value = false;
    }
  }

  async function setupPreviewListener() {
    try {
      const unlisten = await listen<CameraPreview>("camera-preview", (event) => {
        if (disposed.value) return;
        previewUrl.value = `data:image/jpeg;base64,${event.payload.jpegBase64}`;
        previewCapturedAtMs.value = event.payload.capturedAtMs;
      });
      if (disposed.value) unlisten();
      else previewUnlisten = unlisten;
    } catch (error) {
      if (!disposed.value) errorMessage.value = `监听预览失败：${errorText(error)}`;
    }
  }

  onMounted(() => {
    void setupPreviewListener();
    void refreshDevices();
    void pollStatus();
    statusTimer = window.setInterval(() => void pollStatus(), 1000);
  });

  onBeforeUnmount(() => {
    disposed.value = true;
    if (statusTimer !== undefined) window.clearInterval(statusTimer);
    previewUnlisten?.();
    previewUnlisten = null;
    void invoke("close_camera").catch(() => undefined);
  });

  return {
    devices,
    selectedDeviceIndex,
    selectedFormatIndex,
    width,
    height,
    fps,
    status,
    cameraOpen,
    previewUrl,
    previewCapturedAtMs,
    recordingResult,
    errorMessage,
    operation,
    refreshing,
    openingPath,
    disposed,
    selectedDevice,
    formats,
    busy,
    controlsLocked,
    statusText,
    statusClass,
    isRecording,
    formatLabel,
    frameText,
    previewTimestamp,
    recordingClockText,
    recordingCaption,
    droppedRate,
    clearError,
    refreshDevices,
    openCamera,
    closeCamera,
    startRecording,
    stopRecording,
    openRecording,
  };
}

export type CameraContext = ReturnType<typeof useCamera>;
