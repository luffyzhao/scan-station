<script setup lang="ts">
import { computed, onBeforeUnmount, onMounted, ref } from "vue";
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { InitProgress, InitReport } from "./types";

const STEP_LABELS = ["环境与依赖自检", "资源预热", "配置恢复", "设备枚举"];
const STEP_LABELS_EN = [
  "ENVIRONMENT & DEPENDENCY CHECK",
  "MODEL & RUNTIME WARM-UP",
  "RESTORE CONFIGURATION",
  "ENUMERATE CAPTURE DEVICES",
];
const STATE_TEXT: Record<string, string> = {
  idle: "WAIT",
  running: "RUN",
  done: "OK",
  warn: "WARN",
  error: "ERR",
};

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
const elapsed = ref("T+00:00.0");

let progressUnlisten: UnlistenFn | null = null;
let clockTimer: ReturnType<typeof setInterval> | null = null;
let disposed = false;

const completedCount = computed(
  () => steps.value.filter((step) => step.status === "done" || step.status === "warn").length,
);
const countText = computed(() => String(completedCount.value).padStart(2, "0"));
const isError = computed(() => phase.value === "error");

const eyebrowText = computed(() =>
  isError.value ? "INITIALIZATION FAILED" : "SYSTEM INITIALIZATION",
);
const titleText = computed(() => (isError.value ? "初始化失败" : "正在准备工作台"));
const subtitleText = computed(() => {
  if (isError.value) return "可在下方重试，或跳过检查直接进入";
  if (warnings.value.length > 0) return `检测到 ${warnings.value.length} 条提示，不阻断启动`;
  return "初始化完成后将自动打开主窗口";
});

/** 底条日志：错误信息 > 进行中步骤详情 > 完成/等待提示 */
const footLog = computed(() => {
  if (isError.value) return errorMessage.value || "初始化中断";
  const running = steps.value.find((step) => step.status === "running");
  if (running) return running.detail;
  if (completedCount.value === steps.value.length) return "自检完成，正在打开主窗口…";
  return "等待调度…";
});

function stateText(status: string) {
  return STATE_TEXT[status] ?? status.toUpperCase();
}

/** 步骤小字：warn/error 展示后端返回的中文详情，其余展示英文副标 */
function stepSub(step: StepView) {
  if (step.status === "warn" || step.status === "error") return step.detail;
  return STEP_LABELS_EN[step.step - 1];
}

function cellClass(index: number) {
  const status = steps.value[index]?.status ?? "idle";
  if (status === "error") return "is-error";
  if (status === "running") return "is-active";
  if (status === "done" || status === "warn") return "is-done";
  return "";
}

function startClock() {
  stopClock();
  const t0 = Date.now();
  const tick = () => {
    const ms = Date.now() - t0;
    const m = String(Math.floor(ms / 60000)).padStart(2, "0");
    const s = ((ms % 60000) / 1000).toFixed(1).padStart(4, "0");
    elapsed.value = `T+${m}:${s}`;
  };
  tick();
  clockTimer = setInterval(tick, 100);
}

function stopClock() {
  if (clockTimer) {
    clearInterval(clockTimer);
    clockTimer = null;
  }
}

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
  startClock();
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
    stopClock();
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
  stopClock();
  progressUnlisten?.();
  progressUnlisten = null;
});
</script>

<template>
  <div class="splash-frame" role="dialog" aria-label="初始化进度">
    <i class="splash-cross splash-cross-tl"></i>
    <i class="splash-cross splash-cross-tr"></i>
    <i class="splash-cross splash-cross-bl"></i>
    <i class="splash-cross splash-cross-br"></i>

    <div class="splash-head">
      <span class="splash-brand"><i></i><strong>LUFFY WORKSTATION</strong></span>
      <code>SYS / INIT · V0.1.0</code>
    </div>

    <div class="splash-hero">
      <p class="splash-eyebrow">{{ eyebrowText }}</p>
      <div class="splash-hero-row">
        <p class="splash-count">
          <b>{{ isError ? "ERR" : countText }}</b>
          <span v-if="!isError">/ {{ String(steps.length).padStart(2, "0") }}</span>
        </p>
        <div class="splash-hero-text">
          <h1>{{ titleText }}</h1>
          <p>{{ subtitleText }}</p>
        </div>
      </div>
      <div
        class="splash-cells"
        role="progressbar"
        :aria-valuenow="completedCount"
        aria-valuemin="0"
        :aria-valuemax="steps.length"
      >
        <i v-for="(_, index) in steps" :key="index" :class="cellClass(index)"></i>
      </div>
    </div>

    <ol class="splash-steps">
      <li v-for="step in steps" :key="step.step" :data-state="step.status">
        <span class="splash-step-index">{{ String(step.step).padStart(2, "0") }}</span>
        <span class="splash-step-mark" aria-hidden="true"></span>
        <div class="splash-step-text">
          <strong>{{ step.label }}</strong>
          <small>{{ stepSub(step) }}</small>
        </div>
        <span class="splash-step-state">{{ stateText(step.status) }}</span>
      </li>
    </ol>

    <div v-if="isError" class="splash-actions">
      <button class="splash-btn splash-btn-primary" :disabled="busy" @click="runInit">重试初始化</button>
      <button class="splash-btn splash-btn-ghost" :disabled="busy" @click="skip">跳过检查并进入</button>
    </div>

    <div class="splash-foot">
      <span class="splash-foot-log">{{ footLog }}</span>
      <span class="splash-foot-time">{{ elapsed }}</span>
    </div>
  </div>
