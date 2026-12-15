<template>
  <div class="files-page">
    <div class="files-card">
      <!-- Top Path & Primary Actions -->
      <div class="files-header">
        <div class="path-bar">
          <el-button
            v-if="trail.length > 1"
            size="small"
            circle
            plain
            title="返回上级目录"
            @click="navigate(trail.length - 2)"
          >
            <el-icon><ArrowLeft /></el-icon>
          </el-button>
          <el-breadcrumb separator="/" class="file-breadcrumb">
            <el-breadcrumb-item v-for="(item, index) in trail" :key="item.id">
              <button
                type="button"
                class="crumb-btn"
                :class="{ 'is-current': index === trail.length - 1 }"
                @click="navigate(index)"
              >
                <el-icon v-if="index === 0" :size="14"><HomeFilled /></el-icon>
                <span>{{ item.name }}</span>
              </button>
            </el-breadcrumb-item>
          </el-breadcrumb>
        </div>

        <div class="toolbar-actions">
          <ShareDownload />
          <el-button :loading="loading" @click="load">
            <el-icon><Refresh /></el-icon>
            <span>刷新</span>
          </el-button>
        </div>
      </div>

      <!-- Search, Category Filter & Sort Bar -->
      <div class="filter-bar">
        <div class="category-pills">
          <button
            v-for="opt in categoryOptions"
            :key="opt.value"
            type="button"
            class="cat-pill"
            :class="{ active: categoryFilter === opt.value }"
            @click="categoryFilter = opt.value"
          >
            <span>{{ opt.label }}</span>
            <span class="cat-count tabular-nums">{{ categoryCount(opt.value) }}</span>
          </button>
        </div>

        <div class="search-sort-group">
          <el-input
            v-model="keyword"
            clearable
            size="default"
            placeholder="筛选当前目录文件名..."
            class="search-input"
          >
            <template #prefix>
              <el-icon><Search /></el-icon>
            </template>
          </el-input>

          <el-select v-model="sortBy" size="default" class="sort-select" aria-label="排序方式">
            <el-option value="default" label="默认排序" />
            <el-option value="name_asc" label="名称 A → Z" />
            <el-option value="size_desc" label="大小从大到小" />
            <el-option value="size_asc" label="大小从小到大" />
          </el-select>
        </div>
      </div>

      <!-- Contextual Batch Selection Bar -->
      <transition name="batch-bar">
        <div v-if="selected.length > 0" class="batch-bar">
          <div class="batch-summary">
            <span class="batch-badge tabular-nums">{{ selected.length }}</span>
            <span>
              已选择 <strong>{{ selected.length }}</strong> 项
              <template v-if="selectedFileBytes > 0">
                （文件总计 <span class="tabular-nums">{{ formatFileSize(selectedFileBytes) }}</span>）
              </template>
            </span>
          </div>
          <div class="batch-actions">
            <el-button
              type="primary"
              size="small"
              :loading="batchDownloading"
              :disabled="loading || creating !== null"
              @click="downloadSelected"
            >
              <el-icon><Download /></el-icon>
              <span>批量下载（{{ selected.length }}）</span>
            </el-button>
            <el-button
              size="small"
              type="primary"
              plain
              :disabled="loading || batchDownloading"
              @click="openShare(selected)"
            >
              <el-icon><Share /></el-icon>
              <span>分享选中（{{ selected.length }}）</span>
            </el-button>
            <el-button size="small" link @click="clearSelection">取消选择</el-button>
          </div>
        </div>
      </transition>

      <!-- Error Alert -->
      <div v-if="error" class="error-banner">
        <el-alert :title="error" type="error" :closable="false" show-icon>
          <template #default>
            <div class="error-actions">
              <el-button link type="primary" @click="$router.push('/quark/account')">前往账号管理</el-button>
              <el-button link @click="load">重试加载</el-button>
            </div>
          </template>
        </el-alert>
      </div>

      <!-- File Table -->
      <div class="table-wrap">
        <el-table
          ref="tableRef"
          :key="listingVersion"
          v-loading="loading"
          :data="displayedFiles"
          row-key="remote_id"
          class="files-table"
          @selection-change="selected = $event"
          @row-dblclick="open"
        >
          <el-table-column type="selection" width="46" />
          <el-table-column label="文件名" min-width="260">
            <template #default="{ row }">
              <div class="name-cell" @click="row.is_dir ? open(row) : undefined">
                <span
                  class="file-icon-badge"
                  :style="{
                    backgroundColor: getFileVisual(row.file_name, row.is_dir).bg,
                    color: getFileVisual(row.file_name, row.is_dir).color,
                  }"
                >
                  <el-icon :size="17">
                    <component :is="fileIcon(row)" />
                  </el-icon>
                </span>
                <div class="name-meta">
                  <el-button link class="name-trigger" @click.stop="open(row)">
                    <span class="filename">{{ row.file_name }}</span>
                  </el-button>
                  <el-tag v-if="queuedIds.has(row.remote_id)" type="success" size="small" effect="light">
                    已加入队列
                  </el-tag>
                </div>
              </div>
            </template>
          </el-table-column>

          <el-table-column label="类型" width="96" class-name="col-type">
            <template #default="{ row }">
              <span class="type-pill">{{ getFileVisual(row.file_name, row.is_dir).label }}</span>
            </template>
          </el-table-column>

          <el-table-column label="大小" width="126" align="right">
            <template #default="{ row }">
              <span class="size-text tabular-nums">{{ row.is_dir ? '—' : formatFileSize(row.size) }}</span>
            </template>
          </el-table-column>

          <el-table-column label="操作" width="240" align="right">
            <template #default="{ row }">
              <div class="row-actions">
                <el-button
                  v-if="!row.is_dir"
                  type="primary"
                  size="small"
                  plain
                  :loading="creating === row.remote_id"
                  :disabled="creating !== null || batchDownloading"
                  @click="download(row)"
                >
                  <el-icon><Download /></el-icon>
                  <span>下载</span>
                </el-button>
                <template v-else>
                  <el-button link size="small" @click="open(row)">打开</el-button>
                  <DirectoryDownload
                    :source="{ kind: 'personal', parent_id: currentParentId, remote_id: row.remote_id }"
                    :disabled="batchDownloading"
                  />
                </template>
                <el-button link type="primary" size="small" :disabled="loading" @click="openShare([row])">
                  分享
                </el-button>
              </div>
            </template>
          </el-table-column>

          <template #empty>
            <div class="empty-block">
              <el-empty
                :description="
                  keyword || categoryFilter !== 'all'
                    ? '当前筛选条件下没有匹配的文件'
                    : error
                      ? '无法读取网盘文件'
                      : '此目录暂无文件'
                "
                :image-size="84"
              >
                <el-button v-if="keyword || categoryFilter !== 'all'" @click="resetFilters">清空筛选</el-button>
              </el-empty>
            </div>
          </template>
        </el-table>
      </div>

      <!-- Footer Summary & Pagination -->
      <div class="files-footer">
        <div class="footer-stats tabular-nums">
          <span>本页共 {{ files.length }} 项</span>
          <span class="dot">·</span>
          <span>{{ folderCount }} 个文件夹</span>
          <span class="dot">·</span>
          <span>{{ fileCount }} 个文件</span>
          <template v-if="keyword || categoryFilter !== 'all'">
            <span class="dot">·</span>
            <span class="filtered-hint">已筛选显示 {{ displayedFiles.length }} 项</span>
          </template>
        </div>

        <div class="pagination">
          <el-button size="small" :disabled="page === 1 || loading" @click="changePage(-1)">上一页</el-button>
          <span class="page-indicator tabular-nums">第 {{ page }} 页</span>
          <el-button size="small" :disabled="files.length < 100 || loading" @click="changePage(1)">下一页</el-button>
        </div>
      </div>
    </div>

    <CreateShare v-model="sharing" :files="shareFiles" />
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, ref } from 'vue'
import { ElMessage, type TableInstance } from 'element-plus'
import { ArrowLeft, Box, Document, Download, Folder, Headset, HomeFilled, Picture, Refresh, Search, Share, Tickets, VideoPlay } from '@element-plus/icons-vue'
import ShareDownload from './ShareDownload.vue'
import DirectoryDownload from './DirectoryDownload.vue'
import CreateShare from './CreateShare.vue'
import { listFiles, createDownload, downloadDirectory, type FileEntry } from './api'
import { formatFileSize } from '@/api/utils'
import { getFileCategory, getFileVisual, type FileCategory } from './filePresentation'

