<script setup lang="ts">
import { ref, watch } from "vue";
import type { UploadContext } from "../composables/useUpload";
import { useDialogFocus } from "../composables/useDialogFocus";

const props = defineProps<{ open: boolean; upload: UploadContext }>();
const emit = defineEmits<{ close: [] }>();
const root = ref<HTMLElement | null>(null);
useDialogFocus(() => props.open, root, () => emit("close"));
const { uploadUrl, saving, savedAt, saveError, dirty, configured, deviceAuth, authError, copied, tips, tipStatus, tipsVisible } = props.upload;
const snapshot = props.upload.upload;
watch(
  () => props.open,
  (open) => {
    if (open) {
      props.upload.resetDraft();
      void props.upload.loadDeviceAuth();
    }
  },
);
</script>

<template>
  <div ref="root" class="ui-modal" :class="{ 'is-open': open }" role="dialog" aria-modal="true" aria-labelledby="mupl-title" :aria-hidden="!open" :inert="!open" @click.self="emit('close')">
    <div class="ui-modal-panel">
      <header class="ui-modal-head">
        <div class="ui-modal-title"><span>03</span><h2 id="mupl-title">上传设置</h2></div>
        <button class="ui-modal-close" type="button" aria-label="关闭上传设置" @click="emit('close')">×</button>
      </header>
      <div class="ui-modal-body">
        <div class="ui-field">
          <label for="mupl-url">上传地址</label>
          <div class="mupl-url-row">
            <input id="mupl-url" v-model.trim="uploadUrl" data-autofocus type="text" inputmode="url" placeholder="http://192.168.1.10:8080/upload（空 = 关闭上传）" spellcheck="false" autocomplete="off">
            <button class="ui-button ui-button-ghost" type="button" :disabled="saving" @click="upload.saveUploadUrl">{{ saving ? "保存中…" : "保存" }}</button>
          </div>
          <p class="ui-field-help" :class="{ 'is-warning': saveError }">
            <template v-if="saveError">{{ saveError }}</template>
            <template v-else-if="dirty">有未保存更改</template>
            <template v-else>{{ configured ? "已配置 · 条码内容将发送至该地址；更改后积压任务将发往新地址" : "未配置 · 上传功能关闭" }}<template v-if="savedAt > 0"> · 已保存</template></template>
          </p>
        </div>

        <div class="ui-stats mupl-stats" aria-label="上传统计">
          <span>已上报 <strong>{{ snapshot.uploaded }}</strong></span>
          <span>失败 <strong>{{ snapshot.failed }}</strong></span>
          <span>跳过 <strong>{{ snapshot.skipped }}</strong></span>
          <span>积压 <strong>{{ snapshot.pending }}</strong></span>
          <span>死信 <strong>{{ snapshot.dead }}</strong></span>
        </div>
        <p v-if="snapshot.lastError" class="mupl-error" role="alert">{{ snapshot.lastError }}</p>

        <div v-if="tipsVisible" class="mupl-tips" :data-status="tipStatus" role="status">
          <i aria-hidden="true"></i>
          <ul><li v-for="(tip, index) in tips" :key="index">{{ tip }}</li></ul>
          <button class="mupl-tips-close" type="button" aria-label="关闭提示" @click="upload.dismissTips">×</button>
        </div>
        <div class="ui-field mupl-device">
          <label for="mupl-device">本机机器码</label>
          <div class="mupl-url-row">
            <input id="mupl-device" :value="deviceAuth?.deviceCode ?? ''" readonly placeholder="读取中…" spellcheck="false" autocomplete="off">
            <button class="ui-button ui-button-ghost" type="button" :disabled="!deviceAuth?.deviceCode" @click="upload.copyDeviceCode">{{ copied ? "已复制" : "复制" }}</button>
          </div>
          <p class="ui-field-help" :class="{ 'is-warning': authError || deviceAuth?.codeError }">
            <template v-if="authError || deviceAuth?.codeError">{{ authError || deviceAuth?.codeError }}</template>
            <template v-else-if="deviceAuth?.signingActive">设备加签已启用 · 每次上传均携带机器码与 HMAC-SHA256 签名</template>
            <template v-else-if="deviceAuth?.signingConfigured">已写入 deviceSecret · 重启后启用设备加签</template>
            <template v-else>交管理员在服务端登记机器码，取得 deviceSecret 后写入 config.json 的 uploadDeviceSecret 并重启</template>
          </p>
        </div>
        <p class="mupl-note">deviceSecret、Token、超时与退避等高级项只认 config.json，不在界面展示、不回前端。</p>
      </div>
    </div>
  </div>
</template>

<style scoped>
.mupl-url-row { display: flex; gap: var(--space-1); }
.mupl-url-row input { flex: 1; min-width: 0; }
.mupl-url-row .ui-button { flex-shrink: 0; min-height: var(--input-h); }
.mupl-stats { margin-block: var(--space-2); padding-top: var(--space-2); border-top: var(--border-w) solid var(--color-line); }
.mupl-device { margin-top: var(--space-2); padding-top: var(--space-2); border-top: var(--border-w) solid var(--color-line); }
.mupl-device input { font-family: var(--font-mono); letter-spacing: 0.04em; }
.mupl-device .ui-field-help { white-space: normal; line-height: 1.5; }
.mupl-error { margin-top: var(--space-2); padding-top: var(--space-2); border-top: 1px solid var(--color-line); color: var(--color-accent-ink); font-size: var(--text-xs); overflow-wrap: anywhere; }
.mupl-tips { display: flex; align-items: flex-start; gap: var(--space-2); margin-top: var(--space-2); padding: var(--space-2); border: 1px solid var(--color-line); font-size: var(--text-xs); }
.mupl-tips > i { flex-shrink: 0; width: 8px; height: 8px; margin-top: 4px; background: var(--color-primary); }
.mupl-tips[data-status="warn"] > i { background: hsl(38 92% 44%); }
.mupl-tips[data-status="error"] > i { background: var(--color-record); }
.mupl-tips ul { flex: 1; margin: 0; padding: 0; list-style: none; color: var(--color-ink-2); }
.mupl-tips li + li { margin-top: 2px; }
.mupl-tips-close { flex-shrink: 0; border: 0; background: none; padding: 0 2px; cursor: pointer; color: var(--color-ink-3); font-size: 14px; line-height: 1; }
.mupl-tips-close:hover { color: var(--color-ink); }
.mupl-note { margin-top: var(--space-2); padding-top: var(--space-2); border-top: var(--border-w) solid var(--color-line); color: var(--color-ink-3); font-size: var(--text-xs); }
</style>
