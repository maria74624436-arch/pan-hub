<template>
  <div class="files-container" :class="{ 'is-mobile': isMobile }">
    <div class="files-surface">
    <!-- 面包屑导航 -->
    <div class="breadcrumb-bar">
      <el-breadcrumb separator="/">
        <el-breadcrumb-item :class="{ 'is-last': pathParts.length === 0 }">
          <span class="crumb-link" @click="navigateToDir('')">
            <el-icon :size="14">
              <HomeFilled/>
            </el-icon>
            <span v-if="!isMobile">下载目录</span>
          </span>
        </el-breadcrumb-item>
        <el-breadcrumb-item
            v-for="(part, index) in pathParts"
            :key="getPathUpTo(index)"
            :class="{ 'is-last': index === pathParts.length - 1 }"
        >
          <span class="crumb-link" @click="navigateToDir(getPathUpTo(index))">{{ part }}</span>
        </el-breadcrumb-item>
      </el-breadcrumb>

      <!-- PC端工具栏 -->
      <div v-if="!isMobile" class="toolbar-buttons">
        <el-button
            v-if="selectedFiles.length > 0"
            type="danger"
            plain
            :loading="batchDeleting"
            @click="handleBatchDelete"
        >
          <el-icon><Delete /></el-icon>
          删除 ({{ selectedFiles.length }})
        </el-button>
        <el-button @click="refreshFileList">
          <el-icon><Refresh /></el-icon>
          刷新
        </el-button>
      </div>

      <!-- 移动端工具栏 -->
      <div v-else class="toolbar-buttons-mobile">
        <el-button circle @click="refreshFileList">
          <el-icon><Refresh /></el-icon>
        </el-button>
      </div>
    </div>

    <!-- 文件列表 -->
    <div
        class="file-list"
        :class="{ 'has-mobile-batch-bar': isMobile && selectedFiles.length > 0 }"
        ref="fileListRef"
        @scroll="handleScroll"
    >
      <!-- PC端表格视图 -->
      <el-table
          v-if="!isMobile"
          v-loading="loading"
          :data="fileList"
          style="width: 100%"
          @row-click="handleRowClick"
          @selection-change="handleSelectionChange"
          @sort-change="handleSortChange"
          :default-sort="{ prop: 'name', order: 'ascending' }"
          :row-class-name="getRowClassName"
      >
        <el-table-column type="selection" width="48" />
        <el-table-column label="文件名" min-width="380" prop="name" sortable="custom">
          <template #default="{ row }">
            <div class="file-name">
              <span
                  class="file-icon-badge"
                  :style="getFileBadge(row.name, row.entryType === 'directory').style"
              >
                <el-icon :size="17" class="file-icon">
                  <component :is="getFileBadge(row.name, row.entryType === 'directory').icon" />
                </el-icon>
              </span>
              <span class="file-name-text">{{ row.name }}</span>
            </div>
          </template>
        </el-table-column>

        <el-table-column label="大小" width="126" prop="size" sortable="custom" align="right">
          <template #default="{ row }">
            <span class="tabular-nums size-cell" v-if="row.entryType === 'file'">{{ formatFileSize(row.size) }}</span>
            <span class="size-cell is-muted" v-else>—</span>
          </template>
        </el-table-column>

        <el-table-column label="修改时间" width="176" prop="updatedAt" sortable="custom">
          <template #default="{ row }">
            <span class="tabular-nums time-cell">{{ formatTime(row.updatedAt) }}</span>
          </template>
        </el-table-column>
      </el-table>

      <!-- 移动端卡片视图 -->
      <div v-else class="mobile-file-list" v-loading="loading">
        <div
            v-for="item in fileList"
            :key="item.id"
            class="mobile-file-card"
            :class="{
              'is-folder': item.entryType === 'directory',
              'is-selected': isFileSelected(item),
            }"
            @click="handleRowClick(item)"
        >
          <el-checkbox
              class="file-card-checkbox"
              :model-value="isFileSelected(item)"
              @click.stop
              @change="() => toggleMobileSelect(item)"
          />
          <div class="file-card-main">
            <span
                class="file-icon-badge file-card-badge"
                :style="getFileBadge(item.name, item.entryType === 'directory').style"
            >
              <el-icon :size="19" class="file-card-icon">
                <component :is="getFileBadge(item.name, item.entryType === 'directory').icon" />
              </el-icon>
            </span>
            <div class="file-card-info">
              <div class="file-card-name">{{ item.name }}</div>
              <div class="file-card-meta tabular-nums">
                <div class="meta-row">
                  <span v-if="item.entryType === 'file'" class="meta-item">{{ formatFileSize(item.size) }}</span>
                  <span v-else class="meta-item">文件夹</span>
                  <span class="meta-item">{{ formatTime(item.updatedAt) }}</span>
                </div>
              </div>
            </div>
          </div>
        </div>
      </div>

      <!-- 加载更多提示 -->
      <div v-if="loadingMore" class="loading-more">
        <el-icon class="is-loading"><Loading /></el-icon>
        <span>加载中...</span>
      </div>
      <div v-else-if="!hasMore && fileList.length > 0" class="no-more">
        没有更多了
      </div>

      <!-- 空状态 -->
      <el-empty v-if="!loading && fileList.length === 0" description="当前目录为空"/>
    </div>
    </div>

    <!-- 移动端批量操作栏：吸底于底部导航上方 -->
    <div
        v-if="isMobile && selectedFiles.length > 0"
        class="mobile-batch-bar"
    >
      <div class="mobile-batch-bar__meta">
        <span class="mobile-batch-bar__count">已选 {{ selectedFiles.length }} 项</span>
        <el-button class="mobile-batch-bar__select-all" text type="primary" size="small" @click="selectAllLoaded">全选</el-button>
        <el-button class="mobile-batch-bar__clear" text size="small" @click="clearMobileSelection">取消</el-button>
      </div>
      <div class="mobile-batch-bar__actions">
        <el-button
            class="mobile-batch-bar__delete"
            size="small"
            type="danger"
            :loading="batchDeleting"
            @click="handleBatchDelete"
        >删除</el-button>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, onMounted, computed } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { listLocalFiles, deleteLocalFiles, type FileEntry, type SortField, type SortOrder } from '@/api/localFiles'