const ICON_COMPONENTS: Record<string, unknown> = {
  Folder,
  VideoPlay,
  Picture,
  Headset,
  Box,
  Document,
  Tickets,
}
const fileIcon = (row: FileEntry) => ICON_COMPONENTS[getFileVisual(row.file_name, row.is_dir).icon] || Document

const trail = ref([{ id: '0', name: '全部文件' }])
const files = ref<FileEntry[]>([])
const page = ref(1)
const loading = ref(false)
const creating = ref<string | null>(null)
const batchDownloading = ref(false)
const error = ref('')
const selected = ref<FileEntry[]>([])
const queuedIds = ref(new Set<string>())
const listingVersion = ref(0)
const sharing = ref(false)
const shareFiles = ref<FileEntry[]>([])
const tableRef = ref<TableInstance>()

const keyword = ref('')
const categoryFilter = ref<'all' | FileCategory>('all')
const sortBy = ref<'default' | 'name_asc' | 'size_desc' | 'size_asc'>('default')

const categoryOptions: Array<{ value: 'all' | FileCategory; label: string }> = [
  { value: 'all', label: '全部' },
  { value: 'folder', label: '文件夹' },
  { value: 'video', label: '视频' },
  { value: 'image', label: '图片' },
  { value: 'document', label: '文档' },
  { value: 'archive', label: '压缩包' },
]

