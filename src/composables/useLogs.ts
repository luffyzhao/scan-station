import { onBeforeUnmount, ref, watch, type Ref } from "vue";
import { invoke, isTauri } from "@tauri-apps/api/core";
import type { LogBatch, LogEntry } from "../types";
import { errorText } from "./useCamera";

const MAX_LOGS = 500;

/** 抽屉打开时增量拉取日志；关闭后停止轮询，保留当前页面缓存。 */
export function useLogs(open: Ref<boolean>) {
  const logs = ref<LogEntry[]>([]);
  const loading = ref(false);
  const error = ref("");
  let after = 0;
  let timer: number | undefined;

  async function refresh() {
    if (loading.value || !open.value || !isTauri()) return;
    loading.value = true;
    try {
      const batch = await invoke<LogBatch>("get_logs", { after });
      if (batch.reset) logs.value = [];
      if (batch.entries.length) {
        logs.value = [...batch.entries].reverse().concat(logs.value).slice(0, MAX_LOGS);
        after = batch.entries[batch.entries.length - 1].seq;
      }
      error.value = "";
    } catch (cause) {
      error.value = `获取日志失败：${errorText(cause)}`;
    } finally {
      loading.value = false;
    }
  }

  watch(
    open,
    (isOpen) => {
      if (timer !== undefined) window.clearInterval(timer);
      timer = undefined;
      if (!isOpen || !isTauri()) return;
      void refresh();
      timer = window.setInterval(() => void refresh(), 1000);
    },
    { immediate: true },
  );

  onBeforeUnmount(() => {
    if (timer !== undefined) window.clearInterval(timer);
  });

  return { logs, loading, error };
}
