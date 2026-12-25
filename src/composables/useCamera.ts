import { computed, onBeforeUnmount, onMounted, reactive, ref, shallowRef, type Ref } from "vue";
import { invoke, isTauri } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import { openPath } from "@tauri-apps/plugin-opener";
import type {
  BarcodeDetection,
  CameraConnection,
  CameraDevice,
  CameraPreview,
  CameraRole,
  CameraSource,
  CameraStatus,
  InitialSnapshot,
  MonitorStatus,
  Operation,
  RecordingResult,
  SourceDraft,
  UploadSnapshot,
  WorkbenchStatus,
} from "../types";

export function emptyMonitorStatus(): MonitorStatus {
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

export function emptyCameraStatus(channelId: string, role: CameraRole): CameraStatus {
  return {
    channelId,
    role,
    state: "idle",
    deviceName: null,
    width: null,
    height: null,
    fps: null,
    capturedFrames: 0,
    encodedFrames: 0,
    droppedFrames: 0,
    disconnected: false,
    outputPath: null,
    recordingStartedAtMs: null,
    lastError: null,
    monitor: emptyMonitorStatus(),
  };
}

function emptyUploadSnapshot(): UploadSnapshot {
  return {
    enabled: false,
    uploaded: 0,
    failed: 0,
    skipped: 0,
    dropped: 0,
    pending: 0,
    dead: 0,
    dbFailures: 0,
    lastUploadAt: null,
    lastError: null,
    lastResponseStatus: null,
    tips: [],
    tipStatus: null,
  };
}

export function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** 网络流地址：RTSP(S)、RTMP 全家、HTTP(S)（HLS 与 HTTP-FLV），与后端 STREAM_SCHEMES 一致。 */
export function validStreamUrl(url: string): boolean {
  return /^(?:rtsps?|rtmps?|rtmpe|rtmpt|rtmpte|rtmpts|https?):\/\/\S+$/i.test(url.trim());
}

/** 传输层选项只对 RTSP(S) 生效，用它决定前端是否展示传输选择。 */
export function isRtspUrl(url: string): boolean {
  return /^rtsps?:\/\//i.test(url.trim());
}

/** RTSPS 是 TLS over TCP，没有 UDP 形态，用它禁用 UDP 选项。 */
export function isRtspsUrl(url: string): boolean {
  return /^rtsps:\/\//i.test(url.trim());
}

export function normalizeStreamUrl(url: string): string {
  return url.trim().replace(/^([a-z][a-z0-9]*)(:\/\/)/i, (_, scheme: string, sep: string) => scheme.toLowerCase() + sep);
}

/** 与后端 OpenCameraRequest::validate 保持同一约束。 */
export function validateSourceDraft(draft: SourceDraft): string {
  if (!Number.isInteger(draft.fps) || draft.fps < 1 || draft.fps > 120) {
    return "帧率必须是 1–120 的整数。";
  }
  if (draft.mode === "rtsp") {
    return validStreamUrl(draft.rtspUrl)
      ? ""
      : "请填写有效的流地址（rtsp://、rtmp://、http:// 等开头，且不含空格）。";
  }
  if (!Number.isInteger(draft.deviceIndex) || draft.deviceIndex < 0) return "请先选择摄像头设备。";
  if (
    !Number.isInteger(draft.width) ||
    !Number.isInteger(draft.height) ||
    draft.width < 16 ||
    draft.width > 7680 ||
    draft.height < 16 ||
    draft.height > 4320
  ) {
    return "宽度须在 16–7680、高度须在 16–4320 之间，且都是整数。";
  }
  if (draft.width % 2 !== 0 || draft.height % 2 !== 0) {
    return "H.264/yuv420p 要求宽和高都是偶数。";
  }
  return "";
}

function createChannel(
  channelId: string,
  role: CameraRole,
  recorderIndex: number,
  snapshot: InitialSnapshot | undefined,
  devices: Ref<CameraDevice[]>,
  disposed: Ref<boolean>,
  recordingNow: Ref<number>,
  markMutation: () => void,
) {
  const cameras = snapshot?.cameras ?? [];
  const preferredDevice = role === "monitor" ? cameras[0] : (cameras[recorderIndex + 1] ?? cameras[recorderIndex] ?? cameras[0]);
  const draft = reactive<SourceDraft>({
    mode: "device",
    deviceIndex: preferredDevice?.index ?? -1,
    formatIndex: -1,
    width: role === "monitor" ? 1280 : 1920,
    height: role === "monitor" ? 720 : 1080,
    fps: 30,
    rtspUrl: snapshot?.config.rtspUrls[channelId] ?? "",
    rtspTransport: snapshot?.config.rtspTransports[channelId] ?? "tcp",
  });
  const status = ref<CameraStatus>(emptyCameraStatus(channelId, role));
  const previewStreamUrl = ref("");
  const previewUrl = ref("");
  const previewCapturedAtMs = ref<number | null>(null);
  const detections = ref<BarcodeDetection[]>([]);
  const activeSource = ref<CameraSource | null>(null);
  const recordingResult = ref<RecordingResult | null>(null);
  const errorMessage = ref("");
  const operation = ref<Operation>("");
  const openingPath = ref(false);

  const selectedDevice = computed(() =>
    devices.value.find((device) => device.index === draft.deviceIndex),
  );
  const formats = computed(() => selectedDevice.value?.formats ?? []);
  const cameraOpen = computed(
    () => status.value.state !== "idle" && status.value.deviceName != null,
  );
  const disconnected = computed(() => status.value.disconnected);
  const busy = computed(() => operation.value !== "");
  const rtspUrlValid = computed(() => validStreamUrl(draft.rtspUrl));
  const canOpen = computed(() => validateSourceDraft(draft) === "");
  const isRecording = computed(
    () => status.value.state === "recording" || status.value.state === "stopping",
  );
  const deviceName = computed(
    () => status.value.deviceName ?? selectedDevice.value?.name ?? "",
  );
  const frameText = computed(() => String(status.value.capturedFrames).padStart(6, "0"));
  const formatLabel = computed(
    () => `${status.value.width ?? draft.width}×${status.value.height ?? draft.height} · ${status.value.fps ?? draft.fps} FPS`,
  );
  const previewTimestamp = computed(() => {
    if (previewCapturedAtMs.value == null) return "—";
    const date = new Date(previewCapturedAtMs.value);
    return `${date.toLocaleTimeString("zh-CN", { hour12: false })}.${String(date.getMilliseconds()).padStart(3, "0")}`;
  });
  const recordingClockText = computed(() => {
    let durationMs = recordingResult.value?.durationMs ?? 0;
    if (isRecording.value && status.value.recordingStartedAtMs != null) {
      durationMs = Math.max(0, recordingNow.value - status.value.recordingStartedAtMs);
    }
    const totalSeconds = Math.floor(durationMs / 1000);
    return [
      Math.floor(totalSeconds / 3600),
      Math.floor(totalSeconds / 60) % 60,
      totalSeconds % 60,
    ]
      .map((value) => String(value).padStart(2, "0"))
      .join(":");
  });
  const navText = computed(() => {
    const label = channelId.toUpperCase();
    if (operation.value === "open") return `${label} 打开中…`;
    if (operation.value === "restart") return `${label} 重连中…`;
    if (operation.value === "close") return `${label} 关闭中…`;
    if (operation.value === "start") return `${label} 开始中…`;
    if (operation.value === "stop") return `${label} 收尾中…`;
    if (operation.value === "monitor-start") return `${label} 启动中…`;
    if (operation.value === "monitor-stop") return `${label} 停止中…`;
    if (status.value.state === "idle") return `${label} 已关闭`;
    if (status.value.disconnected) return `${label} 连接中断`;
    if (status.value.state === "error") return `${label} 异常`;
    if (status.value.state === "stopping") return `${label} 收尾中…`;
    if (status.value.state === "recording") return `${label} 录制中`;
    if (role === "monitor" && status.value.monitor.running) return `${label} 监听中`;
    return `${label} 已开启`;
  });

  function clearError() {
    errorMessage.value = "";
  }

  async function ensurePreviewStreamUrl(): Promise<string> {
    if (!previewStreamUrl.value) {
      previewStreamUrl.value = await invoke<string>("get_preview_stream_url", { channelId });
    }
    return previewStreamUrl.value;
  }

  function syncPreviewUrl() {
    if (!cameraOpen.value) {
      previewUrl.value = "";
      previewCapturedAtMs.value = null;
      activeSource.value = null;
      detections.value = [];
    } else if (!previewUrl.value && previewStreamUrl.value) {
      // WebView 刷新只重建前端，后端会话仍在运行。
      previewUrl.value = `${previewStreamUrl.value}?t=${Date.now()}`;
    }
  }

  async function openCamera() {
    if (busy.value || cameraOpen.value) return;
    const validation = validateSourceDraft(draft);
    if (validation) {
      errorMessage.value = validation;
      return;
    }
    if (draft.mode === "device" && !selectedDevice.value) {
      errorMessage.value = "所选设备已不在设备列表中，请刷新后重新选择。";
      return;
    }
    const source: CameraSource =
      draft.mode === "rtsp"
        ? { kind: "rtsp", url: normalizeStreamUrl(draft.rtspUrl) }
        : { kind: "device", index: draft.deviceIndex };
    operation.value = "open";
    markMutation();
    clearError();
    previewUrl.value = "";
    previewCapturedAtMs.value = null;
    detections.value = [];
    if (role === "recorder") recordingResult.value = null;
    try {
      if (source.kind === "rtsp") {
        await invoke<void>("save_rtsp_url", {
          channelId,
          url: source.url,
          transport: draft.rtspTransport,
        });
      }
      const streamUrl = await ensurePreviewStreamUrl();
      const current = await invoke<CameraStatus>("open_camera", {
        channelId,
        request: {
          source,
          width: draft.width,
          height: draft.height,
          fps: draft.fps,
          rtspTransport: draft.rtspTransport,
        },
      });
      if (disposed.value) return;
      status.value = current;
      activeSource.value = source;
      previewUrl.value = `${streamUrl}?t=${Date.now()}`;
      if (current.width) draft.width = current.width;
      if (current.height) draft.height = current.height;
      if (current.fps) draft.fps = current.fps;
    } catch (error) {
      if (!disposed.value) errorMessage.value = `${channelId.toUpperCase()} 打开失败：${errorText(error)}`;
    } finally {
      markMutation();
      operation.value = "";
    }
  }

  async function restartCamera() {
    if (busy.value || !cameraOpen.value) return;
    operation.value = "restart";
    markMutation();
    clearError();
    previewUrl.value = "";
    previewCapturedAtMs.value = null;
    detections.value = [];
    let finalizeError = "";
    try {
      const streamUrl = await ensurePreviewStreamUrl();
      // 手动重连会销毁旧会话；先取回录像结果，避免已保存文件信息丢失。
      if (role === "recorder" && status.value.state === "recording") {
        try {
          recordingResult.value = await invoke<RecordingResult>("stop_recording", { channelId });
        } catch (error) {
          finalizeError = errorText(error);
        }
      }
      const current = await invoke<CameraStatus>("restart_camera", { channelId });
      if (disposed.value) return;
      status.value = current;
      previewUrl.value = `${streamUrl}?t=${Date.now()}`;
      if (current.width) draft.width = current.width;
      if (current.height) draft.height = current.height;
      if (current.fps) draft.fps = current.fps;
      if (finalizeError) {
        errorMessage.value = `${channelId.toUpperCase()} 已重连，但重连前录像收尾异常：${finalizeError}`;
      }
    } catch (error) {
      if (!disposed.value) {
        const prefix = finalizeError ? `录像收尾异常：${finalizeError}；` : "";
        errorMessage.value = `${channelId.toUpperCase()} 重连失败：${prefix}${errorText(error)}`;
      }
    } finally {
      markMutation();
      operation.value = "";
    }
  }

  async function closeCamera() {
    if (busy.value || !cameraOpen.value) return;
    operation.value = "close";
    markMutation();
    clearError();
    let failure = "";
    try {
      // 先取回录像结果再关闭，保证“直接关闭录制中 B”也能显示真实保存信息。
      if (role === "recorder" && status.value.state === "recording") {
        try {
          recordingResult.value = await invoke<RecordingResult>("stop_recording", { channelId });
        } catch (error) {
          failure = errorText(error);
        }
      }
      try {
        await invoke<void>("close_camera", { channelId });
      } catch (error) {
        failure = errorText(error);
      }
      if (disposed.value) return;
      previewUrl.value = "";
      previewCapturedAtMs.value = null;
      detections.value = [];
      activeSource.value = null;
      status.value = emptyCameraStatus(channelId, role);
      if (failure) errorMessage.value = `${channelId.toUpperCase()} 关闭异常：${failure}`;
    } finally {
      markMutation();
      operation.value = "";
    }
  }

  async function startRecording() {
    if (
      role !== "recorder" ||
      busy.value ||
      !cameraOpen.value ||
      status.value.state !== "capturing"
    ) {
      return;
    }
    operation.value = "start";
    markMutation();
    clearError();
    recordingResult.value = null;
    try {
      const result = await invoke<RecordingResult>("start_recording", { channelId });
      if (disposed.value) return;
      status.value = {
        ...status.value,
        state: "recording",
        outputPath: result.path,
        recordingStartedAtMs: Date.now(),
      };
      recordingNow.value = Date.now();
    } catch (error) {
      if (!disposed.value) errorMessage.value = `${channelId.toUpperCase()} 开始录制失败：${errorText(error)}`;
    } finally {
      markMutation();
      operation.value = "";
    }
  }

  async function stopRecording() {
    if (role !== "recorder" || busy.value || status.value.state !== "recording") return;
    operation.value = "stop";
    markMutation();
    clearError();
    status.value.state = "stopping";
    try {
      const result = await invoke<RecordingResult>("stop_recording", { channelId });
      if (disposed.value) return;
      recordingResult.value = result;
      status.value = {
        ...status.value,
        state: "capturing",
        recordingStartedAtMs: null,
      };
    } catch (error) {
      if (!disposed.value) {
        errorMessage.value = `${channelId.toUpperCase()} 停止录制失败：${errorText(error)}`;
        status.value.state = "recording";
      }
    } finally {
      markMutation();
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
      if (!disposed.value) errorMessage.value = `${channelId.toUpperCase()} 打开录制目录失败：${errorText(error)}`;
    } finally {
      openingPath.value = false;
    }
  }

  return {
    channelId,
    role,
    draft,
    status,
    cameraOpen,
    disconnected,
    busy,
    operation,
    disposed,
    errorMessage,
    previewStreamUrl,
    previewUrl,
    previewCapturedAtMs,
    detections,
    activeSource,
    recordingResult,
    openingPath,
    selectedDevice,
    devices,
    formats,
    rtspUrlValid,
    canOpen,
    isRecording,
    deviceName,
    frameText,
    formatLabel,
    previewTimestamp,
    recordingClockText,
    navText,
    clearError,
    markMutation,
    ensurePreviewStreamUrl,
    syncPreviewUrl,
    openCamera,
    restartCamera,
    closeCamera,
    startRecording,
    stopRecording,
    openRecording,
  };
}

export type CameraChannelContext = ReturnType<typeof createChannel>;
/** 兼容其他 composable 的语义命名；不再是全局单摄像头。 */
export type CameraContext = CameraChannelContext;

export function useWorkbench(snapshot?: InitialSnapshot) {
  const devices = ref<CameraDevice[]>(snapshot?.cameras ?? []);
  const disposed = ref(false);
  const recordingNow = ref(Date.now());
  const refreshing = ref(false);
  const uiError = ref("");
  const upload = ref<UploadSnapshot>(emptyUploadSnapshot());
  let stateRevision = 0;
  const markMutation = () => {
    stateRevision += 1;
  };
  const a = createChannel("a", "monitor", 0, snapshot, devices, disposed, recordingNow, markMutation);
  const recorderIds = snapshot?.config.recorderIds ?? ["b"];
  const recorders = shallowRef<CameraChannelContext[]>(
    recorderIds.map((channelId, index) =>
      createChannel(channelId, "recorder", index, snapshot, devices, disposed, recordingNow, markMutation),
    ),
  );
  const channels = computed(() => [a, ...recorders.value]);
  const addingRecorder = ref(false);

  let statusTimer: number | undefined;
  let clockTimer: number | undefined;
  let statusRequestInFlight = false;
  let previewUnlisten: UnlistenFn | null = null;
  let connectionUnlisten: UnlistenFn | null = null;
  let detectionsUnlisten: UnlistenFn | null = null;

  async function refreshDevices() {
    if (refreshing.value) return;
    refreshing.value = true;
    uiError.value = "";
    try {
      const list = await invoke<CameraDevice[]>("list_cameras");
      if (disposed.value) return;
      devices.value = list;
      for (const channel of channels.value) {
        if (!list.some((device) => device.index === channel.draft.deviceIndex)) {
          channel.draft.deviceIndex = list[0]?.index ?? -1;
          channel.draft.formatIndex = -1;
        }
      }
    } catch (error) {
      if (!disposed.value) uiError.value = `获取设备失败：${errorText(error)}`;
    } finally {
      refreshing.value = false;
    }
  }

  async function applySource(channelId: string, next: SourceDraft) {
    const validation = validateSourceDraft(next);
    if (validation) throw new Error(validation);
    const channel = channels.value.find((item) => item.channelId === channelId);
    if (!channel) throw new Error(`通道 ${channelId} 不存在。`);
    if (next.mode === "device" && !devices.value.some((device) => device.index === next.deviceIndex)) {
      throw new Error("所选设备已不在设备列表中，请刷新后重新选择。");
    }
    const normalized = { ...next, rtspUrl: normalizeStreamUrl(next.rtspUrl) };
    if (normalized.mode === "rtsp") {
      await invoke<void>("save_rtsp_url", {
        channelId,
        url: normalized.rtspUrl,
        transport: normalized.rtspTransport,
      });
    }
    if (!disposed.value) Object.assign(channel.draft, normalized);
  }

  function prepareChannel(channel: CameraChannelContext) {
    void channel.ensurePreviewStreamUrl().then(() => channel.syncPreviewUrl()).catch((error) => {
      if (!disposed.value) channel.errorMessage.value = `获取预览地址失败：${errorText(error)}`;
    });
  }

  function localRecorderId(): string {
    let sequence = 2;
    let candidate = "b";
    while (channels.value.some((channel) => channel.channelId === candidate)) {
      sequence += 1;
      candidate = sequence <= 26
        ? String.fromCharCode(96 + sequence)
        : `recorder-${sequence}`;
    }
    return candidate;
  }

  async function addRecorder(): Promise<string> {
    if (addingRecorder.value) return "";
    addingRecorder.value = true;
    uiError.value = "";
    markMutation();
    try {
      const channelId = isTauri()
        ? await invoke<string>("add_recorder")
        : localRecorderId();
      if (disposed.value) return "";
      const channel = createChannel(
        channelId,
        "recorder",
        recorders.value.length,
        snapshot,
        devices,
        disposed,
        recordingNow,
        markMutation,
      );
      recorders.value = [...recorders.value, channel];
      if (isTauri()) prepareChannel(channel);
      return channelId;
    } catch (error) {
      if (!disposed.value) uiError.value = `添加录制源失败：${errorText(error)}`;
      throw error;
    } finally {
      addingRecorder.value = false;
      markMutation();
    }
  }

  async function removeRecorder(channelId: string) {
    const channel = recorders.value.find((item) => item.channelId === channelId);
    if (!channel) return;
    uiError.value = "";
    markMutation();
    try {
      if (isTauri()) await invoke<void>("remove_recorder", { channelId });
      if (!disposed.value) {
        recorders.value = recorders.value.filter((item) => item.channelId !== channelId);
      }
    } catch (error) {
      if (!disposed.value) uiError.value = `移除录制源 ${channelId.toUpperCase()} 失败：${errorText(error)}`;
      throw error;
    } finally {
      markMutation();
      if (isTauri()) await pollStatus();
    }
  }

  async function pollStatus() {
    if (statusRequestInFlight || disposed.value) return;
    statusRequestInFlight = true;
    const requestRevision = stateRevision;
    try {
      const current = await invoke<WorkbenchStatus>("get_workbench_status");
      if (disposed.value || requestRevision !== stateRevision) return;
      if (uiError.value.startsWith("获取状态失败：")) uiError.value = "";
      upload.value = current.upload;
      for (const next of current.channels) {
        const channel = channels.value.find((item) => item.channelId === next.channelId);
        // 命令进行中的乐观状态由命令返回值收敛，避免旧轮询把它覆盖回去。
        if (!channel || channel.busy.value) continue;
        channel.status.value = next;
        channel.syncPreviewUrl();
        if (next.state === "idle" || !next.monitor.running) channel.detections.value = [];
      }
    } catch (error) {
      if (!disposed.value) uiError.value = `获取状态失败：${errorText(error)}`;
    } finally {
      statusRequestInFlight = false;
    }
  }

  async function setupListeners() {
    try {
      const unlistenPreview = await listen<CameraPreview>("camera-preview", (event) => {
        const channel = channels.value.find((item) => item.channelId === event.payload.channelId);
        if (!disposed.value && channel) {
          channel.previewCapturedAtMs.value = event.payload.capturedAtMs;
        }
      });
      if (disposed.value) unlistenPreview();
      else previewUnlisten = unlistenPreview;

      const unlistenConnection = await listen<CameraConnection>("camera-connection", (event) => {
        const channel = channels.value.find((item) => item.channelId === event.payload.channelId);
        if (disposed.value || !channel) return;
        // 让事件之前发出、之后返回的旧轮询整批失效，不能覆盖即时连接状态。
        markMutation();
        const disconnected = event.payload.disconnected;
        channel.status.value = {
          ...channel.status.value,
          disconnected,
          lastError: event.payload.lastError ?? null,
        };
        if (disconnected) {
          channel.previewCapturedAtMs.value = null;
          channel.detections.value = [];
          return;
        }
        // 首张恢复帧已到达：立即重建 MJPEG 请求，不等待下一次状态轮询。
        void channel.ensurePreviewStreamUrl().then((streamUrl) => {
          if (!disposed.value && channel.cameraOpen.value && !channel.status.value.disconnected) {
            channel.previewUrl.value = `${streamUrl}?t=${Date.now()}`;
          }
        }).catch((error) => {
          if (!disposed.value) channel.errorMessage.value = `恢复预览失败：${errorText(error)}`;
        });
      });
      if (disposed.value) unlistenConnection();
      else connectionUnlisten = unlistenConnection;

      const unlistenDetections = await listen<BarcodeDetection[]>(
        "camera-detections",
        (event) => {
          if (!disposed.value) a.detections.value = event.payload;
        },
      );
      if (disposed.value) unlistenDetections();
      else detectionsUnlisten = unlistenDetections;
    } catch {
      // 浏览器无 Tauri 事件总线；真实桌面环境的后端错误仍由轮询暴露。
    }
  }

  onMounted(() => {
    // 浏览器只做空状态和交互预览，不把“无 Tauri 后端”误报为设备故障。
    if (!isTauri()) return;
    void setupListeners();
    for (const channel of channels.value) {
      prepareChannel(channel);
    }
    if (devices.value.length === 0) void refreshDevices();
    void pollStatus();
    statusTimer = window.setInterval(() => void pollStatus(), 1000);
    clockTimer = window.setInterval(() => {
      recordingNow.value = Date.now();
    }, 500);
  });

  onBeforeUnmount(() => {
    disposed.value = true;
    if (statusTimer !== undefined) window.clearInterval(statusTimer);
    if (clockTimer !== undefined) window.clearInterval(clockTimer);
    previewUnlisten?.();
    connectionUnlisten?.();
    detectionsUnlisten?.();
    previewUnlisten = null;
    connectionUnlisten = null;
    detectionsUnlisten = null;
  });

  return {
    a,
    recorders,
    channels,
    devices,
    upload,
    uiError,
    refreshing,
    addingRecorder,
    disposed,
    refreshDevices,
    applySource,
    addRecorder,
    removeRecorder,
  };
}

/** 保留旧函数名作为迁移入口，实际返回单监听源与多录制源工作台。 */
export const useCamera = useWorkbench;
export type WorkbenchContext = ReturnType<typeof useWorkbench>;