</template>

<style scoped>
/* 组件级补充 token：全局 style.css 未定义的规格 */
.splash-frame {
  --text-2xs: 11px;
  --text-hero: 64px;
  --color-primary-bright: hsl(2 88% 58%);

  position: relative;
  height: 100vh;
  display: flex;
  flex-direction: column;
  border: var(--border-w) solid var(--color-ink);
  background: var(--color-surface);
  overflow: hidden;
  user-select: none;
}

/* 四角十字对位标记 */
.splash-cross {
  position: absolute;
  z-index: 2;
  width: 11px;
  height: 11px;
  color: var(--color-ink-3);
  pointer-events: none;
}
.splash-cross::before,
.splash-cross::after {
  content: "";
  position: absolute;
  background: currentColor;
}
.splash-cross::before { left: 5px; top: 0; width: 1px; height: 11px; }
.splash-cross::after { top: 5px; left: 0; height: 1px; width: 11px; }
.splash-cross-tl { top: 6px; left: 6px; }
.splash-cross-tr { top: 6px; right: 6px; }
.splash-cross-bl { bottom: 6px; left: 6px; }
.splash-cross-br { bottom: 6px; right: 6px; }

/* 顶条：品牌字标 + 系统位号 */
.splash-head {
  display: flex;
  align-items: center;
  justify-content: space-between;
  height: 44px;
  flex: none;
  padding-inline: var(--space-4);
  border-bottom: var(--border-w) solid var(--color-line);
}
.splash-brand { display: flex; align-items: center; gap: var(--space-2); }
.splash-brand i {
  width: 8px;
  height: 8px;
  flex: none;
  background: var(--color-primary);
}
.splash-brand strong {
  font: 700 var(--text-xs)/1 var(--font-display);
  letter-spacing: 0.08em;
}
.splash-head code {
  color: var(--color-ink-3);
  font: 500 var(--text-2xs)/1 var(--font-mono);
  letter-spacing: 0.04em;
}

/* Hero：大编号 + 标题 + 分段进度格 */
.splash-hero {
  flex: none;
  padding: var(--space-4) var(--space-4) var(--space-3);
  border-bottom: var(--border-w) solid var(--color-line);
}
.splash-eyebrow {
  color: var(--color-primary);
  font: 600 var(--text-2xs)/1 var(--font-mono);
  letter-spacing: 0.12em;
}
.splash-hero-row {
  display: flex;
  align-items: flex-end;
  gap: var(--space-4);
  margin-top: var(--space-2);
}
.splash-count { display: flex; align-items: baseline; gap: var(--space-2); }
.splash-count b {
  font: 700 var(--text-hero)/0.9 var(--font-display);
  letter-spacing: -0.03em;
  font-variant-numeric: tabular-nums;
}
.splash-count span {
  color: var(--color-ink-3);
  font: 500 var(--text-lg)/1 var(--font-mono);
}
.splash-hero-text { padding-bottom: var(--space-1); }
.splash-hero-text h1 { font: 650 var(--text-xl)/1.2 var(--font-display); }
.splash-hero-text p {
  margin-top: var(--space-1);
  color: var(--color-ink-3);
  font-size: var(--text-xs);
}

/* 分段进度格：4 格硬切填充 */
.splash-cells {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: var(--space-1);
  margin-top: var(--space-3);
}
.splash-cells i {
  height: 12px;
  border: var(--border-w) solid var(--color-line);
  background: transparent;
}
.splash-cells i.is-done { background: var(--color-ink); border-color: var(--color-ink); }
.splash-cells i.is-active { background: var(--color-primary); border-color: var(--color-primary); }
.splash-cells i.is-error { background: var(--color-primary); border-color: var(--color-primary); }