const currentParentId = computed(() => trail.value[trail.value.length - 1].id)
const folderCount = computed(() => files.value.filter(f => f.is_dir).length)
const fileCount = computed(() => files.value.filter(f => !f.is_dir).length)
const selectedFileBytes = computed(() =>
  selected.value.reduce((acc, item) => acc + (item.is_dir ? 0 : item.size), 0),
)

function categoryCount(value: 'all' | FileCategory) {
  if (value === 'all') return files.value.length
  return files.value.filter(f => getFileCategory(f.file_name, f.is_dir) === value).length
}

const displayedFiles = computed(() => {
  const q = keyword.value.trim().toLowerCase()
  const filtered = files.value.filter(item => {
    if (categoryFilter.value !== 'all' && getFileCategory(item.file_name, item.is_dir) !== categoryFilter.value) {
      return false
    }
    if (q && !item.file_name.toLowerCase().includes(q)) return false
    return true
  })

  if (sortBy.value === 'default') return filtered

  return [...filtered].sort((a, b) => {
    if (a.is_dir !== b.is_dir) return a.is_dir ? -1 : 1
    if (sortBy.value === 'name_asc') return a.file_name.localeCompare(b.file_name, 'zh-CN')
    if (sortBy.value === 'size_desc') return b.size - a.size || a.file_name.localeCompare(b.file_name, 'zh-CN')
    return a.size - b.size || a.file_name.localeCompare(b.file_name, 'zh-CN')
  })
})

function openShare(entries: FileEntry[]) {
  shareFiles.value = [...entries]
  sharing.value = true
}

function clearSelection() {
  tableRef.value?.clearSelection()
  selected.value = []
}

function resetFilters() {
  keyword.value = ''
  categoryFilter.value = 'all'
}

let requestId = 0

