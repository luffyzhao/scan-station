<script setup lang="ts">
import { getCurrentWindow } from "@tauri-apps/api/window";
import type { OverlayName, SessionStatus } from "../types";

defineProps<{ booting: boolean; status: SessionStatus }>();
const emit = defineEmits<{ openOverlay: [name: OverlayName] }>();

function minimizeWindow() {
  try {
    void getCurrentWindow().minimize().catch((error) => console.warn("最小化失败", error));
  } catch {
    // 浏览器预览无窗口对象。
  }
}
function closeWindow() {
  try {
    void getCurrentWindow().close().catch((error) => console.warn("关闭失败", error));
  } catch {
    // 浏览器预览无窗口对象。
  }
}
function onHeaderMousedown(event: MouseEvent) {
  if (event.button !== 0 || (event.target as HTMLElement).closest("button, a, input, select")) return;
  try {
    void getCurrentWindow().startDragging().catch((error) => console.warn("拖拽失败", error));
  } catch {
    // 浏览器预览无窗口对象。
  }
}
</script>

<template>
  <header class="nav-bar" data-tauri-drag-region @mousedown="onHeaderMousedown">
    <div class="nav-brand" aria-label="Luffy Workstation">
      <span class="nav-mark" aria-hidden="true"><span></span><span></span></span>
      <span class="nav-wordmark">LUFFY <strong>WORKSTATION</strong></span>
    </div>

    <div class="nav-status" aria-live="polite">
      <span class="nav-local"><i aria-hidden="true"></i>本地会话</span>
      <span class="nav-divider" aria-hidden="true"></span>
      <span v-if="status.bootText" class="nav-session">{{ status.bootText }}</span>
      <span v-else class="nav-session">
        <template v-for="(channel, index) in status.channels" :key="channel.channelId">
          <span v-if="index > 0" class="nav-sep" aria-hidden="true">·</span>
          <span :class="channel.role === 'recorder' ? 'nav-b' : 'nav-a'">
            <span :class="[`nav-channel`, `is-${channel.cls}`, { 'is-recording': channel.recording }]">
              <i aria-hidden="true"></i>{{ channel.text }}
              <b v-if="channel.recording">{{ channel.clock }}</b>
            </span>
          </span>
        </template>
      </span>
    </div>

    <nav class="nav-actions" aria-label="设置与记录">
      <button class="nav-btn" type="button" :disabled="booting" @click="emit('openOverlay', 'source')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M14.5 4h-9a2 2 0 0 0-2 2v9a2 2 0 0 0 2 2h9a2 2 0 0 0 2-2V6a2 2 0 0 0-2-2Z"/><path d="m16 10 5-3v10l-5-3"/></svg>
        信号源
      </button>
      <button class="nav-btn" type="button" :disabled="booting" @click="emit('openOverlay', 'upload')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M12 16V4m0 0 4 4m-4-4-4 4"/><path d="M4 16v3a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2v-3"/></svg>
        上传设置
      </button>
      <button class="nav-btn" type="button" :disabled="booting" @click="emit('openOverlay', 'records')">
        <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M4 6h16M4 12h16M4 18h10"/></svg>
        检测记录
      </button>
      <span class="nav-divider" aria-hidden="true"></span>
      <div class="nav-caption" role="group" aria-label="窗口控制">
        <button class="nav-caption-btn" type="button" aria-label="隐藏到任务栏" title="隐藏" @click="minimizeWindow"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="M5 12h14"/></svg></button>
        <button class="nav-caption-btn is-close" type="button" aria-label="关闭程序" title="关闭" @click="closeWindow"><svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" aria-hidden="true"><path d="m6 6 12 12M18 6 6 18"/></svg></button>
      </div>
    </nav>
  </header>
</template>

<style scoped>
.nav-bar { flex: none; z-index: 40; height: var(--nav-h); display: flex; align-items: center; justify-content: space-between; gap: var(--space-4); padding-inline: var(--space-4); border-bottom: var(--border-w) solid var(--color-line); background: var(--color-bg); user-select: none; }
.nav-brand { display: inline-flex; align-items: center; gap: var(--space-2h); }
.nav-mark { position: relative; width: 32px; height: 32px; display: grid; place-items: center; border: var(--border-w) solid var(--color-ink); background: var(--color-primary); }
.nav-mark span { position: absolute; background: var(--color-on-primary); }
.nav-mark span:first-child { width: 14px; height: 2px; }
.nav-mark span:last-child { width: 2px; height: 14px; }
.nav-wordmark { font: 700 var(--text-sm)/1 var(--font-display); letter-spacing: .04em; white-space: nowrap; }
.nav-wordmark strong { font-weight: 400; color: var(--color-ink-2); }
.nav-status { display: flex; align-items: center; gap: var(--space-3); color: var(--color-ink-3); font-size: var(--text-xs); min-width: 0; white-space: nowrap; }
.nav-local { display: inline-flex; align-items: center; gap: var(--space-2); color: var(--color-ink-2); }
.nav-local i { width: 6px; height: 6px; background: var(--color-primary); }
.nav-divider { width: 1px; height: 16px; background: var(--color-line); flex: none; }
.nav-session, .nav-a, .nav-b, .nav-channel { display: inline-flex; align-items: center; gap: 8px; }
.nav-session { color: var(--color-ink-2); overflow: hidden; }
.nav-channel i { width: 6px; height: 6px; background: var(--color-ink-3); flex: none; }
.nav-channel.is-capturing i { background: var(--color-ink); }
.nav-channel.is-recording { color: var(--color-accent-ink); font-weight: 650; }
.nav-channel.is-recording i { border-radius: 50%; background: var(--color-record); animation: nav-blink 1.2s steps(2, start) infinite; }
.nav-channel.is-error { color: var(--color-accent-ink); }
.nav-channel b { font: 500 var(--text-xs)/1 var(--font-mono); font-variant-numeric: tabular-nums; }
.nav-sep { color: var(--color-ink-3); }
.nav-actions { display: flex; align-items: center; gap: var(--space-1); }
.nav-btn { display: inline-flex; align-items: center; gap: var(--space-2); min-height: 36px; padding: 0 var(--space-2h); border: var(--border-w) solid transparent; background: transparent; color: var(--color-ink-2); font-size: var(--text-xs); font-weight: 600; cursor: pointer; transition: background 180ms, color 180ms; }
.nav-btn:hover:not(:disabled) { background: var(--color-surface-2); color: var(--color-ink); }
.nav-btn:disabled { opacity: .45; cursor: not-allowed; }
.nav-btn svg { width: 16px; height: 16px; }
.nav-caption { display: flex; align-items: center; }
.nav-caption-btn { display: inline-grid; place-items: center; width: 40px; height: 36px; border: 0; background: transparent; color: var(--color-ink-2); cursor: pointer; transition: background 180ms, color 180ms; }
.nav-caption-btn:hover { background: var(--color-surface-2); color: var(--color-ink); }
.nav-caption-btn.is-close:hover { background: var(--color-primary); color: var(--color-on-primary); }
.nav-caption-btn svg { width: 16px; height: 16px; }
@keyframes nav-blink { 50% { opacity: .15; } }
</style>