/* 步骤清单 */
.splash-steps {
  flex: 1;
  display: flex;
  flex-direction: column;
  margin: 0;
  padding: 0;
  list-style: none;
}
.splash-steps li {
  flex: 1;
  display: flex;
  align-items: center;
  gap: var(--space-2h);
  padding-inline: var(--space-4);
  border-bottom: var(--border-w) solid var(--color-line);
  color: var(--color-ink-3);
  transition: background 160ms, color 160ms;
}
.splash-steps li:last-child { border-bottom: 0; }
.splash-step-index {
  width: 24px;
  flex: none;
  font: 500 var(--text-xs)/1 var(--font-mono);
  font-variant-numeric: tabular-nums;
}
.splash-step-mark {
  width: 8px;
  height: 8px;
  flex: none;
  border: var(--border-w) solid currentColor;
  background: transparent;
}
.splash-step-text { min-width: 0; flex: 1; }
.splash-step-text strong {
  display: block;
  font-size: var(--text-xs);
  font-weight: 600;
  color: var(--color-ink-2);
}
.splash-step-text small {
  display: block;
  margin-top: 1px;
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
  font: 500 var(--text-2xs)/1.3 var(--font-mono);
  letter-spacing: 0.05em;
}
.splash-step-state {
  flex: none;
  font: 600 var(--text-2xs)/1 var(--font-mono);
  letter-spacing: 0.08em;
}

/* 进行中：整行墨色反色硬切 */
.splash-steps li[data-state="running"] {
  background: var(--color-ink);
  color: hsl(0 0% 98% / 62%);
}
.splash-steps li[data-state="running"] .splash-step-index { color: var(--color-primary-bright); }
.splash-steps li[data-state="running"] .splash-step-text strong { color: hsl(0 0% 98%); }
.splash-steps li[data-state="running"] .splash-step-mark {
  background: var(--color-primary);
  border-color: var(--color-primary);
}
.splash-steps li[data-state="running"] .splash-step-state { color: hsl(2 88% 62%); }

/* 完成：方块填墨 */
.splash-steps li[data-state="done"] .splash-step-index { color: var(--color-ink); }
.splash-steps li[data-state="done"] .splash-step-text strong { color: var(--color-ink); }
.splash-steps li[data-state="done"] .splash-step-mark {
  background: var(--color-ink);
  border-color: var(--color-ink);
}
.splash-steps li[data-state="done"] .splash-step-state { color: var(--color-ink-2); }

/* 警告：半填方块，不引入第二彩色 */
.splash-steps li[data-state="warn"] .splash-step-mark {
  background: linear-gradient(135deg, var(--color-ink) 50%, transparent 50%);
  border-color: var(--color-ink);
}
.splash-steps li[data-state="warn"] .splash-step-text strong { color: var(--color-ink); }

/* 错误：整行红块反色 */
.splash-steps li[data-state="error"] {
  background: var(--color-primary);
  color: hsl(0 0% 100% / 72%);
}
.splash-steps li[data-state="error"] .splash-step-index,
.splash-steps li[data-state="error"] .splash-step-text strong { color: var(--color-on-primary); }
.splash-steps li[data-state="error"] .splash-step-text small { color: hsl(0 0% 100% / 80%); }
.splash-steps li[data-state="error"] .splash-step-mark {
  background: var(--color-on-primary);
  border-color: var(--color-on-primary);
}
.splash-steps li[data-state="error"] .splash-step-state { color: var(--color-on-primary); }

/* 操作区：仅错误态出现 */
.splash-actions {
  display: flex;
  gap: var(--space-2);
  flex: none;
  padding: var(--space-2h) var(--space-4);
  border-top: var(--border-w) solid var(--color-line);
  background: var(--color-surface-2);
}
.splash-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  min-height: var(--control-h);
  padding: 0 var(--space-4);
  border: var(--border-w) solid transparent;
  font-size: var(--text-xs);
  font-weight: 650;
  cursor: pointer;
  transition: transform 180ms, background 180ms;
}
.splash-btn:hover:not(:disabled) { transform: translateX(2px); }
.splash-btn:active:not(:disabled) { transform: translateX(0); }
.splash-btn:disabled { opacity: 0.45; cursor: not-allowed; }
.splash-btn-primary { background: var(--color-primary); color: var(--color-on-primary); }
.splash-btn-primary:hover:not(:disabled) { background: var(--color-primary-hover); }
.splash-btn-ghost {
  border-color: var(--color-line);
  background: var(--color-surface);
  color: var(--color-ink-2);
}
.splash-btn-ghost:hover:not(:disabled) { background: var(--color-surface-2); color: var(--color-ink); }
.splash-btn:focus-visible { outline: 2px solid var(--color-primary); outline-offset: 3px; }

/* 底条：诊断日志 + 计时 */
.splash-foot {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: var(--space-3);
  height: 40px;
  flex: none;
  padding-inline: var(--space-4);
  border-top: var(--border-w) solid var(--color-line);
  color: var(--color-ink-2);
  font: 500 var(--text-2xs)/1 var(--font-mono);
}
.splash-foot-log {
  overflow: hidden;
  white-space: nowrap;
  text-overflow: ellipsis;
}
.splash-foot-log::before { content: "> "; color: var(--color-primary); }
.splash-foot-time {
  flex: none;
  color: var(--color-ink-3);
  font-variant-numeric: tabular-nums;
}

@media (prefers-reduced-motion: reduce) {
  .splash-steps li,
  .splash-btn {
    transition: none;
  }
}
</style>
