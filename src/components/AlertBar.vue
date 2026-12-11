<script setup lang="ts">
// 操作提示 / 设备错误横幅。
defineProps<{
  errorMessage: string;
  deviceError?: string | null;
}>();
const emit = defineEmits<{ close: [] }>();
</script>

<template>
  <div v-if="errorMessage" class="app-alert" role="alert">
    <strong>操作提示</strong><span>{{ errorMessage }}</span>
    <button type="button" aria-label="关闭错误提示" @click="emit('close')">
      <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" aria-hidden="true"><path d="m6 6 12 12M18 6 6 18"/></svg>
    </button>
  </div>
  <div v-else-if="deviceError" class="app-alert" role="alert">
    <strong>设备错误</strong><span>{{ deviceError }}</span>
  </div>
</template>

<style scoped>
.app-alert { position: relative; display: flex; align-items: center; gap: var(--space-2h); margin-bottom: var(--space-3); padding: var(--space-2h) 48px var(--space-2h) var(--space-3); border: var(--border-w) solid var(--color-accent-ink); background: var(--color-danger-soft); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.app-alert strong { flex: none; }
.app-alert button { position: absolute; top: 50%; right: var(--space-2); width: 32px; height: 32px; display: grid; place-items: center; transform: translateY(-50%); border: 0; background: transparent; color: inherit; cursor: pointer; }
.app-alert button:hover { background: var(--color-surface); }
.app-alert svg { width: 18px; height: 18px; }
</style>
