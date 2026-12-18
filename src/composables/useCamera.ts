import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { openPath } from "@tauri-apps/plugin-opener";
import type {
  BarcodeDetection,
  CameraDevice,
  CameraPreview,
  InitialSnapshot,
  CameraSource,
  CameraStatus,
  MonitorStatus,
  Operation,
  RecordingResult,
} from "../types";

/** RTSP 地址本地缓存键：下次启动直接回填上一次连过的地址。 */
const RTSP_STORAGE_KEY = "luffy-workstation.rtsp-url";

function readStoredRtspUrl(): string {
  try {
    return window.localStorage.getItem(RTSP_STORAGE_KEY) ?? "";
  } catch {
    return "";
  }
}

function storeRtspUrl(url: string) {
  try {
    window.localStorage.setItem(RTSP_STORAGE_KEY, url);
  } catch {
    // 隐私模式下 localStorage 可能不可用，忽略即可。
  }
}

/** 摄像头会话：设备枚举、打开/关闭、状态轮询、预览事件、录制与操作锁。 */
export function useCamera(snapshot?: InitialSnapshot) {
  const devices = ref<CameraDevice[]>(snapshot?.cameras ?? []);
  const selectedDeviceIndex = ref(snapshot?.cameras[0]?.index ?? -1);
  const selectedFormatIndex = ref(-1);
  const width = ref(640);
  const height = ref(480);
  const fps = ref(30);
  /** 信号源类型：本机采集设备，或局域网 RTSP 摄像头。 */
  const sourceMode = ref<"device" | "rtsp">("device");
  const rtspUrl = ref(snapshot?.config.rtspUrl || readStoredRtspUrl());
  const status = ref<CameraStatus | null>(null);
  const cameraOpen = ref(false);
  /** 预览图像是后端 MJPEG 流：<img> 直连该地址，不再走 IPC/base64。 */
  const previewStreamUrl = ref("");
  const previewUrl = ref("");
  /** 检测框（原图像素坐标）：后端 200ms 一刷的 camera-detections 事件，前端 SVG 叠加。 */
  const detections = ref<BarcodeDetection[]>([]);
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
  let detectionsUnlisten: UnlistenFn | null = null;

  const selectedDevice = computed(() =>
    devices.value.find((device) => device.index === selectedDeviceIndex.value),
  );
  const formats = computed(() => selectedDevice.value?.formats ?? []);
  /** RTSP 地址必须带 rtsp/rtsps 协议头且不含空白。 */
  const rtspUrlValid = computed(() => /^rtsps?:\/\/\S+$/i.test(rtspUrl.value.trim()));
  const canOpen = computed(() =>
    sourceMode.value === "rtsp" ? rtspUrlValid.value : selectedDeviceIndex.value >= 0,
  );
  const busy = computed(() => operation.value !== "");
  const controlsLocked = computed(() => cameraOpen.value || busy.value);
  const statusText = computed(() => {
    if (operation.value === "open") {
      return sourceMode.value === "rtsp" ? "正在连接 RTSP…" : "正在打开摄像头…";
    }
    if (operation.value === "close") {
      return sourceMode.value === "rtsp" ? "正在断开 RTSP…" : "正在关闭摄像头…";
    }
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
    if (busy.value || cameraOpen.value) return;

    const useRtsp = sourceMode.value === "rtsp";
    const device = selectedDevice.value;
    if (!useRtsp && !device) {
      errorMessage.value = "请先选择摄像头设备。";
      return;
    }
    if (useRtsp && !rtspUrlValid.value) {
      errorMessage.value = "请填写有效的 RTSP 地址（rtsp:// 或 rtsps:// 开头，且不含空格）。";
      return;
    }
    if (!useRtsp && (width.value <= 0 || height.value <= 0 || fps.value <= 0)) {
      errorMessage.value = "宽度、高度和帧率必须大于 0。";
      return;
    }
    if (fps.value <= 0) {
      errorMessage.value = "帧率必须大于 0。";
      return;
    }

    const url = rtspUrl.value.trim();
    const source: CameraSource = useRtsp
      ? { kind: "rtsp", url }
      : { kind: "device", index: device!.index };

    operation.value = "open";
    clearError();
    recordingResult.value = null;
    recordingStartedAt.value = null;
    previewUrl.value = "";
    previewCapturedAtMs.value = null;
    detections.value = [];
    try {
      // 后端返回的是打开后的真实状态：RTSP 的分辨率来自码流，不能沿用表单值。
      const current = await invoke<CameraStatus>("open_camera", {
        request: {
          source,
          width: width.value,
          height: height.value,
          fps: fps.value,
        },
      });
      if (disposed.value) return;
      cameraOpen.value = true;
      if (useRtsp) storeRtspUrl(url);
      // 带时间戳参数强制 <img> 重新建立 MJPEG 连接（关闭再打开时旧连接可能还挂着）。
      previewUrl.value = previewStreamUrl.value
        ? `${previewStreamUrl.value}?t=${Date.now()}`
        : "";
      status.value = {
        ...current,
        state: current.state === "idle" ? "capturing" : current.state,
        deviceName: current.deviceName ?? (useRtsp ? url : device?.name ?? null),
        monitor: current.monitor ?? emptyMonitorStatus(),
      };
      if (current.width && current.height) {
        // 把码流真实参数回填到链路，避免录制/预览标注继续显示表单里的旧值。
        width.value = current.width;
        height.value = current.height;
      }
      if (current.fps) fps.value = current.fps;
    } catch (error) {
      if (!disposed.value) errorMessage.value = `打开信号源失败：${errorText(error)}`;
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
      detections.value = [];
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
      if (!disposed.value) errorMessage.value = `打开录制目录失败：${errorText(error)}`;
    } finally {
      openingPath.value = false;
    }
  }

  async function setupPreviewListener() {
    // 图像走 MJPEG 流，这里只收元数据事件刷新 HUD 时间戳。
    try {
      const unlisten = await listen<CameraPreview>("camera-preview", (event) => {
        if (disposed.value) return;
        previewCapturedAtMs.value = event.payload.capturedAtMs;
      });
      if (disposed.value) unlisten();
      else previewUnlisten = unlisten;

      const unlistenDetections = await listen<BarcodeDetection[]>("camera-detections", (event) => {
        if (disposed.value) return;
        detections.value = event.payload;
      });
      if (disposed.value) unlistenDetections();
      else detectionsUnlisten = unlistenDetections;
    } catch (error) {
      if (!disposed.value) errorMessage.value = `监听预览失败：${errorText(error)}`;
    }
  }

  onMounted(() => {
    void setupPreviewListener();
    void invoke<string>("get_preview_stream_url")
      .then((url) => {
        if (!disposed.value) previewStreamUrl.value = url;
      })
      .catch((error) => {
        if (!disposed.value) errorMessage.value = `获取预览流地址失败：${errorText(error)}`;
      });
    // 自检阶段已枚举过设备，直接复用快照；无快照（浏览器预览）时才重新枚举。
    if (!snapshot) void refreshDevices();
    else if (snapshot.cameras.length === 0) void refreshDevices();
    void pollStatus();
    statusTimer = window.setInterval(() => void pollStatus(), 1000);
  });

  onBeforeUnmount(() => {
    disposed.value = true;
    if (statusTimer !== undefined) window.clearInterval(statusTimer);
    previewUnlisten?.();
    previewUnlisten = null;
    detectionsUnlisten?.();
    detectionsUnlisten = null;
    void invoke("close_camera").catch(() => undefined);
  });

  return {
    devices,
    selectedDeviceIndex,
    selectedFormatIndex,
    width,
    height,
    fps,
    sourceMode,
    rtspUrl,
    rtspUrlValid,
    canOpen,
    status,
    cameraOpen,
    previewUrl,
    previewCapturedAtMs,
    detections,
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
