<template>
  <section v-if="location" class="download-location">
    <form class="location-form" @submit.prevent="save">
      <div class="location-label-wrap">
        <span class="location-icon" aria-hidden="true">
          <el-icon :size="15"><FolderOpened /></el-icon>
        </span>
        <label for="download-location">当前账号默认目录</label>
      </div>
      <el-input
        id="download-location"
        v-model="path"
        size="small"
        class="location-input"
        :disabled="disabled || saving"
        :placeholder="location.allowed_root || location.path"
      />
      <el-button
        size="small"
        type="primary"
        plain
        native-type="submit"
        :disabled="disabled || !path.trim() || path === location.path"
        :loading="saving"
      >
        保存目录
      </el-button>
    </form>

    <div class="location-meta">
      <p class="meta-line">
        当前保存位置：<code class="current-location">{{ location.path }}</code>
      </p>
      <p v-if="!location.allowed_root" class="meta-hint">管理员尚未配置可选下载目录。</p>
      <p v-else-if="hasTasks" class="meta-hint">清空当前账号的下载任务后可修改目录，已下载文件会保留。</p>
      <p v-else class="meta-hint">
        可选范围：<code>{{ location.allowed_root }}</code> 及其子目录。保存后对新任务生效，已有文件不迁移。
      </p>
      <span v-if="saved" role="status" class="saved-status">默认下载目录已保存</span>
    </div>

    <el-alert v-if="error" :title="error" type="error" :closable="false" class="location-error" />
  </section>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { FolderOpened } from '@element-plus/icons-vue'
import { setDownloadLocation, type DownloadLocation } from './api'

const props = defineProps<{ location: DownloadLocation | null; hasTasks: boolean }>()
const emit = defineEmits<{ changed: [location: DownloadLocation] }>()

const path = ref('')
const saving = ref(false)
const saved = ref(false)
const error = ref('')
const disabled = computed(() => !props.location?.allowed_root || props.hasTasks)

watch(
  () => props.location?.path,
  value => {
    path.value = value || ''
  },
  { immediate: true },
)

watch(
  path,
  () => {
    saved.value = false
    error.value = ''
  },
  { flush: 'sync' },
)

async function save() {
  if (disabled.value || saving.value || !path.value.trim() || path.value === props.location?.path) return
  saving.value = true
  error.value = ''
  saved.value = false
  try {
    const location = await setDownloadLocation(path.value.trim())
    path.value = location.path
    saved.value = true
    emit('changed', location)
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    saving.value = false
  }
}
</script>

<style scoped>
.download-location {
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-md, 12px);
  padding: 14px 18px;
  box-shadow: var(--q-shadow-xs);
}

.location-form {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-wrap: wrap;
}

.location-label-wrap {
  display: inline-flex;
  align-items: center;
  gap: 8px;
  flex-shrink: 0;
}

.location-icon {
  width: 26px;
  height: 26px;
  border-radius: 7px;
  background: #fef3c7;
  color: #d97706;
  display: inline-flex;
  align-items: center;
  justify-content: center;
}

label {
  font-size: 13px;
  font-weight: 600;
  color: var(--q-text, #0f172a);
}

.location-input {
  flex: 1;
  min-width: 200px;
  max-width: 520px;
}

.location-meta {
  display: flex;
  flex-wrap: wrap;
  align-items: center;
  gap: 4px 16px;
  margin-top: 8px;
}

.meta-line,
.meta-hint {
  margin: 0;
  font-size: 12px;
  color: var(--q-text-muted, #94a3b8);
  overflow-wrap: anywhere;
}

.current-location,
.meta-hint code {
  font-family: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
  font-size: 11.5px;
  color: var(--q-text-secondary, #475569);
  background: var(--q-surface-muted, #f8fafc);
  padding: 1px 6px;
  border-radius: 5px;
}

.saved-status {
  font-size: 12px;
  font-weight: 600;
  color: var(--q-success, #16a34a);
}

.location-error {
  margin-top: 10px;
}

@media (max-width: 760px) {
  .download-location {
    padding: 12px 14px;
  }

  .location-label-wrap {
    width: 100%;
  }

  .location-input {
    max-width: none;
  }
}
</style>
