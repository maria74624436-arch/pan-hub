<template>
  <el-button type="primary" @click="visible = true">
    <el-icon><Link /></el-icon>
    <span>分享链接下载</span>
  </el-button>

  <el-dialog
    class="quark-overlay"
    v-model="visible"
    title="分享链接下载"
    top="5vh"
    width="min(920px, 96vw)"
    :close-on-click-modal="!busy"
    :show-close="!busy"
    :close-on-press-escape="!busy"
    @closed="reset"
  >
    <div class="share-paste-box">
      <el-form label-position="top" @submit.prevent="recognize">
        <el-form-item label="口令、链接或分享文案">
          <el-input
            v-model="text"
            type="textarea"
            :rows="3"
            maxlength="16384"
            :disabled="busy"
            placeholder="粘贴夸克口令、分享链接或整段分享文案；支持一次粘贴多个链接"
          />
        </el-form-item>
        <div class="recognition-controls">
          <el-form-item label="提取码（可选）" class="passcode-field">
            <el-input
              v-model="passcode"
              maxlength="4"
              show-password
              autocomplete="off"
              :disabled="busy"
              placeholder="链接或文案中已包含则无需填写"
            />
          </el-form-item>
          <el-button
            native-type="submit"
            type="primary"
            :loading="recognizing"
            :disabled="busy || !text.trim()"
            class="recognize-btn"
          >
            识别并读取文件
          </el-button>
        </div>
      </el-form>
      <p class="hint">免转存直接下载。勾选文件后确认下载，或点击“下载目录”直接下载整个文件夹，保存到当前账号默认目录。</p>
    </div>

    <el-alert v-if="error" :title="error" type="error" :closable="false" class="share-alert" />

    <template v-if="shares.length">
      <div class="share-browser">
        <div class="share-picker">
          <span class="picker-label">已识别分享（{{ shares.length }}）</span>
          <el-select v-model="currentUrl" :disabled="busy" @change="selectShare">
            <el-option
              v-for="share in shares"
              :key="share.url"
              :value="share.url"
              :label="share.url + (share.error ? '（需要检查）' : share.has_passcode ? '（已验证提取码）' : '')"
            />
          </el-select>
        </div>

        <div class="share-trail">
          <el-breadcrumb separator="/">
            <el-breadcrumb-item v-for="(path, index) in trail" :key="path">
              <el-button link :disabled="busy" @click="navigate(index)">
                {{ index === 0 ? '分享根目录' : path.split('/').pop() }}
              </el-button>
            </el-breadcrumb-item>
          </el-breadcrumb>
        </div>

        <el-table
          :key="listingVersion"
          ref="table"
          v-loading="loading"
          :data="entries"
          row-key="path"
          max-height="360"
          border
          @selection-change="selected = $event"
          @row-dblclick="openFolder"
        >
          <el-table-column type="selection" width="44" :selectable="selectable" />
          <el-table-column label="文件名" min-width="200">
            <template #default="{ row }">
              <div class="share-entry-cell">
                <el-button v-if="row.is_dir" link :disabled="busy" @click="openFolder(row)">
                  <el-icon class="folder-icon"><Folder /></el-icon>
                  <span class="filename">{{ row.name }}</span>
                </el-button>
                <span v-else class="filename">{{ row.name }}</span>
                <el-tag v-if="submitted.has(submittedKey(row.path))" type="success" size="small" effect="light">
                  已加入队列
                </el-tag>
              </div>
            </template>
          </el-table-column>
          <el-table-column label="大小" width="114" align="right">
            <template #default="{ row }">
              <span class="tabular-nums">{{ row.is_dir ? '—' : formatFileSize(row.size) }}</span>
            </template>
          </el-table-column>
          <el-table-column label="操作" width="114" align="right">
            <template #default="{ row }">
              <DirectoryDownload
                v-if="row.is_dir"
                :disabled="busy"
                :source="{ kind: 'share', url: currentUrl, path: row.path }"
              />
            </template>
          </el-table-column>
        </el-table>

        <div class="share-pagination">
          <el-button size="small" :disabled="busy || page === 1" @click="changePage(-1)">上一页</el-button>
          <span class="tabular-nums">第 {{ page }} 页</span>
          <el-button size="small" :disabled="busy || !hasMore || page >= 100" @click="changePage(1)">下一页</el-button>
        </div>
      </div>
    </template>

    <template #footer>
      <div class="dialog-footer-bar">
        <span class="selection-count tabular-nums">已选 {{ selected.length }} 个文件</span>
        <div class="footer-btns">
          <el-button :disabled="busy" @click="visible = false">关闭</el-button>
          <el-button type="primary" :disabled="busy || !selected.length" :loading="creating" @click="downloadSelected">
            确认下载
          </el-button>
        </div>
      </div>
    </template>
  </el-dialog>
</template>

<script setup lang="ts">
import { computed, nextTick, onUnmounted, ref, watch } from 'vue'
import { ElMessage, type TableInstance } from 'element-plus'
import { Folder, Link } from '@element-plus/icons-vue'
import DirectoryDownload from './DirectoryDownload.vue'
import { browseShare, createShareDownload, recognizeShares, type RecognizedShare, type ShareEntry } from './api'
import { formatFileSize } from '@/api/utils'

const visible = ref(false)
const text = ref('')
const passcode = ref('')
const shares = ref<RecognizedShare[]>([])
const currentUrl = ref('')
const entries = ref<ShareEntry[]>([])
const selected = ref<ShareEntry[]>([])
const submitted = ref(new Set<string>())
const table = ref<TableInstance>()
const listingVersion = ref(0)
const trail = ref([''])
const page = ref(1)
const hasMore = ref(false)
const recognizing = ref(false)
const loading = ref(false)
const creating = ref(false)
const busy = computed(() => recognizing.value || loading.value || creating.value)
const error = ref('')
let disposed = false

