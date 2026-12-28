<script setup lang="ts">
import { computed, inject, ref, watch, watchEffect } from "vue";
import CameraStage from "./CameraStage.vue";
import SourceModal from "./SourceModal.vue";
import RecordersDrawer from "./RecordersDrawer.vue";
import UploadModal from "./UploadModal.vue";
import LogsDrawer from "./LogsDrawer.vue";
import { useWorkbench } from "../composables/useCamera";
import { useMonitor } from "../composables/useMonitor";
import { useUpload } from "../composables/useUpload";
import { SESSION_STATUS_KEY } from "../types";
import type { InitialSnapshot, OverlayName } from "../types";

const props = defineProps<{ snapshot: InitialSnapshot | null }>();
const overlay = defineModel<OverlayName>("overlay", { required: true });

const workbench = useWorkbench(props.snapshot ?? undefined);
const monitor = useMonitor(workbench.a);
const upload = useUpload(workbench, props.snapshot?.config.uploadUrl ?? "");

const sessionStatus = inject(SESSION_STATUS_KEY);
watchEffect(() => {
  if (!sessionStatus) return;
  const recorders = workbench.recorders.value;
  const active = recorders.filter((camera) => camera.isRecording.value);
  const disconnected = recorders.filter((camera) => camera.disconnected.value);
  const opened = recorders.filter((camera) => camera.cameraOpen.value);
  const busy = recorders.some((camera) => camera.busy.value);
  const hasError = recorders.some((camera) => camera.status.value.state === "error" || camera.disconnected.value);
  sessionStatus.value = {
    bootText: "",
    channels: [
      {
        channelId: workbench.a.channelId,
        role: workbench.a.role,
        text: workbench.a.navText.value,
        cls: workbench.a.busy.value ? "busy" : workbench.a.disconnected.value ? "error" : workbench.a.status.value.state,
        recording: false,
        clock: "",
      },
      {
        channelId: "recorders",
        role: "recorder",
        text: busy
          ? "录制源处理中…"
          : disconnected.length
            ? `${disconnected.length} 路连接中断`
            : active.length
            ? `${active.length} 路录制中`
            : opened.length
              ? `${opened.length} 路已开启`
              : recorders.length
                ? "录制源已关闭"
                : "未配置录制源",
        cls: busy ? "busy" : hasError ? "error" : active.length ? "recording" : opened.length ? "capturing" : "idle",
        recording: active.length > 0,
        clock: active[0]?.recordingClockText.value ?? "",
      },
    ],
  };
});

const dismissedAlertKey = ref("");
const alertCandidate = computed(() => {
  const recorderAlerts = workbench.recorders.value.flatMap((camera) => [
    [`${camera.channelId}-operation`, camera.errorMessage.value],
    [`${camera.channelId}-device`, camera.disconnected.value ? "" : (camera.status.value.lastError ?? "")],
  ] as const);
  const candidates = [
    ["ui", workbench.uiError.value],
    ["a-operation", workbench.a.errorMessage.value],
    ["a-device", workbench.a.disconnected.value ? "" : (workbench.a.status.value.lastError ?? "")],
    ["a-monitor", workbench.a.status.value.monitor.lastError ?? ""],
    ...recorderAlerts,
  ] as const;
  const found = candidates.find(([, text]) => text);
  return found ? { key: `${found[0]}:${found[1]}`, text: found[1] } : { key: "", text: "" };
});
const alertText = computed(() =>
  alertCandidate.value.key === dismissedAlertKey.value ? "" : alertCandidate.value.text,
);
watch(
  () => alertCandidate.value.key,
  (key) => {
    // 告警消失后，下一条相同文本仍是新的错误实例。
    if (!key) dismissedAlertKey.value = "";
  },
);
</script>

<template>
  <CameraStage
    :a="workbench.a"
    :monitor="monitor"
    :upload="upload"
    :alert-text="alertText"
    @dismiss-alert="dismissedAlertKey = alertCandidate.key"
    @open-source="overlay = 'source'"
  />
  <SourceModal
    :open="overlay === 'source'"
    :workbench="workbench"
    @close="overlay = ''"
  />
  <RecordersDrawer
    :open="overlay === 'recorders'"
    :workbench="workbench"
    @close="overlay = ''"
  />
  <UploadModal :open="overlay === 'upload'" :upload="upload" @close="overlay = ''" />
  <LogsDrawer :open="overlay === 'records'" @close="overlay = ''" />
</template>
