<template>
  <section v-if="groups.length" class="groups-panel">
    <div class="groups-heading">
      <div class="heading-left">
        <span class="heading-icon" aria-hidden="true">
          <el-icon :size="15"><Folder /></el-icon>
        </span>
        <strong>目录任务组</strong>
        <el-tag size="small" type="info" effect="plain" class="tabular-nums">{{ groups.length }} 组</el-tag>
      </div>
      <el-button v-if="modelValue" link type="primary" size="small" @click="emit('update:modelValue', null)">
        显示全部文件
      </el-button>
    </div>

    <div class="groups-grid">
      <div
        v-for="group in groups"
        :key="group.id"
        :data-group-id="group.id"
        class="group-row"
        :class="{ 'is-selected': modelValue === group.id }"
      >
        <div class="group-top">
          <div class="group-info">
            <el-button
              link
              type="primary"
              class="group-name-btn"
              @click="emit('update:modelValue', modelValue === group.id ? null : group.id)"
            >
              {{ group.name }}
            </el-button>
            <el-tag
              size="small"
              :type="group.status === 'failed' ? 'danger' : group.status === 'completed' ? 'success' : active(group) ? 'primary' : 'info'"
              effect="light"
            >
              {{ label(group.status) }}
            </el-tag>
          </div>
          <span class="group-stats tabular-nums">
            {{ group.completed_files }} / {{ group.total_files }} 个文件 ·
            {{ formatFileSize(group.downloaded_bytes) }} / {{ formatFileSize(group.total_bytes) }}
          </span>
        </div>

        <el-progress
          :percentage="groupPercent(group)"
          :stroke-width="6"
          :show-text="false"
          :status="group.status === 'completed' ? 'success' : group.status === 'failed' ? 'exception' : undefined"
          class="group-progress"
        />

        <div class="actions">
          <el-button
            v-if="active(group)"
            size="small"
            :loading="busy.has(group.id)"
            @click="act(group.id, pauseGroup)"
          >
            暂停整组
          </el-button>
          <el-button
            v-if="!active(group) && group.paused_files > 0"
            size="small"
            type="primary"
            plain
            :disabled="busy.has(group.id)"
            @click="act(group.id, resumeGroup)"
          >
            继续整组
          </el-button>
          <el-button
            v-if="!active(group) && group.failed_files > 0"
            size="small"
            type="warning"
            plain
            :disabled="busy.has(group.id)"
            @click="act(group.id, id => resumeGroup(id, true))"
          >
            重试失败项
          </el-button>
          <el-button size="small" type="danger" plain :disabled="busy.has(group.id)" @click="remove(group)">
            删除整组
          </el-button>
        </div>
      </div>
    </div>
  </section>
</template>

<script setup lang="ts">
import { ref } from 'vue'
import { Folder } from '@element-plus/icons-vue'
import { ElMessageBox } from 'element-plus'
import { pauseGroup, resumeGroup, removeGroup, type Group, type Status } from './api'
import { formatFileSize } from '@/api/utils'

defineProps<{ groups: Group[]; modelValue: string | null }>()
const emit = defineEmits<{ changed: []; 'update:modelValue': [id: string | null] }>()

const busy = ref(new Set<string>())
const active = (g: Group) => g.status === 'pending' || g.status === 'downloading'
const label = (status: Status) =>
  ({ pending: '排队中', downloading: '进行中', paused: '已暂停', failed: '含失败项', completed: '已完成' })[status]

function groupPercent(group: Group): number {
  if (group.status === 'completed') return 100
  if (group.total_bytes > 0) return Math.min(100, Math.round((100 * group.downloaded_bytes) / group.total_bytes))
  if (group.total_files > 0) return Math.min(100, Math.round((100 * group.completed_files) / group.total_files))
  return 0
}

async function act(id: string, action: (id: string) => Promise<string>) {
  if (busy.value.has(id)) return
  busy.value.add(id)
  try {
    await action(id)
    emit('changed')
  } catch {
    /* API client displays failures. */
  } finally {
    busy.value.delete(id)
  }
}

async function remove(group: Group) {
  try {
    await ElMessageBox.confirm('删除整组任务和断点？已发布的文件与目录会保留。', '删除目录任务组', {
      type: 'warning',
    })
  } catch {
    return
  }
  await act(group.id, removeGroup)
  emit('update:modelValue', null)
}
</script>

<style scoped>
.groups-panel {
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-md, 12px);
  padding: 14px 18px;
  box-shadow: var(--q-shadow-xs);
}

.groups-heading {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  margin-bottom: 12px;
}

.heading-left {
  display: flex;
  align-items: center;
  gap: 8px;
  font-size: 13.5px;
  color: var(--q-text, #0f172a);
}

.heading-icon {
  width: 26px;
  height: 26px;
  border-radius: 7px;
  background: var(--q-primary-soft, #eff6ff);
  color: var(--q-primary, #2563eb);
  display: inline-flex;
  align-items: center;
  justify-content: center;
}

.groups-grid {
  display: grid;
  grid-template-columns: repeat(auto-fill, minmax(310px, 1fr));
  gap: 12px;
  max-height: 280px;
  overflow: auto;
}

.group-row {
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: 10px;
  padding: 12px 14px;
  background: var(--q-surface-muted, #f8fafc);
  display: flex;
  flex-direction: column;
  gap: 10px;
  transition: border-color 0.15s ease, background-color 0.15s ease;
}

.group-row.is-selected {
  border-color: var(--q-primary, #2563eb);
  background: #f5f9ff;
}

.group-top {
  display: flex;
  flex-direction: column;
  gap: 4px;
}

.group-info {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}

.group-name-btn {
  font-weight: 600;
  font-size: 13.5px;
  padding: 0;
  height: auto;
  white-space: normal;
  text-align: left;
  overflow-wrap: anywhere;
}

.group-stats {
  font-size: 12px;
  color: var(--q-text-secondary, #475569);
}

.group-progress {
  margin: 0;
}

.actions {
  display: flex;
  flex-wrap: wrap;
  gap: 6px;
}

.actions .el-button {
  margin-left: 0;
}
</style>
