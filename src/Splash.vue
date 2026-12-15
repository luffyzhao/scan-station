<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { InitProgress, InitReport } from "./types";

const STEP_LABELS = ["环境与依赖自检", "资源预热", "配置恢复", "设备枚举"];

type StepView = { step: number; label: string; status: string; detail: string };
const steps = ref<StepView[]>(
  STEP_LABELS.map((label, index) => ({
    step: index + 1,
    label,
    status: "idle",
    detail: "等待中",
  })),
);
const phase = ref<"running" | "success" | "error">("running");
const errorMessage = ref("");
const warnings = ref<string[]>([]);
const busy = ref(false);

let progressUnlisten: UnlistenFn | null = null;
let disposed = false;

const completedCount = computed(
  () => steps.value.filter((step) => step.status === "done" || step.status === "warn").length,
);
const progressText = computed(() => `${completedCount.value} / ${steps.value.length}`);
const hasWarnings = computed(() => warnings.value.length > 0);

function applyProgress(event: InitProgress) {
  const target = steps.value.find((step) => step.step === event.step);
  if (!target || disposed) return;
  target.status = event.status;
  target.detail = event.detail;
}

async function finish() {
  await invoke("finish_initialization");
}

async function runInit() {
  if (busy.value) return;
  busy.value = true;
  phase.value = "running";
  errorMessage.value = "";
  warnings.value = [];
  steps.value = STEP_LABELS.map((label, index) => ({
    step: index + 1,
    label,
    status: "idle",
    detail: "等待中",
  }));
  try {
    const already = await invoke<boolean>("is_initialized");
    if (already) {
      phase.value = "success";
      await finish();
      return;
    }
    const report = await invoke<InitReport>("initialize");
    if (disposed) return;
    warnings.value = report.warnings;
    phase.value = "success";
    for (const step of steps.value) {
      if (step.status === "idle" || step.status === "running") {
        step.status = "done";
        step.detail = "完成";
      }
    }
    await finish();
  } catch (error) {
    if (disposed) return;
    phase.value = "error";
    errorMessage.value = error instanceof Error ? error.message : String(error);
    for (const step of steps.value) {
      if (step.status === "running") {
        step.status = "error";
        step.detail = "中断";
      }
    }
  } finally {
    busy.value = false;
  }
}

async function skip() {
  busy.value = true;
  try {
    await finish();
  } catch (error) {
    errorMessage.value = error instanceof Error ? error.message : String(error);
  } finally {
    busy.value = false;
  }
}

onMounted(async () => {
  try {
    progressUnlisten = await listen<InitProgress>("init-progress", (event) =>
      applyProgress(event.payload),
    );
  } catch {
    // 浏览器预览环境没有事件总线，忽略。
  }
  void runInit();
});

onBeforeUnmount(() => {
  disposed = true;
  progressUnlisten?.();
  progressUnlisten = null;
});
</script>

<template>
  <div class="splash-shell">
    <div class="splash-head app-inner">
      <span>LUFFY WORKSTATION</span>
      <span>SYS / INIT</span>
    </div>

    <main class="splash-body app-inner">
      <p class="splash-eyebrow">启动自检</p>
      <h1 class="splash-title">正在准备工作台</h1>
      <p class="splash-subtitle">初始化完成后将自动打开主窗口</p>

      <div class="splash-meter" role="progressbar" :aria-valuenow="completedCount" aria-valuemin="0" :aria-valuemax="steps.length">
        <div class="splash-meter-fill" :style="{ width: `${(completedCount / steps.length) * 100}%` }" />
        <span>{{ progressText }}</span>
      </div>

      <ol class="splash-steps">
        <li v-for="step in steps" :key="step.step" class="splash-step" :class="`is-${step.status}`">
          <span class="splash-step-index">{{ String(step.step).padStart(2, "0") }}</span>
          <span class="splash-step-mark" aria-hidden="true" />
          <div class="splash-step-text">
            <strong>{{ step.label }}</strong>
            <small>{{ step.detail }}</small>
          </div>
          <span class="splash-step-state">{{ step.status }}</span>
        </li>
      </ol>

      <div v-if="phase === 'error'" class="splash-alert" role="alert">
        <strong>初始化失败</strong>
        <p>{{ errorMessage }}</p>
      </div>

      <div v-else-if="hasWarnings" class="splash-alert is-warn">
        <strong>自检提示</strong>
        <ul>
          <li v-for="(warning, index) in warnings" :key="index">{{ warning }}</li>
        </ul>
      </div>

      <div class="splash-actions">
        <button v-if="phase === 'error'" class="app-button app-button-primary" :disabled="busy" @click="runInit">重试初始化</button>
        <button v-if="phase === 'error'" class="app-button app-button-ghost" :disabled="busy" @click="skip">跳过检查并进入</button>
        <span v-else class="splash-hint">请稍候，正在加载本地依赖…</span>
      </div>

      <p class="splash-license">依赖许可：ultralytics-inference (AGPL-3.0) · FFmpeg / libx264 (GPL)。商业分发需评估相应许可义务。</p>
    </main>
  </div>
