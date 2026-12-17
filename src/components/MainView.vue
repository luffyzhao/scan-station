<script setup lang="ts">
import { computed, inject, onBeforeUnmount, onMounted, watch, watchEffect } from "vue";
import { invoke } from "@tauri-apps/api/core";
import CameraStage from "./CameraStage.vue";
import SourceModal from "./SourceModal.vue";
import UploadModal from "./UploadModal.vue";
import RecordsDrawer from "./RecordsDrawer.vue";
import { useCamera } from "../composables/useCamera";
import { useMonitor } from "../composables/useMonitor";
import { useUpload } from "../composables/useUpload";
import { useRecords } from "../composables/useRecords";
import { SESSION_STATUS_KEY } from "../types";
import type { InitialSnapshot, OverlayName } from "../types";

// 工作区组合根：状态全部来自 composable，模板只做组件组装。
// 初始化完成后才挂载，因此自检枚举过的设备与配置可直接从快照注入。
const props = defineProps<{ snapshot: InitialSnapshot | null }>();
const overlay = defineModel<OverlayName>("overlay", { required: true });

const camera = useCamera(props.snapshot ?? undefined);
// 监听参数（模型路径/置信度/IoU）只认 config.json，由后端在启动时读取，前端不传参。
const monitor = useMonitor(camera);
// 上传地址：前端唯一可回写的上传字段（保存按钮显式回写，与 rtspUrl 的防抖自动回写不同）。
const upload = useUpload(camera, props.snapshot?.config.uploadUrl ?? "");
// 检测记录：前端从检测事件流累积（3s 去重），仅供抽屉展示。
const records = useRecords(camera);

// 回写顶栏会话状态：摄像头状态 + 监听运行标记。
const sessionStatus = inject(SESSION_STATUS_KEY);
watchEffect(() => {
  if (!sessionStatus) return;
  const parts = [camera.statusText.value];
  if (monitor.monitorRunning.value) parts.push("监听运行中");
  sessionStatus.value = { text: parts.join(" · "), cls: camera.statusClass.value };
});

// 告警 toast：操作错误 > 设备错误 > 监听错误，浮于预览顶部，不推动布局。
const alertText = computed(
  () =>
    camera.errorMessage.value ||
    camera.status.value?.lastError ||
    camera.status.value?.monitor.lastError ||
    "",
);

// RTSP 地址是前端回写 config.json 的字段之一；300ms 防抖，避免逐字触发磁盘写入。
let configSaveTimer: number | undefined;
watch(camera.rtspUrl, () => {
  window.clearTimeout(configSaveTimer);
  configSaveTimer = window.setTimeout(() => {
    void invoke("save_rtsp_url", { url: camera.rtspUrl.value }).catch(() => undefined);
  }, 300);
});

// Esc 关闭任意覆盖层。
function onKeydown(event: KeyboardEvent) {
  if (event.key === "Escape" && overlay.value) overlay.value = "";
}
onMounted(() => window.addEventListener("keydown", onKeydown));
onBeforeUnmount(() => window.removeEventListener("keydown", onKeydown));
</script>

<template>
  <CameraStage
    :camera="camera"
    :monitor="monitor"
    :upload="upload"
    :alert-text="alertText"
    @dismiss-alert="camera.clearError"
  />
  <SourceModal :open="overlay === 'source'" :camera="camera" @close="overlay = ''" />
  <UploadModal :open="overlay === 'upload'" :upload="upload" @close="overlay = ''" />
  <RecordsDrawer
    :open="overlay === 'records'"
    :records="records.records.value"
    :upload="upload.upload.value"
    @close="overlay = ''"
  />
</template>