import { formatFileSize, formatTime } from '@/api/filesystem'
import { useIsMobile } from '@/utils/responsive'
import { getFileBadge } from '@/utils/filePresentation'

const isMobile = useIsMobile()

const loading = ref(false)
const loadingMore = ref(false)
const fileList = ref<FileEntry[]>([])
const currentPath = ref('')
const rootPath = ref('')
const currentPage = ref(0)
const hasMore = ref(true)
// 排序状态（服务端排序：name/size/updated_at + 升降序）
const sortField = ref<SortField>('name')
const sortOrder = ref<SortOrder>('asc')
const fileListRef = ref<HTMLElement | null>(null)
const selectedFiles = ref<FileEntry[]>([])
const batchDeleting = ref(false)

// 本地路径的分隔符随系统而定：Windows 是 \，类 Unix 是 /，两种都要能拆
const PATH_SEPARATOR_RE = /[\\/]/

const pathParts = computed(() => {
  if (!currentPath.value || currentPath.value === rootPath.value) return []
  const relative = currentPath.value.startsWith(rootPath.value)
      ? currentPath.value.slice(rootPath.value.length)
      : currentPath.value
  return relative.split(PATH_SEPARATOR_RE).filter(p => p)
})

function getPathUpTo(index: number): string {
  const parts = pathParts.value.slice(0, index + 1)
  // 沿用根目录自身的分隔符，避免在 Windows 下拼出 D:\root/a/b 这种混合路径
  const separator = rootPath.value.includes('\\') ? '\\' : '/'
  const root = rootPath.value.replace(/[\\/]+$/, '')
  return root + separator + parts.join(separator)
}

async function loadFiles(path: string, append: boolean = false) {
  if (append) {
    loadingMore.value = true
  } else {
    loading.value = true
    currentPage.value = 0
    hasMore.value = true
  }

  try {
    const page = append ? currentPage.value : 0
    const data = await listLocalFiles(path, page, 100, sortField.value, sortOrder.value)

    if (append) {
      fileList.value = [...fileList.value, ...data.entries]
    } else {
      fileList.value = data.entries
      currentPath.value = data.currentPath
      if (!rootPath.value) {
        rootPath.value = data.currentPath
      }
      // 与桌面端 el-table 换数据后清空勾选一致（含切目录 / 刷新 / 排序）
      selectedFiles.value = []
    }

    hasMore.value = data.hasMore
    currentPage.value = data.page
  } catch (error: any) {
    ElMessage.error(error.message || '加载本地文件列表失败')
  } finally {
    loading.value = false
    loadingMore.value = false
  }
}

// 表头排序变化（服务端排序，重新从第一页加载）
const LOCAL_SORT_PROP_MAP: Record<string, SortField> = {
  name: 'name',
  size: 'size',
  updatedAt: 'updated_at',
}
function handleSortChange({ prop, order }: { prop: string; order: 'ascending' | 'descending' | null }) {
  // order 为 null（取消排序）时回退到默认：文件名升序
  sortField.value = order ? (LOCAL_SORT_PROP_MAP[prop] ?? 'name') : 'name'
  sortOrder.value = order === 'descending' ? 'desc' : 'asc'
  loadFiles(currentPath.value)
}

