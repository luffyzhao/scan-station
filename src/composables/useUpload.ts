import { computed, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { AppConfig } from "../types";
import type { CameraContext } from "./useCamera";

/**
 * 条码上传：地址配置（前端唯一可回写的上传字段）+ 统计 + tips 展示。
 * Token、超时、退避等高级项只手改 config.json（重启生效），不进前端。
 */
export function useUpload(camera: CameraContext, initialUrl: string) {
  const { status, errorMessage, disposed } = camera;
  const uploadUrl = ref(initialUrl);
  const saving = ref(false);
  /** 保存成功提示的时间戳（>0 表示刚保存过）。 */
  const savedAt = ref(0);

  const upload = computed(() => status.value?.upload);
  const configured = computed(
    () => upload.value?.enabled ?? uploadUrl.value.trim() !== "",
  );

  async function saveUploadUrl() {
    if (saving.value) return;
    saving.value = true;
    try {
      const config = await invoke<AppConfig>("save_upload_url", {
        url: uploadUrl.value.trim(),
      });
      if (disposed.value) return;
      uploadUrl.value = config.uploadUrl;
      savedAt.value = Date.now();
      // 状态行里的 enabled 等下一轮轮询刷新（1s）。
      if (status.value?.upload) status.value.upload.enabled = config.uploadUrl !== "";
    } catch (error) {
      if (!disposed.value) {
        errorMessage.value = `保存上传地址失败：${error instanceof Error ? error.message : String(error)}`;
      }
    } finally {
      saving.value = false;
    }
  }

  // tips：整体覆盖上一次；手动关闭后记录签名，内容不变不弹回。
  const dismissedSignature = ref("");
  const tipSignature = computed(
    () => `${upload.value?.tipStatus ?? ""}|${(upload.value?.tips ?? []).join("\n")}`,
  );
  const tips = computed(() => upload.value?.tips ?? []);
  const tipStatus = computed(() => upload.value?.tipStatus ?? "success");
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
    upload,
    configured,
    saveUploadUrl,
    tips,
    tipStatus,
    tipsVisible,
    dismissTips,
  };
}

export type UploadContext = ReturnType<typeof useUpload>;
