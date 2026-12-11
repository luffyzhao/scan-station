import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { DEFAULT_SCAN_WINDOW, type MonitorStatus, type ScanWindow } from "../types";
import type { CameraContext } from "./useCamera";

/** 条码监听：模型参数、识别区（scanWindow）、启动/停止与统计文本。 */
export function useMonitor(camera: CameraContext) {
  const { status, cameraOpen, busy, operation, errorMessage, clearError, disposed } = camera;

  const monitorModelPath = ref("models/barcode-yolo.onnx");
  const monitorConfidence = ref(0.6);
  const monitorIou = ref(0.45);
  /** 识别区（0~1 相对比例），供预览叠加层与监听面板共享。 */
  const scanWindow = ref<ScanWindow>({ ...DEFAULT_SCAN_WINDOW });

  const monitorRunning = computed(() => status.value?.monitor.running ?? false);
  const monitorDetections = computed(() => status.value?.monitor.detections ?? []);
  const monitorConfigLocked = computed(
    () =>
      monitorRunning.value ||
      operation.value === "monitor-start" ||
      operation.value === "monitor-stop",
  );
  const monitorStateText = computed(() => {
    if (operation.value === "monitor-start") return "正在启动…";
    if (operation.value === "monitor-stop") return "正在停止…";
    return monitorRunning.value ? "运行中" : "未运行";
  });
  /** 当前帧真实分辨率：优先取后端状态，未打开时回退到表单配置。 */
  const frameWidth = computed(() => status.value?.width ?? camera.width.value);
  const frameHeight = computed(() => status.value?.height ?? camera.height.value);
  /** 高分辨率（最大边 > 640）才显示识别区，低分辨率走全图。 */
  const showScanWindow = computed(() => Math.max(frameWidth.value, frameHeight.value) > 640);
  const monitorModeText = computed(() =>
    status.value?.monitor.mode === "roi"
      ? "ROI 跟踪"
      : showScanWindow.value
        ? "识别区 YOLO"
        : "全图 YOLO",
  );
  const lastInferenceText = computed(() => {
    const value = status.value?.monitor.lastInferenceMs;
    return value == null ? "—" : `${value.toFixed(1)} ms`;
  });
  const detectionCount = computed(() =>
    String(monitorDetections.value.length).padStart(2, "0"),
  );

  function resetScanWindow() {
    scanWindow.value = { ...DEFAULT_SCAN_WINDOW };
  }

  // 切换分辨率或重开摄像头时，识别区重置为默认中心区域。
  watch([frameWidth, frameHeight], resetScanWindow);

  /** 发出请求前把识别区夹取到合法范围（x+width <= 1），避免后端校验失败。 */
  function sanitizedScanWindow(): ScanWindow {
    const clamp01 = (value: number) => Math.min(1, Math.max(0, value));
    const x = clamp01(scanWindow.value.x);
    const y = clamp01(scanWindow.value.y);
    const width = Math.min(clamp01(scanWindow.value.width), 1 - x);
    const height = Math.min(clamp01(scanWindow.value.height), 1 - y);
    return { x, y, width, height };
  }

  async function startMonitoring() {
    if (busy.value || !cameraOpen.value || monitorRunning.value) return;

    const modelPath = monitorModelPath.value.trim();
    if (!modelPath) {
      errorMessage.value = "请输入模型路径。";
      return;
    }
    if (
      !Number.isFinite(monitorConfidence.value) ||
      monitorConfidence.value < 0 ||
      monitorConfidence.value > 1
    ) {
      errorMessage.value = "置信度必须在 0 到 1 之间。";
      return;
    }
    if (
      !Number.isFinite(monitorIou.value) ||
      monitorIou.value < 0 ||
      monitorIou.value > 1
    ) {
      errorMessage.value = "IoU 必须在 0 到 1 之间。";
      return;
    }

    operation.value = "monitor-start";
    clearError();
    try {
      const result = await invoke<MonitorStatus>("start_monitoring", {
        request: {
          modelPath,
          confidence: monitorConfidence.value,
          iou: monitorIou.value,
          // 低分辨率传 null，后端走整幅画面。
          scanWindow: showScanWindow.value ? sanitizedScanWindow() : null,
        },
      });
      if (disposed.value) return;
      if (status.value) status.value.monitor = result;
    } catch (error) {
      if (!disposed.value)
        errorMessage.value = `启动条码监听失败：${error instanceof Error ? error.message : String(error)}`;
    } finally {
      operation.value = "";
    }
  }

  async function stopMonitoring() {
    if (busy.value || !monitorRunning.value) return;
    operation.value = "monitor-stop";
    clearError();
    try {
      await invoke<void>("stop_monitoring");
      if (disposed.value) return;
      if (status.value) status.value.monitor.running = false;
    } catch (error) {
      if (!disposed.value)
        errorMessage.value = `停止条码监听失败：${error instanceof Error ? error.message : String(error)}`;
    } finally {
      operation.value = "";
    }
  }

  return {
    monitorModelPath,
    monitorConfidence,
    monitorIou,
    scanWindow,
    monitorRunning,
    monitorDetections,
    monitorConfigLocked,
    monitorStateText,
    monitorModeText,
    lastInferenceText,
    detectionCount,
    frameWidth,
    frameHeight,
    showScanWindow,
    resetScanWindow,
    startMonitoring,
    stopMonitoring,
  };
}