async function load() {
  const id = ++requestId
  selected.value = []
  listingVersion.value++
  loading.value = true
  try {
    const result = await listFiles(currentParentId.value, page.value)
    if (id === requestId) {
      files.value = result
      error.value = ''
    }
  } catch (e) {
    if (id === requestId) error.value = (e as Error).message
  } finally {
    if (id === requestId) loading.value = false
  }
}

function navigate(index: number) {
  trail.value = trail.value.slice(0, index + 1)
  page.value = 1
  resetFilters()
  void load()
}

function open(file: FileEntry) {
  if (file.is_dir) {
    trail.value.push({ id: file.remote_id, name: file.file_name })
    page.value = 1
    resetFilters()
    void load()
  }
}

function changePage(delta: number) {
  page.value += delta
  void load()
}

async function download(file: FileEntry) {
  if (creating.value || batchDownloading.value) return
  creating.value = file.remote_id
  try {
    await createDownload(file.remote_id)
    queuedIds.value.add(file.remote_id)
    ElMessage.success('已加入下载队列')
  } catch {
    /* API client displays errors. */
  } finally {
    creating.value = null
  }
}

async function downloadSelected() {
  if (batchDownloading.value || creating.value || !selected.value.length) return
  batchDownloading.value = true
  const parentId = currentParentId.value
  const targets = [...selected.value]
  let succeeded = 0
  try {
    for (const item of targets) {
      if (item.is_dir) {
        await downloadDirectory({ kind: 'personal', parent_id: parentId, remote_id: item.remote_id })
      } else {
        await createDownload(item.remote_id)
      }
      queuedIds.value.add(item.remote_id)
      succeeded++
    }
    ElMessage.success(`已将 ${succeeded} 项加入下载队列`)
    clearSelection()
  } catch {
    if (succeeded > 0) {
      ElMessage.warning(`已加入 ${succeeded} / ${targets.length} 项，其余项请检查下载管理后重试`)
    }
  } finally {
    batchDownloading.value = false
  }
}

onMounted(load)
</script>

<style scoped>
.files-page {
  height: 100%;
  padding: 20px 24px;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}

.files-card {
  flex: 1;
  min-height: 0;
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-lg, 16px);
  box-shadow: var(--q-shadow-sm);
  display: flex;
  flex-direction: column;
  overflow: hidden;
}

.files-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
  padding: 16px 20px;
  border-bottom: 1px solid var(--q-border, #e5eaf3);
  flex-wrap: wrap;
}

.path-bar {
  display: flex;
  align-items: center;
  gap: 10px;
  min-width: 0;
  flex: 1;
}

.file-breadcrumb {
  min-width: 0;
  overflow-x: auto;
  white-space: nowrap;
}

