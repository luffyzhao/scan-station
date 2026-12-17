<script setup lang="ts">
// 初始化覆盖层：居中红色方块 loader（90° 硬切旋转）+ 状态文字。
// 失败态文字转红并露出重试/跳过；成功后由 App 直接卸载（Swiss 硬切，无淡出）。
defineProps<{
  /** 当前步骤名（init-progress 事件驱动）。 */
  sub: string;
  /** 非空即失败态，内容为错误详情。 */
  error: string;
}>();
const emit = defineEmits<{ retry: []; skip: [] }>();
</script>

<template>
  <section class="init-root" :class="{ 'is-error': !!error }" aria-label="初始化进度">
    <div class="init-center">
      <span class="init-loader" aria-hidden="true"></span>
      <p class="init-text">{{ error ? "初始化失败" : "正在准备工作台…" }}</p>
      <p class="init-sub">{{ error || sub }}</p>
      <div v-if="error" class="init-actions">
        <button class="ui-button ui-button-primary" type="button" @click="emit('retry')">重试初始化</button>
        <button class="ui-button ui-button-ghost" type="button" @click="emit('skip')">跳过检查并进入</button>
      </div>
    </div>
  </section>
</template>

<style scoped>
.init-root {
  position: fixed; top: var(--nav-h); right: 0; bottom: 0; left: 0; z-index: 30;
  display: flex;
  border-top: var(--border-w) solid var(--color-line);
  background: var(--color-bg);
  user-select: none;
}
.init-center { margin: auto; display: flex; flex-direction: column; align-items: center; gap: var(--space-3); padding: var(--space-5); text-align: center; }
.init-loader { width: 24px; height: 24px; background: var(--color-primary); animation: init-turn 1.2s steps(4) infinite; }
@keyframes init-turn { to { transform: rotate(360deg); } }
.init-text { font: 650 var(--text-base)/1.3 var(--font-display); }
.init-sub { max-width: 420px; color: var(--color-ink-3); font: 500 var(--text-xs)/1.4 var(--font-mono); overflow-wrap: anywhere; }
/* 失败态：loader 定格为描边红方块，标题转红 */
.init-root.is-error .init-loader { animation: none; background: transparent; border: 2px solid var(--color-primary); }
.init-root.is-error .init-text { color: var(--color-accent-ink); }
.init-actions { display: flex; gap: var(--space-2); margin-top: var(--space-1); }
</style>
