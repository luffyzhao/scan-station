import { computed, onBeforeUnmount, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import type { ImageScanResult } from "../types";

/**
 * 图片扫码：上传静态图片，走后端 YOLO 全图检测 → ROI 解码的完整流程。
 * 模型参数与监听一致，由后端从 config.json 读取；识别区不适用（上传图整幅送检）。
 */
export function useImageScan() {
  const previewUrl = ref("");
  const fileName = ref("");
  const scanning = ref(false);
  const result = ref<ImageScanResult | null>(null);
  const errorMessage = ref("");
  /** 保留最近一次文件，改完 config.json 里的模型参数可直接重新解析。 */
  let lastFile: File | null = null;

  const detections = computed(() => result.value?.detections ?? []);
  const decodedCount = computed(
    () => detections.value.filter((detection) => detection.text).length,
  );
  const canRescan = computed(() => lastFile !== null && !scanning.value);

  async function run(file: File) {
    if (scanning.value) return;
    scanning.value = true;
    result.value = null;
    errorMessage.value = "";
    try {
      const bytes = new Uint8Array(await file.arrayBuffer());
      result.value = await invoke<ImageScanResult>("scan_image", {
        image: Array.from(bytes),
      });
    } catch (error) {
      errorMessage.value = error instanceof Error ? error.message : String(error);
    } finally {
      scanning.value = false;
    }
  }

  async function scanFile(file: File) {
    if (previewUrl.value) URL.revokeObjectURL(previewUrl.value);
    previewUrl.value = URL.createObjectURL(file);
    fileName.value = file.name;
    lastFile = file;
    await run(file);
  }

  async function rescan() {
    if (lastFile) await run(lastFile);
  }

  onBeforeUnmount(() => {
    if (previewUrl.value) URL.revokeObjectURL(previewUrl.value);
  });

  return {
    previewUrl,
    fileName,
    scanning,
    result,
    errorMessage,
    detections,
    decodedCount,
    canRescan,
    scanFile,
    rescan,
  };
}