async function loadNextPage() {
  if (loadingMore.value || !hasMore.value) return
  currentPage.value++
  await loadFiles(currentPath.value, true)
}

function handleScroll(event: Event) {
  const target = event.target as HTMLElement
  const { scrollTop, scrollHeight, clientHeight } = target
  if (scrollHeight - scrollTop - clientHeight < 100) {
    loadNextPage()
  }
}

function navigateToDir(path: string) {
  loadFiles(path || '')
}

function refreshFileList() {
  loadFiles(currentPath.value || '')
}

function handleRowClick(row: FileEntry) {
  if (row.entryType === 'directory') {
    navigateToDir(row.path)
  }
}

function getRowClassName({ row }: { row: FileEntry }) {
  return row.entryType === 'directory' ? 'directory-row' : ''
}

function handleSelectionChange(selection: FileEntry[]) {
  selectedFiles.value = selection
}

function isFileSelected(item: FileEntry): boolean {
  return selectedFiles.value.some((f) => f.id === item.id)
}

function toggleMobileSelect(item: FileEntry) {
  const index = selectedFiles.value.findIndex((f) => f.id === item.id)
  if (index === -1) {
    selectedFiles.value = [...selectedFiles.value, item]
  } else {
    selectedFiles.value = selectedFiles.value.filter((_, i) => i !== index)
  }
}

function selectAllLoaded() {
  selectedFiles.value = [...fileList.value]
}

function clearMobileSelection() {
  selectedFiles.value = []
}

async function handleBatchDelete() {
  if (selectedFiles.value.length === 0) return
  const count = selectedFiles.value.length
  const paths = selectedFiles.value.map(f => f.path)
  try {
    await ElMessageBox.confirm(
        `确定要删除选中的 ${count} 个文件/文件夹吗？此操作不可恢复！`,
        '确认删除',
        {
          confirmButtonText: '删除',
          cancelButtonText: '取消',
          type: 'warning',
          beforeClose: async (action, instance, done) => {
            if (action !== 'confirm') { done(); return }
            instance.confirmButtonLoading = true
            instance.confirmButtonText = '删除中...'
            try {
              const result = await deleteLocalFiles(paths)
              done()
              if (result.failed_paths.length > 0) {
                ElMessage.warning(`成功删除 ${result.deleted_count} 个，失败 ${result.failed_paths.length} 个`)
              } else {
                ElMessage.success(`成功删除 ${result.deleted_count} 个文件/文件夹`)
              }
              selectedFiles.value = []
              await refreshFileList()
            } catch (error: any) {
              done()
              ElMessage.error(error.message || '删除失败')
            } finally {
              instance.confirmButtonLoading = false
            }
          }
        }
    )
  } catch {
    // 用户取消
  }
}

onMounted(() => {
  loadFiles('')
})
</script>

<script lang="ts">
export { Folder, Document, Refresh, HomeFilled, Loading, Delete } from '@element-plus/icons-vue'
</script>

<style scoped lang="scss">
.files-container {
  width: 100%;
  height: 100%;
  padding: 16px 20px;
  display: flex;
  flex-direction: column;
  background: var(--app-bg);
}

.files-surface {
  flex: 1;
  min-height: 0;
  display: flex;
  flex-direction: column;
  background: var(--app-surface);
  border: 1px solid var(--app-border);
  border-radius: 14px;
  box-shadow: var(--app-shadow-xs);
  overflow: hidden;
}

.breadcrumb-bar {
  display: flex;
  justify-content: space-between;
  align-items: center;
  padding: 14px 20px;
  border-bottom: 1px solid var(--app-border-light);
  background: var(--app-surface);
  gap: 12px;

  // 同 FilesView：不依赖 :last-child 结构伪类，避免层级增删后分隔符残留 display:none（issue #149）
  :deep(.el-breadcrumb__item:not(.is-last) .el-breadcrumb__separator) {
    display: inline-block;
    color: var(--app-text-faint);
    margin: 0 5px;
  }

  :deep(.el-breadcrumb__item.is-last .el-breadcrumb__separator) {
    display: none;
  }

  // 点击热区放在层级文字上，分隔符不参与点击
  .crumb-link {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 4px 8px;
    border-radius: 7px;
    color: var(--app-text-secondary);
    font-weight: 500;
    transition: background-color 0.14s ease, color 0.14s ease;
  }

  :deep(.el-breadcrumb__item.is-last) .crumb-link {
    color: var(--app-text);
    font-weight: 600;
  }

  // 非当前层级的路径可点击跳转，给出手型指针与悬停高亮
  :deep(.el-breadcrumb__item:not(.is-last)) .crumb-link {
    cursor: pointer;

    &:hover {
      background: var(--app-surface-subtle);
      color: var(--app-primary);
    }
  }

  .toolbar-buttons {
    display: flex;
    gap: 8px;
    flex-shrink: 0;
  }

  .toolbar-buttons-mobile {
    display: flex;
    gap: 6px;
    flex-shrink: 0;
  }
}

