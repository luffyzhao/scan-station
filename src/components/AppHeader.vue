<script setup lang="ts">
// 顶部导航：品牌、本地会话标记与摄像头状态。
defineProps<{
  statusText: string;
  statusClass: string;
}>();
</script>

<template>
  <header class="app-nav">
    <div class="app-inner app-nav-inner">
      <div class="app-brand" aria-label="Luffy Workstation">
        <span class="app-brand-mark" aria-hidden="true"><span></span><span></span></span>
        <span class="app-wordmark">LUFFY <strong>WORKSTATION</strong></span>
      </div>
      <div class="app-nav-meta">
        <span class="app-local"><span aria-hidden="true"></span>本地会话</span>
        <span class="app-nav-divider" aria-hidden="true"></span>
        <span class="app-session-status" :class="`is-${statusClass}`" aria-live="polite">{{ statusText }}</span>
        <span class="app-nav-code">VISION LAB / 01</span>
      </div>
    </div>
  </header>
</template>

<style scoped>
.app-nav { position: sticky; top: 0; z-index: 20; border-bottom: var(--border-w) solid var(--color-line); background: var(--color-bg); }
.app-nav-inner { height: 64px; display: flex; align-items: center; justify-content: space-between; gap: var(--space-4); }
.app-brand { display: inline-flex; align-items: center; gap: var(--space-2h); }
.app-brand-mark { position: relative; width: 32px; height: 32px; display: grid; place-items: center; border: var(--border-w) solid var(--color-ink); background: var(--color-primary); }
.app-brand-mark span { position: absolute; background: var(--color-on-primary); }
.app-brand-mark span:first-child { width: 14px; height: 2px; }
.app-brand-mark span:last-child { width: 2px; height: 14px; }
.app-wordmark { font: 700 var(--text-sm)/1 var(--font-display); letter-spacing: .04em; }
.app-wordmark strong { font-weight: 400; color: var(--color-ink-2); }
.app-nav-meta { display: flex; align-items: center; gap: var(--space-3); color: var(--color-ink-3); font: 500 var(--text-xs)/1 var(--font-mono); }
.app-local { display: inline-flex; align-items: center; gap: var(--space-2); color: var(--color-ink-2); font-family: var(--font-body); }
.app-local > span { width: 6px; height: 6px; background: var(--color-primary); }
.app-nav-divider { width: 1px; height: 16px; background: var(--color-line); }
.app-session-status { color: var(--color-ink-2); font-family: var(--font-body); }
.app-session-status.is-recording, .app-session-status.is-stopping, .app-session-status.is-error { color: var(--color-accent-ink); font-weight: 650; }
.app-nav-code { letter-spacing: .06em; }
</style>
