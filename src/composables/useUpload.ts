import { computed, ref, watch } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { AppConfig, DeviceAuthInfo } from "../types";
import { errorText, type WorkbenchContext } from "./useCamera";

/** 全局上传链路：保存值与弹窗草稿分离，未保存输入不会显示为已配置。 */
export function useUpload(workbench: WorkbenchContext, initialUrl: string) {
  const { upload, disposed } = workbench;
  const savedUrl = ref(initialUrl);
  const uploadUrl = ref(initialUrl);
  const saving = ref(false);
  const savedAt = ref(0);
  const saveError = ref("");
  const configured = computed(() => upload.value.enabled || savedUrl.value.trim() !== "");
  const dirty = computed(() => uploadUrl.value.trim() !== savedUrl.value.trim());

  watch(uploadUrl, () => {
    savedAt.value = 0;
  });

  function resetDraft() {
    uploadUrl.value = savedUrl.value;
    savedAt.value = 0;
    saveError.value = "";
  }

  async function saveUploadUrl() {
    if (saving.value) return;
    saving.value = true;
    saveError.value = "";
    try {
      const config = await invoke<AppConfig>("save_upload_url", {
        url: uploadUrl.value.trim(),
      });
      if (disposed.value) return;
      savedUrl.value = config.uploadUrl;
      uploadUrl.value = config.uploadUrl;
      upload.value.enabled = config.uploadUrl !== "";
      savedAt.value = Date.now();
    } catch (error) {
      if (!disposed.value) saveError.value = `保存上传地址失败：${errorText(error)}`;
    } finally {
      saving.value = false;
    }
  }

  const deviceAuth = ref<DeviceAuthInfo | null>(null);
  const authError = ref("");
  const copied = ref(false);
  let copiedTimer: ReturnType<typeof setTimeout> | undefined;

  async function loadDeviceAuth() {
    try {
      deviceAuth.value = await invoke<DeviceAuthInfo>("get_device_auth_info");
      authError.value = "";
    } catch (error) {
      if (!disposed.value) authError.value = `读取机器码失败：${errorText(error)}`;
    }
  }

  async function copyDeviceCode() {
    const code = deviceAuth.value?.deviceCode;
    if (!code) return;
    try {
      if (navigator.clipboard?.writeText) {
        await navigator.clipboard.writeText(code);
      } else {
        const area = document.createElement("textarea");
        area.value = code;
        area.style.position = "fixed";
        area.style.opacity = "0";
        document.body.appendChild(area);
        area.select();
        document.execCommand("copy");
        area.remove();
      }
      copied.value = true;
      clearTimeout(copiedTimer);
      copiedTimer = setTimeout(() => { copied.value = false; }, 1600);
    } catch (error) {
      if (!disposed.value) authError.value = `复制机器码失败：${errorText(error)}`;
    }
  }

  const dismissedSignature = ref("");
  const tipSignature = computed(
    () => `${upload.value.tipStatus ?? ""}|${upload.value.tips.join("\n")}`,
  );
  const tips = computed(() => upload.value.tips);
  const tipStatus = computed(() => upload.value.tipStatus ?? "success");
  const tipsVisible = computed(
    () => tips.value.length > 0 && tipSignature.value !== dismissedSignature.value,
  );
  function dismissTips() {
    dismissedSignature.value = tipSignature.value;
  }

  return {
    uploadUrl,
    saving,
    savedAt,
    saveError,
    dirty,
    upload,
    configured,
    resetDraft,
    saveUploadUrl,
    deviceAuth,
    authError,
    copied,
    loadDeviceAuth,
    copyDeviceCode,
    tips,
    tipStatus,
    tipsVisible,
    dismissTips,
  };
}

export type UploadContext = ReturnType<typeof useUpload>;
