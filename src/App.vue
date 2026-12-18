<script setup lang="ts">
import { onBeforeUnmount, onMounted, provide, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import AppHeader from "./components/AppHeader.vue";
import InitOverlay from "./components/InitOverlay.vue";
import MainView from "./components/MainView.vue";
import { SESSION_STATUS_KEY } from "./types";
import type { InitProgress, InitialSnapshot, OverlayName, SessionStatus } from "./types";

// 单窗口初始化门控：应用挂载即跑四步自检（init-progress 事件驱动副标题），
// 成功后取快照并挂载主界面；浏览器预览没有 Tauri 命令，直接放行。
// 顶栏会话状态由 MainView 通过 inject 回写，init 期间显示"正在初始化…"。
const phase = ref<"boot" | "ready" | "error">("boot");
const initSub = ref("环境与依赖自检");
const initError = ref("");
const snapshot = ref<InitialSnapshot | null>(null);
const overlay = ref<OverlayName>("");
const sessionStatus = ref<SessionStatus>({ bootText: "正在初始化…", channels: [] });
provide(SESSION_STATUS_KEY, sessionStatus);

let progressUnlisten: UnlistenFn | null = null;

async function runInit() {
  phase.value = "boot";
  initError.value = "";
  sessionStatus.value = { bootText: "正在初始化…", channels: [] };
  try {
    const already = await invoke<boolean>("is_initialized").catch(() => null);
    if (already === null) {
      // 浏览器预览：没有后端，直接进主界面（各 composable 用默认值）。
      phase.value = "ready";
      return;
    }
    if (!already) await invoke("initialize");
    snapshot.value = await invoke<InitialSnapshot>("get_initial_snapshot");
    await invoke("finish_initialization");
    phase.value = "ready";
  } catch (error) {
    phase.value = "error";
    initError.value = error instanceof Error ? error.message : String(error);
  }
}

// 跳过检查：只解除后端门闩并尽力取快照，界面照常进入。
async function skipInit() {
  try {
    await invoke("finish_initialization");
    snapshot.value = await invoke<InitialSnapshot>("get_initial_snapshot");
  } catch {
    snapshot.value = null;
  }
  phase.value = "ready";
}

onMounted(async () => {
  try {
    progressUnlisten = await listen<InitProgress>("init-progress", (event) => {
      initSub.value = event.payload.label;
    });
  } catch {
    // 浏览器预览没有事件总线，忽略。
  }
  void runInit();
});

onBeforeUnmount(() => {
  progressUnlisten?.();
  progressUnlisten = null;
});
</script>

<template>
  <div class="app-shell">
    <AppHeader
      :booting="phase !== 'ready'"
      :status="sessionStatus"
      @open-overlay="overlay = $event"
    />
    <InitOverlay
      v-if="phase !== 'ready'"
      :sub="initSub"
      :error="phase === 'error' ? initError : ''"
      @retry="runInit"
      @skip="skipInit"
    />
    <MainView v-else v-model:overlay="overlay" :snapshot="snapshot" />
  </div>
</template>