onUnmounted(() => {
  disposed = true
})

const submittedKey = (path: string) => `${currentUrl.value}\n${path}`
const selectable = (row: ShareEntry) => !row.is_dir && !busy.value && !submitted.value.has(submittedKey(row.path))

function clearListing() {
  entries.value = []
  selected.value = []
  hasMore.value = false
  table.value?.clearSelection()
  listingVersion.value++
}

function reset() {
  text.value = ''
  passcode.value = ''
  shares.value = []
  currentUrl.value = ''
  trail.value = ['']
  page.value = 1
  submitted.value.clear()
  error.value = ''
  clearListing()
}

watch([text, passcode], () => {
  shares.value = []
  currentUrl.value = ''
  clearListing()
  error.value = ''
})

async function recognize() {
  if (busy.value || !text.value.trim()) return
  recognizing.value = true
  error.value = ''
  clearListing()
  shares.value = []
  try {
    const result = await recognizeShares(text.value, passcode.value.trim() || undefined)
    if (disposed) return
    if (!result.shares.length) throw new Error('未找到可访问的分享')
    shares.value = result.shares
    currentUrl.value = (result.shares.find(share => !share.error) || result.shares[0]).url
    trail.value = ['']
    page.value = 1
    await load()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    recognizing.value = false
  }
}

async function load() {
  loading.value = true
  clearListing()
  error.value = ''
  const current = shares.value.find(share => share.url === currentUrl.value)
  try {
    if (current?.error) throw new Error(current.error)
    const result = await browseShare(currentUrl.value, trail.value[trail.value.length - 1], page.value)
    if (disposed) return
    entries.value = result.entries
    hasMore.value = result.has_more
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    loading.value = false
  }
}

async function selectShare() {
  trail.value = ['']
  page.value = 1
  await load()
}

async function navigate(index: number) {
  if (busy.value) return
  trail.value = trail.value.slice(0, index + 1)
  page.value = 1
  await load()
}

async function openFolder(entry: ShareEntry) {
  if (busy.value || !entry.is_dir) return
  trail.value.push(entry.path)
  page.value = 1
  await load()
}

async function changePage(delta: number) {
  if (busy.value) return
  page.value += delta
  await load()
}

async function downloadSelected() {
  if (busy.value || !selected.value.length) return
  creating.value = true
  error.value = ''
  const pending = [...selected.value].filter(entry => !entry.is_dir && !submitted.value.has(submittedKey(entry.path)))
  let added = 0
  try {
    for (const entry of pending) {
      if (disposed) return
      await createShareDownload({ url: currentUrl.value, path: entry.path })
      submitted.value.add(submittedKey(entry.path))
      added++
    }
    if (!disposed) ElMessage.success(`已将 ${added} 个文件加入下载队列`)
  } catch (e) {
    error.value = `已加入 ${added} 个文件；${(e as Error).message}。请检查下载列表后再重试剩余项。`
  } finally {
    creating.value = false
    table.value?.clearSelection()
    await nextTick()
    if (!disposed) {
      for (const entry of pending) {
        if (!submitted.value.has(submittedKey(entry.path))) table.value?.toggleRowSelection(entry, true)
      }
    }
  }
}
</script>

<style scoped>
.share-paste-box {
  background: var(--q-surface-muted, #f8fafc);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: 12px;
  padding: 16px;
}

.hint {
  color: var(--q-text-muted, #94a3b8);
  font-size: 12px;
  margin: 4px 0 0;
  line-height: 1.6;
}

.recognition-controls {
  display: flex;
  align-items: flex-end;
  gap: 12px;
}

.passcode-field {
  flex: 1;
  max-width: 360px;
  margin-bottom: 0;
}

.recognize-btn {
  flex-shrink: 0;
}

.share-alert {
  margin-top: 14px;
}

.share-browser {
  margin-top: 16px;
}

.share-picker {
  display: flex;
  align-items: center;
  gap: 12px;
  margin-bottom: 12px;
}

.picker-label {
  flex-shrink: 0;
  font-size: 13px;
  font-weight: 600;
  color: var(--q-text-secondary, #475569);
}

.share-picker .el-select {
  flex: 1;
  min-width: 0;
}

.share-trail {
  margin: 0 0 12px;
  padding: 8px 12px;
  border-radius: 8px;
  background: var(--q-surface-muted, #f8fafc);
  overflow-wrap: anywhere;
}

.share-trail .el-button {
  white-space: normal;
}

.share-entry-cell {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.folder-icon {
  color: #d97706;
  margin-right: 4px;
}

.filename {
  overflow-wrap: anywhere;
}

.share-pagination {
  display: flex;
  align-items: center;
  justify-content: flex-end;
  gap: 10px;
  margin-top: 12px;
  font-size: 12.5px;
  color: var(--q-text-secondary, #475569);
}

.dialog-footer-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  width: 100%;
}

.selection-count {
  color: var(--q-text-secondary, #475569);
  font-size: 13px;
  font-weight: 500;
}

.footer-btns {
  display: flex;
  gap: 8px;
}

@media (max-width: 600px) {
  .recognition-controls {
    flex-wrap: wrap;
  }

  .passcode-field {
    flex-basis: 100%;
    max-width: none;
  }

  .recognize-btn {
    width: 100%;
  }

  .share-picker {
    flex-direction: column;
    align-items: stretch;
  }
}
</style>