</template>

<style scoped>
.splash-shell { min-height: 100vh; display: flex; flex-direction: column; }
.splash-head { display: flex; justify-content: space-between; align-items: center; height: 44px; border-bottom: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.splash-body { padding-block: var(--space-4); }
.splash-eyebrow { color: var(--color-accent-ink); font: 600 var(--text-xs)/1 var(--font-mono); letter-spacing: .08em; }
.splash-title { margin-top: var(--space-2); font: 650 var(--text-xl)/1.2 var(--font-display); }
.splash-subtitle { margin-top: var(--space-1); color: var(--color-ink-3); font-size: var(--text-xs); }
.splash-meter { position: relative; height: 20px; margin-top: var(--space-3); border: var(--border-w) solid var(--color-line); background: var(--color-surface); }
.splash-meter-fill { height: 100%; background: var(--color-primary); transition: width 180ms linear; }
.splash-meter > span { position: absolute; inset: 0; display: grid; place-items: center; color: var(--color-ink); font: 500 var(--text-xs)/1 var(--font-mono); }
.splash-steps { margin: var(--space-3) 0 0; padding: 0; list-style: none; border-top: var(--border-w) solid var(--color-line); }
.splash-step { display: flex; align-items: center; gap: var(--space-2); min-height: 46px; padding-inline: var(--space-2); border-bottom: var(--border-w) solid var(--color-line); background: var(--color-surface); }
.splash-step-index { color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.splash-step-mark { width: 8px; height: 8px; flex: none; border: var(--border-w) solid var(--color-ink-3); background: transparent; }
.splash-step.is-running .splash-step-mark { background: var(--color-primary); border-color: var(--color-primary); }
.splash-step.is-done .splash-step-mark { background: var(--color-ink); border-color: var(--color-ink); }
.splash-step.is-warn .splash-step-mark { background: var(--color-accent-ink); border-color: var(--color-accent-ink); }
.splash-step.is-error .splash-step-mark { background: var(--color-record); border-color: var(--color-record); }
.splash-step-text { min-width: 0; flex: 1; }
.splash-step-text strong { display: block; font-size: var(--text-xs); font-weight: 600; }
.splash-step-text small { display: block; overflow: hidden; color: var(--color-ink-3); font-size: var(--text-xs); text-overflow: ellipsis; white-space: nowrap; }
.splash-step-state { color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.splash-alert { margin-top: var(--space-2); padding: var(--space-2h); border: var(--border-w) solid var(--color-line); background: var(--color-danger-soft); font-size: var(--text-xs); }
.splash-alert strong { font-weight: 650; }
.splash-alert p, .splash-alert ul { margin-top: var(--space-1); }
.splash-alert ul { padding-left: var(--space-4); }
.splash-alert.is-warn { background: var(--color-surface-2); }
.splash-actions { display: flex; gap: var(--space-2); margin-top: var(--space-3); }
.splash-hint { color: var(--color-ink-3); font-size: var(--text-xs); }
.splash-license { margin-top: var(--space-3); color: var(--color-ink-3); font-size: 11px; line-height: 1.5; }
</style>
