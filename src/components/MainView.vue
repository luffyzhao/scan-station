<script setup lang="ts">
import { computed, inject, ref, watch, watchEffect } from "vue";
import CameraStage from "./CameraStage.vue";
import SourceModal from "./SourceModal.vue";
import UploadModal from "./UploadModal.vue";
import RecordsDrawer from "./RecordsDrawer.vue";
import { useWorkbench } from "../composables/useCamera";
import { useMonitor } from "../composables/useMonitor";
import { useUpload } from "../composables/useUpload";
import { useRecords } from "../composables/useRecords";
import { SESSION_STATUS_KEY } from "../types";
import type { InitialSnapshot, OverlayName } from "../types";

const props = defineProps<{ snapshot: InitialSnapshot | null }>();
const overlay = defineModel<OverlayName>("overlay", { required: true });

const workbench = useWorkbench(props.snapshot ?? undefined);
const monitor = useMonitor(workbench.a);
const upload = useUpload(workbench, props.snapshot?.config.uploadUrl ?? "");
const records = useRecords(workbench.a);

const sessionStatus = inject(SESSION_STATUS_KEY);
watchEffect(() => {
  if (!sessionStatus) return;
  sessionStatus.value = {
    bootText: "",
    channels: workbench.channels.map((camera) => ({
      channelId: camera.channelId,
      role: camera.role,
      text: camera.navText.value,
      cls: camera.busy.value ? "busy" : camera.status.value.state,
      recording: camera.isRecording.value,
      clock: camera.recordingClockText.value,
    })),
  };
});

const dismissedAlertKey = ref("");
const alertCandidate = computed(() => {
  const candidates = [
    ["ui", workbench.uiError.value],
    ["a-operation", workbench.a.errorMessage.value],
    ["b-operation", workbench.b.errorMessage.value],
    ["a-device", workbench.a.status.value.lastError ?? ""],
    ["b-device", workbench.b.status.value.lastError ?? ""],
    ["a-monitor", workbench.a.status.value.monitor.lastError ?? ""],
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
    :b="workbench.b"
    :monitor="monitor"
    :upload="upload"
    :alert-text="alertText"
    @dismiss-alert="dismissedAlertKey = alertCandidate.key"
  />
  <SourceModal
    :open="overlay === 'source'"
    :workbench="workbench"
    @close="overlay = ''"
  />
  <UploadModal :open="overlay === 'upload'" :upload="upload" @close="overlay = ''" />
  <RecordsDrawer
    :open="overlay === 'records'"
    :records="records.records.value"
    :upload="upload.upload.value"
    @close="overlay = ''"
  />
</template>