.crumb-btn {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  border: 0;
  background: transparent;
  padding: 4px 8px;
  border-radius: 6px;
  font-size: 13.5px;
  color: var(--q-text-secondary, #475569);
  cursor: pointer;
  transition: background-color 0.15s ease, color 0.15s ease;
}

.crumb-btn:hover {
  background: var(--q-surface-muted, #f8fafc);
  color: var(--q-primary, #2563eb);
}

.crumb-btn.is-current {
  color: var(--q-text, #0f172a);
  font-weight: 600;
}

.toolbar-actions {
  display: flex;
  align-items: center;
  gap: 10px;
  flex-shrink: 0;
}

.filter-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 12px 20px;
  background: var(--q-surface-muted, #f8fafc);
  border-bottom: 1px solid var(--q-border, #e5eaf3);
  flex-wrap: wrap;
}

.category-pills {
  display: flex;
  align-items: center;
  gap: 6px;
  overflow-x: auto;
  max-width: 100%;
}

.cat-pill {
  display: inline-flex;
  align-items: center;
  gap: 6px;
  padding: 5px 11px;
  border-radius: 999px;
  border: 1px solid transparent;
  background: transparent;
  color: var(--q-text-secondary, #475569);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  white-space: nowrap;
  transition: all 0.15s ease;
}

.cat-pill:hover {
  background: #e9eff8;
  color: var(--q-text, #0f172a);
}

.cat-pill.active {
  background: var(--q-surface, #ffffff);
  color: var(--q-primary, #2563eb);
  border-color: #bfdbfe;
  box-shadow: var(--q-shadow-xs);
  font-weight: 600;
}

.cat-count {
  font-size: 11px;
  color: var(--q-text-muted, #94a3b8);
}

.cat-pill.active .cat-count {
  color: var(--q-primary, #2563eb);
}

.search-sort-group {
  display: flex;
  align-items: center;
  gap: 10px;
}

.search-input {
  width: 220px;
}

.sort-select {
  width: 140px;
}

.batch-bar {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 10px 20px;
  background: #eff6ff;
  border-bottom: 1px solid #bfdbfe;
  flex-wrap: wrap;
}

.batch-summary {
  display: flex;
  align-items: center;
  gap: 10px;
  font-size: 13px;
  color: #1e3a8a;
}

.batch-badge {
  min-width: 22px;
  height: 22px;
  padding: 0 7px;
  border-radius: 999px;
  background: var(--q-primary, #2563eb);
  color: #ffffff;
  font-size: 12px;
  font-weight: 700;
  display: inline-flex;
  align-items: center;
  justify-content: center;
}

.batch-actions {
  display: flex;
  align-items: center;
  gap: 8px;
  flex-wrap: wrap;
}

.error-banner {
  padding: 12px 20px 0;
}

.error-actions {
  display: flex;
  gap: 12px;
  margin-top: 4px;
}

.table-wrap {
  flex: 1;
  min-height: 0;
  overflow: auto;
}

.files-table {
  width: 100%;
}

.name-cell {
  display: flex;
  align-items: center;
  gap: 12px;
  min-width: 0;
}

.file-icon-badge {
  width: 34px;
  height: 34px;
  border-radius: 9px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}

.name-meta {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
  flex-wrap: wrap;
}

.name-trigger {
  padding: 0;
  height: auto;
  justify-content: flex-start;
  color: var(--q-text, #0f172a);
}

.name-trigger:hover .filename {
  color: var(--q-primary, #2563eb);
}

.filename {
  font-size: 13.5px;
  font-weight: 500;
  white-space: normal;
  text-align: left;
  overflow-wrap: anywhere;
  line-height: 1.4;
}

.type-pill {
  font-size: 12px;
  color: var(--q-text-muted, #94a3b8);
}

.size-text {
  font-size: 13px;
  color: var(--q-text-secondary, #475569);
}

.row-actions {
  display: inline-flex;
  align-items: center;
  justify-content: flex-end;
  gap: 8px;
  flex-wrap: wrap;
}

.empty-block {
  padding: 36px 0;
}

.files-footer {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  padding: 12px 20px;
  border-top: 1px solid var(--q-border, #e5eaf3);
  background: var(--q-surface-muted, #f8fafc);
  flex-wrap: wrap;
}

.footer-stats {
  font-size: 12.5px;
  color: var(--q-text-secondary, #475569);
  display: flex;
  align-items: center;
  gap: 6px;
  flex-wrap: wrap;
}

.dot {
  color: var(--q-text-muted, #94a3b8);
}

.filtered-hint {
  color: var(--q-primary, #2563eb);
  font-weight: 500;
}

.pagination {
  display: flex;
  align-items: center;
  gap: 10px;
}

.page-indicator {
  font-size: 12.5px;
  color: var(--q-text-secondary, #475569);
  min-width: 58px;
  text-align: center;
}

@media (max-width: 768px) {
  .files-page {
    padding: 10px 12px;
  }

  .files-header,
  .filter-bar,
  .files-footer {
    padding: 12px 14px;
  }

  .search-sort-group {
    width: 100%;
  }

  .search-input {
    flex: 1;
    width: auto;
  }

  .sort-select {
    width: 128px;
  }

  :deep(.col-type) {
    display: none;
  }
}
</style>
