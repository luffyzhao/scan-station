import { createApp } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { getCurrentWindow } from "@tauri-apps/api/window";
import App from "./App.vue";
import Splash from "./Splash.vue";
import type { InitialSnapshot } from "./types";
import "./style.css";

// 两个窗口共用同一份前端入口：splash 跑自检，main 等初始化完成后才装载，
// 避免 App 在自检期间就枚举摄像头、抢设备。
function currentWindowLabel(): string {
  try {
    return getCurrentWindow().label;
  } catch {
    return "main";
  }
}

async function waitForInitialization(): Promise<void> {
  // 轮询而非只监听事件：主窗口可能在事件发出之后才加载完成。
  for (let attempt = 0; attempt < 300; attempt += 1) {
    try {
      if (await invoke<boolean>("is_initialized")) return;
    } catch {
      return; // 浏览器预览：没有 Tauri 命令，直接进主界面。
    }
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
}

async function bootstrap(): Promise<void> {
  if (currentWindowLabel() === "splash") {
    createApp(Splash).mount("#app");
    return;
  }

  await waitForInitialization();
  let snapshot: InitialSnapshot | null = null;
  try {
    snapshot = await invoke<InitialSnapshot>("get_initial_snapshot");
  } catch {
    // 浏览器预览没有后端快照，使用各 composable 的默认值。
  }
  createApp(App, { props: { snapshot } }).mount("#app");
}

void bootstrap();
