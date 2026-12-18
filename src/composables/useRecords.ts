import { ref, watch } from "vue";
import type { DetectionRecord } from "../types";
import type { CameraContext } from "./useCamera";

/** 同一条码的去重窗口（与后端 Track 去重节奏一致），避免每帧都进记录。 */
const DEDUPE_MS = 3000;
/** 会话内最多保留的记录条数。 */
const MAX_RECORDS = 100;

/**
 * 检测记录：从 camera-detections 事件流累积（最新在前），仅供记录抽屉展示。
 * 成功条目按条码内容去重；解码失败按时间节流（连续模糊帧只记一次）。
 */
export function useRecords(camera: CameraContext) {
  const records = ref<DetectionRecord[]>([]);
  let nextId = 1;
  const recentText = new Map<string, number>();
  let lastFailAt = 0;

  function push(entry: Omit<DetectionRecord, "id" | "time">) {
    records.value.unshift({
      id: nextId++,
      time: new Date().toLocaleTimeString("zh-CN", { hour12: false }),
      ...entry,
    });
    if (records.value.length > MAX_RECORDS) records.value.length = MAX_RECORDS;
  }

  watch(camera.detections, (detections) => {
    const now = Date.now();
    for (const [text, timestamp] of recentText) {
      if (now - timestamp >= DEDUPE_MS) recentText.delete(text);
    }
    for (const det of detections) {
      // duplicate/stale 是跟踪保留帧，不产生新记录。
      if (det.duplicate || det.stale) continue;
      if (det.text) {
        const last = recentText.get(det.text) ?? 0;
        if (now - last < DEDUPE_MS) continue;
        recentText.set(det.text, now);
        push({ text: det.text, format: det.format ?? det.className, confidence: det.confidence, ok: true });
      } else if (det.decodeError) {
        if (now - lastFailAt < DEDUPE_MS) continue;
        lastFailAt = now;
        push({ text: null, format: det.format ?? det.className, confidence: det.confidence, ok: false, error: det.decodeError });
      }
    }
  });

  return { records };
}

export type RecordsContext = ReturnType<typeof useRecords>;