.file-list {
  flex: 1;
  min-height: 0;
  padding: 0;
  overflow: auto;
}

.loading-more {
  display: flex;
  justify-content: center;
  align-items: center;
  gap: 8px;
  padding: 16px;
  color: var(--app-text-muted);
  font-size: 13px;
}

.no-more {
  text-align: center;
  padding: 16px;
  color: var(--app-text-faint);
  font-size: 12.5px;
}

.file-name {
  display: flex;
  align-items: center;
  gap: 11px;
  cursor: pointer;

  .file-name-text {
    font-weight: 500;
    color: var(--app-text);
    transition: color 0.14s ease;
  }

  .file-icon {
    flex-shrink: 0;
  }

  &:hover .file-name-text {
    color: var(--app-primary);
  }
}

.size-cell {
  font-size: 13px;
  color: var(--app-text-secondary);

  &.is-muted {
    color: var(--app-text-faint);
  }
}

.time-cell {
  font-size: 12.5px;
  color: var(--app-text-muted);
}

:deep(.directory-row) {
  cursor: pointer;
}

:deep(.el-table__row) {
  &:hover .file-name-text {
    color: var(--app-primary);
  }
}

.is-mobile {
  padding: 10px 12px;

  .files-surface {
    border-radius: 12px;
  }

  .breadcrumb-bar {
    padding: 11px 14px;
    flex-wrap: wrap;
  }

  .file-list {
    padding: 10px;
    background: var(--app-bg);

    &.has-mobile-batch-bar {
      padding-bottom: 128px;
    }
  }
}

.mobile-batch-bar {
  position: fixed;
  left: 0;
  right: 0;
  bottom: calc(58px + env(safe-area-inset-bottom, 0px));
  z-index: 1001;
  display: flex;
  flex-direction: column;
  gap: 8px;
  padding: 10px 12px;
  background: var(--app-surface);
  border-top: 1px solid var(--app-border);
  box-shadow: 0 -6px 18px rgba(15, 23, 42, 0.08);
  box-sizing: border-box;

  &__meta {
    display: flex;
    align-items: center;
    min-width: 0;
    gap: 4px;
  }

  &__count {
    font-size: 13px;
    font-weight: 600;
    color: var(--app-text);
    margin-right: 4px;
    flex-shrink: 0;
  }

  &__actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 6px;

    :deep(.el-button) {
      margin: 0;
    }
  }
}

.mobile-file-list {
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.mobile-file-card {
  display: flex;
  align-items: center;
  justify-content: space-between;
  padding: 12px 14px;
  background: var(--app-surface);
  border: 1px solid var(--app-border);
  border-radius: 12px;
  box-shadow: var(--app-shadow-xs);
  cursor: pointer;
  transition: background-color 0.15s ease, transform 0.15s ease;

  &:active {
    background: var(--app-surface-muted);
    transform: scale(0.99);
  }

  &.is-selected {
    background: var(--app-primary-soft);
    border-color: var(--app-primary);

    &.is-folder {
      background: var(--app-primary-soft);
    }
  }

  .file-card-checkbox {
    flex-shrink: 0;
    margin-right: 8px;
    height: 22px;
  }

  .file-card-main {
    display: flex;
    align-items: center;
    gap: 12px;
    flex: 1;
    min-width: 0;
  }

  .file-card-badge {
    width: 38px;
    height: 38px;
    border-radius: 10px;
  }

  .file-card-info {
    flex: 1;
    min-width: 0;
  }

  .file-card-name {
    font-size: 14.5px;
    font-weight: 600;
    color: var(--app-text);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
    margin-bottom: 3px;
  }

  // 分隔点写在每项的 ::before 里，整行左移一个分隔点宽度并裁掉溢出：
  // 行首（含窄屏换行后的新行行首）的分隔点落在裁剪区外，不会出现悬空的"·"
  .file-card-meta {
    font-size: 12px;
    color: var(--app-text-muted);
    overflow: hidden;

    .meta-row {
      display: flex;
      flex-wrap: wrap;
      margin-left: -13px;
    }

    .meta-item {
      white-space: nowrap;

      &::before {
        content: '·';
        display: inline-block;
        width: 13px;
        text-align: center;
        color: var(--app-text-faint);
      }
    }
  }
}

@media (max-width: 767px) {
  :deep(.el-dialog) {
    width: 92% !important;
    margin: 5vh auto !important;
  }
}
</style>
