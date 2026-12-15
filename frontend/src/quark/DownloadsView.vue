<template>
  <div class="downloads-page">
    <div class="downloads-inner">
      <!-- Top Metrics Dashboard -->
      <div class="metrics-strip">
        <div class="metric-card">
          <div class="metric-top">
            <span class="metric-label">实时下载速度</span>
            <span class="ws-pill" :class="online ? 'is-online' : 'is-polling'">
              <span class="ws-dot" />
              <span>{{ online ? '实时连接' : '轮询同步' }}</span>
            </span>
          </div>
          <div class="metric-value total-speed tabular-nums">
            {{ totalSpeed > 0 ? formatSpeed(totalSpeed) : activeCount > 0 ? '计算中...' : '0 B/s' }}
          </div>
          <div class="metric-sub tabular-nums">{{ activeCount }} 个任务进行中</div>
        </div>

        <div class="metric-card">
          <div class="metric-top">
            <span class="metric-label">并发调度槽位</span>
            <el-tag
              v-if="runtime?.member_file_limit"
              size="small"
              type="info"
              effect="plain"
              class="tabular-nums"
            >
              文件并行 {{ runtime.file_workers }} · 每文件 {{ runtime.range_workers || 1 }} 路
            </el-tag>
          </div>
          <div
            class="metric-value tabular-nums"
            :title="
              runtime?.member_file_limit
                ? `当前账号最多 ${runtime.member_file_limit} 个文件并行，配置上限 ${runtime.configured_file_workers || runtime.file_workers}；运行名额包括取链、下载、校验和发布`
                : '运行名额包括取链、下载、校验和发布'
            "
          >
            <template v-if="runtime">运行 {{ runtime.active_files }} / {{ runtime.file_workers }}</template>
            <template v-else>—</template>
          </div>
          <div class="slot-dots" v-if="runtime">
            <span
              v-for="idx in runtime.file_workers"
              :key="idx"
              class="slot-bar"
              :class="{ filled: idx <= runtime.active_files }"
            />
          </div>
        </div>

        <div class="metric-card metric-card-actions">
          <div class="metric-top">
            <span class="metric-label">队列操作</span>
            <span class="metric-sub tabular-nums">
              完成 {{ completedCount }} · 暂停 {{ pausedCount }} · 失败 {{ failedCount }}
            </span>
          </div>
          <div class="queue-action-row">
            <el-button size="default" @click="refresh">
              <el-icon><Refresh /></el-icon>
              <span>刷新</span>
            </el-button>
            <el-button
              size="default"
              type="warning"
              plain
              :disabled="busy.size > 0 || activeCount === 0"
              :loading="pausingAll"
              @click="pauseAll"
            >
              全部暂停
            </el-button>
            <el-button
              size="default"
              class="verify-button tabular-nums"
              :disabled="verifying || completedCount === 0"
              :loading="verifying"
              title="重新读取全部已完成文件并核对 SHA256/CRC64（启动时只检查文件是否存在、大小是否一致）"
              @click="startVerify"
            >
              {{ verifyLabel }}
            </el-button>
            <el-button
              v-if="verifying"
              size="default"
              link
              class="verify-cancel"
              :disabled="cancellingVerify"
              @click="cancelVerify"
            >
              取消
            </el-button>
          </div>
        </div>
      </div>

      <!-- Download Location Bar -->
      <DownloadLocationForm
        :location="location"
        :has-tasks="tasks.length > 0 || groups.length > 0"
        @changed="location = $event; refresh()"
      />

      <!-- Directory Task Groups -->
      <GroupPanel :groups="groups" v-model="groupFilter" @changed="onGroupChanged" />

      <!-- Filter & Search Toolbar -->
      <div class="status-filter-bar">
        <el-radio-group v-model="filter" size="default">
          <el-radio-button v-for="option in filters" :key="option.value" :value="option.value">
            {{ option.label }}
            <span class="status-count tabular-nums">{{ countFor(option.value) }}</span>
          </el-radio-button>
        </el-radio-group>

        <el-input
          v-model="keyword"
          clearable
          size="default"
          :placeholder="paged ? '在当前页中搜索文件名...' : '搜索任务文件名...'"
          class="task-search"
        >
          <template #prefix>
            <el-icon><Search /></el-icon>
          </template>
        </el-input>
      </div>

      <el-alert v-if="error" :title="error" type="error" :closable="false" show-icon />
      <div v-if="hiddenGroupFiles > 0" class="group-hint">
        另有 {{ hiddenGroupFiles }} 个目录任务组中的文件未在此列出，点击上方任务组名称查看
      </div>

      <!-- Task List -->
      <div class="task-container">
        <div v-if="paged && pageLoading && !displayed.length" class="empty-card">
          <el-empty description="正在加载目录任务..." :image-size="88" />
        </div>
        <div v-else-if="!displayed.length" class="empty-card">
          <el-empty
            :description="keyword || groupFilter || filter !== 'all' ? '当前筛选条件下没有匹配任务' : '暂无下载任务'"
            :image-size="88"
          >
            <el-button v-if="keyword || groupFilter || filter !== 'all'" @click="keyword = ''; groupFilter = null; filter = 'all'">重置筛选</el-button>
          </el-empty>
        </div>

        <div v-else class="task-list" role="table" aria-label="下载任务">
          <div class="task-list-head" role="row">
            <span role="columnheader">文件</span>
            <span role="columnheader">状态</span>
            <span role="columnheader">进度</span>
            <span role="columnheader">大小</span>
          </div>
          <div
            v-for="task in displayed"
            :key="task.id"
            :data-task-id="task.id"
            class="task-row"
            role="row"
            :class="[`status-${task.status}`, { 'task-active': active(task), 'is-busy': busy.has(task.id) }]"
          >
            <div class="task-name" :title="fullPath(task)">
              <span
                class="task-icon-badge"
                :style="{
                  backgroundColor: getFileVisual(task.filename, false).bg,
                  color: getFileVisual(task.filename, false).color,
                }"
              >
                <el-icon :size="13"><Document /></el-icon>
              </span>
              <div class="name-text">
                <div class="name-line">
                  <span class="filename">{{ task.filename }}</span>
                  <span v-if="folderOf(task)" class="task-path">{{ folderOf(task) }}</span>
                </div>
                <div v-if="task.error" class="task-error" :title="task.error">{{ task.error }}</div>
              </div>
            </div>

            <div class="task-meta">
              <span class="cell-status">
                <el-tag :type="tagType(task)" size="small" effect="light" disable-transitions>
                  {{ statusText(task) }}
                </el-tag>
              </span>

              <el-progress
                :percentage="percent(task)"
                :format="formatPercent"
                :stroke-width="4"
                :status="task.status === 'completed' ? 'success' : task.status === 'failed' ? 'exception' : undefined"
                class="task-progress"
              />

              <span class="cell-size tabular-nums">
                <template v-if="task.status === 'completed'">{{ formatFileSize(task.total_size) }}</template>
                <template v-else>
                  {{ formatFileSize(task.downloaded_size) }} / {{ formatFileSize(task.total_size) }}
                </template>
              </span>

            </div>

            <!-- No column of its own: revealed over the row end on hover/focus (always shown on touch). -->
            <div class="task-actions">
              <el-button
                v-if="active(task)"
                link
                size="small"
                :loading="busy.has(task.id)"
                @click="act(task, pause)"
              >
                <el-icon><VideoPause /></el-icon>暂停
              </el-button>
              <el-button
                v-if="task.status === 'paused' || task.status === 'failed'"
                link
                size="small"
                type="primary"
                :loading="busy.has(task.id)"
                @click="act(task, resume)"
              >
                <el-icon><VideoPlay /></el-icon>{{ task.status === 'failed' ? '重试' : '继续' }}
              </el-button>
              <el-button
                v-if="!task.group"
                link
                size="small"
                type="danger"
                :disabled="busy.has(task.id)"
                @click="deleteTask(task)"
              >
                <el-icon><Delete /></el-icon>删除
              </el-button>
            </div>
          </div>
        </div>
        <el-pagination
          v-if="paged && pageTotal > PAGE_SIZE"
          v-model:current-page="pageNo"
          class="group-pagination"
          layout="total, prev, pager, next"
          :total="pageTotal"
          :page-size="PAGE_SIZE"
          size="small"
          background
        />
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, onMounted, onUnmounted, watch } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { Delete, Document, Refresh, Search, VideoPause, VideoPlay } from '@element-plus/icons-vue'
import GroupPanel from './GroupPanel.vue'
import DownloadLocationForm from './DownloadLocation.vue'
import {
  getDownloadLocation,
  listDownloads,
  listGroups,
  getDownloadRuntime,
  groupActiveFiles,
  listGroupTasks,
  listTaskPage,
  pauseAllDownloads,
  pause,
  resume,
  remove,
  watchDownloads,
  statusText,
  getVerification,
  startVerification,
  cancelVerification,
  type DownloadLocation,
  type DownloadRuntime,
  type Group,
  type Task,
  type TaskFilter,
  type VerificationView,
} from './api'
import { formatFileSize, formatSpeed } from '@/api/utils'
import { getFileVisual } from '@/utils/filePresentation'
import { publishDownloadSummary } from './liveSummary'

const tasks = ref<Task[]>([])
const location = ref<DownloadLocation | null>(null)
const runtime = ref<DownloadRuntime | null>(null)
const pausingAll = ref(false)
const groups = ref<Group[]>([])
const groupFilter = ref<string | null>(null)
const keyword = ref('')
const busy = ref(new Set<string>())
const error = ref('')
const online = ref(false)
const speeds = ref<Record<string, number>>({})
const samples = new Map<string, { bytes: number; time: number }>()
let lastSnapshotAt = 0

const filters = [
  { value: 'all', label: '全部' },
  { value: 'active', label: '进行中' },
  { value: 'paused', label: '已暂停' },
  { value: 'completed', label: '已完成' },
  { value: 'failed', label: '失败' },
]
const filter = ref('all')

const active = (t: Task) => t.status === 'pending' || t.status === 'downloading'
const matches = (t: Task, value: string) => value === 'all' || (value === 'active' ? active(t) : t.status === value)

// Live snapshots carry standalone tasks plus only the running and failed children of groups,
// so counts combine standalone tasks with each group's summary.
const standalone = computed(() => tasks.value.filter(t => !t.group))
function countFor(value: string): number {
  const own = standalone.value.filter(t => matches(t, value)).length
  return groups.value.reduce((sum, g) => {
    if (value === 'all') return sum + g.total_files
    if (value === 'active') return sum + groupActiveFiles(g)
    if (value === 'paused') return sum + g.paused_files
    if (value === 'completed') return sum + g.completed_files
    if (value === 'failed') return sum + g.failed_files
    return sum
  }, own)
}
const activeCount = computed(() => countFor('active'))
const pausedCount = computed(() => countFor('paused'))
const completedCount = computed(() => countFor('completed'))
const failedCount = computed(() => countFor('failed'))

/** Group children counted by the current filter but absent from the live list. */
const hiddenGroupFiles = computed(() => {
  if (paged.value) return 0
  const listed = tasks.value.filter(t => t.group && matches(t, filter.value)).length
  return Math.max(0, countFor(filter.value) - standalone.value.filter(t => matches(t, filter.value)).length - listed)
})

// A selected group's children, and every task with a status the live snapshot omits
// (completed, paused, failed), are paged from the backend.
const PAGED_FILTERS = new Set(['completed', 'paused', 'failed'])
const paged = computed(() => !!groupFilter.value || PAGED_FILTERS.has(filter.value))
const PAGE_SIZE = 100
const pageNo = ref(1)
const pageItems = ref<Task[]>([])
const pageTotal = ref(0)
const pageLoading = ref(false)
let pageRequest = 0
let pageFetchedAt = 0
async function loadPage() {
  if (!paged.value) return
  const id = groupFilter.value
  const request = ++pageRequest
  pageLoading.value = true
  pageFetchedAt = performance.now()
  try {
    const status = filter.value as TaskFilter
    const offset = (pageNo.value - 1) * PAGE_SIZE
    const page = id ? await listGroupTasks(id, status, offset, PAGE_SIZE) : await listTaskPage(status, offset, PAGE_SIZE)
    if (request !== pageRequest) return
    pageItems.value = page.items
    pageTotal.value = page.total
  } catch {
    /* API client displays failures. */
  } finally {
    if (request === pageRequest) pageLoading.value = false
  }
}
watch([groupFilter, filter], () => {
  pageRequest++ // discard any page still loading for the previous selection
  pageItems.value = []
  pageTotal.value = 0
  if (pageNo.value !== 1) pageNo.value = 1
  else void loadPage()
})
watch(pageNo, () => void loadPage())
/** Keeps an open page current with live updates, at most every two seconds. */
function refreshPageSoon() {
  if (paged.value && performance.now() - pageFetchedAt > 2000) void loadPage()
}
const totalSpeed = computed(() =>
  Object.values(speeds.value).reduce((sum, value) => sum + (Number.isFinite(value) ? value : 0), 0),
)

const displayed = computed(() => {
  const q = keyword.value.trim().toLowerCase()
  if (paged.value) {
    // Live rows replace their paged copies so running children keep moving between fetches.
    const live = new Map(tasks.value.map(t => [t.id, t]))
    return pageItems.value
      .map(t => live.get(t.id) ?? t)
      .filter(t => !q || t.filename.toLowerCase().includes(q))
  }
  return tasks.value
    .filter(t => matches(t, filter.value) && (!q || t.filename.toLowerCase().includes(q)))
    .sort((a, b) => b.created_at - a.created_at || a.id.localeCompare(b.id))
})

const percent = (t: Task) =>
  t.status === 'completed' ? 100 : t.total_size > 0 ? Math.min(100, (100 * t.downloaded_size) / t.total_size) : 0
const formatPercent = (value: number) => `${value.toFixed(2)}%`
const downloading = (task: Task) => task.status === 'downloading' && task.phase === 'downloading'

function acceptTasks(snapshot: Task[]) {
  const now = performance.now()
  lastSnapshotAt = now
  const next: Record<string, number> = {}
  const ids = new Set(snapshot.map(task => task.id))
  for (const id of samples.keys()) if (!ids.has(id)) samples.delete(id)
  for (const task of snapshot) {
    if (!downloading(task)) {
      samples.delete(task.id)
      continue
    }
    const previous = samples.get(task.id)
    if (previous && now - previous.time < 500 && task.downloaded_size >= previous.bytes) {
      if (speeds.value[task.id] !== undefined) next[task.id] = speeds.value[task.id]
      continue
    }
    if (previous && task.downloaded_size >= previous.bytes) {
      next[task.id] = ((task.downloaded_size - previous.bytes) * 1000) / (now - previous.time)
    }
    samples.set(task.id, { bytes: task.downloaded_size, time: now })
  }
  speeds.value = next
  tasks.value = snapshot
  publishDownloadSummary(snapshot, next, online.value, groups.value)
  refreshPageSoon()
}

/** Where the file lives: group/share relative path, or the opaque ID for a single personal file. */
const fullPath = (t: Task) => t.group?.path ?? t.source.share?.path ?? t.filename
/** The containing folder shown after the name (empty for a top-level or personal file). */
function folderOf(t: Task): string {
  const path = t.group?.path ?? t.source.share?.path ?? ''
  const cut = path.lastIndexOf('/')
  return cut > 0 ? path.slice(0, cut) : ''
}

const tagType = (t: Task) =>
  t.status === 'completed' ? 'success' : t.status === 'failed' ? 'danger' : active(t) ? 'primary' : 'info'

let revision = 0

async function refresh() {
  const before = revision
  try {
    const [result, summary, capacity, directory] = await Promise.all([
      listDownloads(),
      listGroups(),
      getDownloadRuntime(),
      getDownloadLocation(),
    ])
    location.value = directory
    if (before === revision) {
      acceptTasks(result)
      groups.value = summary
      runtime.value = capacity
    }
    error.value = ''
  } catch (e) {
    error.value = (e as Error).message
  }
}

async function onGroupChanged() {
  await refresh()
  await loadPage()
}

async function act(task: Task, action: (id: string) => Promise<string>) {
  if (busy.value.has(task.id)) return
  busy.value.add(task.id)
  try {
    await action(task.id)
    await refresh()
    if (paged.value) await loadPage()
  } catch {
    /* API client displays errors. */
  } finally {
    busy.value.delete(task.id)
  }
}

async function deleteTask(task: Task) {
  try {
    await ElMessageBox.confirm('删除任务及其断点？已发布的本地文件会保留。', '删除下载任务', { type: 'warning' })
  } catch {
    return
  }
  await act(task, remove)
}

async function pauseAll() {
  if (pausingAll.value) return
  pausingAll.value = true
  try {
    await pauseAllDownloads()
    await refresh()
  } catch {
    /* API client displays errors. */
  } finally {
    pausingAll.value = false
  }
}

// Full verification of completed files runs server-side (minutes for tens of GB); the page
// polls it while visible and reports the outcome once it ends.
const VERIFY_POLL_MS = 2000
const VERIFY_MAX_MISSES = 5
const LISTED_VERIFY_FAILURES = 3
const verification = ref<VerificationView | null>(null)
const verifying = computed(() => verification.value?.state === 'running')
const cancellingVerify = ref(false)
const verifyLabel = computed(() => {
  const v = verification.value
  return v?.state === 'running' ? `校验中 ${v.checked}/${v.total}` : '校验已完成'
})
let verifyTimer: ReturnType<typeof setTimeout> | undefined
let verifyMisses = 0
let unmounted = false

function followVerification(view: VerificationView) {
  verification.value = view
  clearTimeout(verifyTimer)
  if (view.state === 'running') verifyTimer = setTimeout(pollVerification, VERIFY_POLL_MS)
}
async function pollVerification() {
  let view: VerificationView | null
  try {
    view = await getVerification()
    verifyMisses = 0
  } catch {
    // The run keeps going server-side; tolerate brief outages before giving up on it.
    if (unmounted) return
    if (++verifyMisses >= VERIFY_MAX_MISSES) {
      verification.value = null
      ElMessage.error('无法获取校验进度，校验仍在后台进行，可稍后刷新页面查看')
      return
    }
    verifyTimer = setTimeout(pollVerification, VERIFY_POLL_MS)
    return
  }
  if (unmounted) return
  if (!view) {
    verification.value = null // the service restarted; the run did not survive it
    return
  }
  followVerification(view)
  if (view.state !== 'running') {
    reportVerification(view)
    void refresh()
    if (paged.value) void loadPage()
  }
}
function reportVerification(v: VerificationView) {
  if (v.state === 'cancelled') {
    ElMessage.info(`已取消校验（已校验 ${v.checked}/${v.total}${v.failed ? `，${v.failed} 个不一致` : ''}）`)
    return
  }
  if (!v.failed) {
    ElMessage.success(`校验完成：${v.total} 个文件全部一致`)
    return
  }
  const shown = v.failures.slice(0, LISTED_VERIFY_FAILURES).join('、')
  const more = v.failed > LISTED_VERIFY_FAILURES ? ` 等 ${v.failed} 个` : ''
  const unsaved = v.unsaved ? `；其中 ${v.unsaved} 个状态未能保存，重启后仍显示已完成` : ''
  ElMessage({
    type: 'warning',
    duration: 0,
    showClose: true,
    message: `校验完成：${v.failed}/${v.total} 个文件内容不一致，已标记为失败，可在“失败”中重试：${shown}${more}${unsaved}`,
  })
}
async function startVerify() {
  if (verifying.value) return
  try {
    followVerification(await startVerification())
    verifyMisses = 0
  } catch {
    // Most likely already running (started elsewhere): follow that run. The client shows the error.
    const view = await getVerification().catch(() => null)
    if (view?.state === 'running' && !unmounted) followVerification(view)
  }
}
async function cancelVerify() {
  if (cancellingVerify.value) return
  cancellingVerify.value = true
  try {
    await cancelVerification()
  } catch {
    /* API client displays errors; the poll reports the final state. */
  } finally {
    cancellingVerify.value = false
  }
}

let stop: (() => void) | undefined
let polling: ReturnType<typeof setInterval> | undefined

onMounted(() => {
  void refresh()
  // Pick up a run started earlier (another tab, or before a reload).
  void getVerification()
    .then(view => {
      if (view?.state === 'running' && !unmounted) followVerification(view)
    })
    .catch(() => {})
  stop = watchDownloads(
    snapshot => {
      revision++
      acceptTasks(snapshot)
      error.value = ''
    },
    state => {
      online.value = state
      if (!state) {
        samples.clear()
        speeds.value = {}
      }
      publishDownloadSummary(tasks.value, speeds.value, state, groups.value)
    },
    summary => {
      groups.value = summary
      publishDownloadSummary(tasks.value, speeds.value, online.value, summary)
    },
    capacity => {
      runtime.value = capacity
    },
  )
  polling = setInterval(() => {
    if (samples.size && performance.now() - lastSnapshotAt > 4000) {
      samples.clear()
      speeds.value = {}
      publishDownloadSummary(tasks.value, {}, online.value, groups.value)
    }
    if (!online.value) void refresh()
  }, 2000)
})

onUnmounted(() => {
  unmounted = true
  stop?.()
  clearInterval(polling)
  clearTimeout(verifyTimer)
})
</script>

<style scoped>
.group-hint {
  font-size: 12px;
  color: var(--el-text-color-secondary, #909399);
  padding: 0 4px;
}

.group-pagination {
  justify-content: center;
  padding: 12px 0 4px;
}

.downloads-page {
  height: 100%;
  overflow: auto;
  padding: 20px 24px;
}

.downloads-inner {
  max-width: 1200px;
  margin: 0 auto;
  display: flex;
  flex-direction: column;
  gap: 16px;
}

.metrics-strip {
  display: grid;
  grid-template-columns: repeat(3, minmax(0, 1fr));
  gap: 14px;
}

.metric-card {
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-md, 12px);
  padding: 16px 18px;
  box-shadow: var(--q-shadow-xs);
  display: flex;
  flex-direction: column;
  gap: 8px;
}

.metric-top {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}

.metric-label {
  font-size: 12.5px;
  font-weight: 600;
  color: var(--q-text-secondary, #475569);
}

.metric-value {
  font-size: 22px;
  font-weight: 700;
  color: var(--q-text, #0f172a);
  letter-spacing: -0.02em;
  line-height: 1.2;
}

.metric-sub {
  font-size: 12px;
  color: var(--q-text-muted, #94a3b8);
}

.ws-pill {
  display: inline-flex;
  align-items: center;
  gap: 5px;
  padding: 2px 8px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
}

.ws-pill.is-online {
  background: var(--q-success-soft, #f0fdf4);
  color: var(--q-success, #16a34a);
}

.ws-pill.is-polling {
  background: var(--q-warning-soft, #fffbeb);
  color: var(--q-warning, #d97706);
}

.ws-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  background: currentColor;
}

.slot-dots {
  display: flex;
  gap: 6px;
  margin-top: 2px;
}

.slot-bar {
  flex: 1;
  height: 6px;
  border-radius: 999px;
  background: #e2e8f0;
  transition: background-color 0.2s ease;
}

.slot-bar.filled {
  background: var(--q-primary, #2563eb);
}

.queue-action-row {
  display: flex;
  align-items: center;
  gap: 10px;
  margin-top: auto;
  flex-wrap: wrap;
}

.queue-action-row .el-button {
  margin-left: 0;
}

.status-filter-bar {
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-md, 12px);
  padding: 12px 16px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  flex-wrap: wrap;
}

.status-count {
  margin-left: 4px;
  padding: 0 5px;
  border-radius: 8px;
  font-size: 11px;
  background: rgba(15, 23, 42, 0.07);
}

.task-search {
  width: 220px;
}

.empty-card {
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-lg, 16px);
  padding: 28px 16px;
}

/* Compact one-line rows: many files fit on screen and scan like a table. */
.task-list {
  --task-columns: minmax(0, 1fr) 68px 150px 132px;
  background: var(--q-surface, #ffffff);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-md, 12px);
  box-shadow: var(--q-shadow-xs);
}

.task-list-head,
.task-row {
  display: grid;
  grid-template-columns: var(--task-columns);
  align-items: center;
  column-gap: 12px;
  padding: 0 12px 0 14px;
}

.task-list-head {
  position: sticky;
  top: 0;
  z-index: 1;
  height: 34px;
  background: var(--q-surface-muted, #f8fafc);
  border-bottom: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-md, 12px) var(--q-radius-md, 12px) 0 0;
  font-size: 12px;
  font-weight: 600;
  color: var(--q-text-muted, #94a3b8);
}

.task-row {
  position: relative;
  min-height: 40px;
  padding-top: 5px;
  padding-bottom: 5px;
  border-bottom: 1px solid var(--q-border, #e5eaf3);
  box-shadow: inset 3px 0 0 transparent;
  transition: background-color 0.12s ease;
}

.task-row:last-child {
  border-bottom: 0;
  border-radius: 0 0 var(--q-radius-md, 12px) var(--q-radius-md, 12px);
}

.task-row:hover {
  background: var(--q-surface-hover, #f8fafc);
}

.task-row.task-active {
  box-shadow: inset 3px 0 0 var(--q-primary, #2563eb);
}

.task-row.status-failed {
  box-shadow: inset 3px 0 0 var(--q-danger, #dc2626);
}

.task-row.status-paused {
  box-shadow: inset 3px 0 0 var(--q-warning, #d97706);
}

.task-name {
  display: flex;
  align-items: center;
  gap: 8px;
  min-width: 0;
}

.task-icon-badge {
  width: 22px;
  height: 22px;
  border-radius: 6px;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}

.name-text {
  min-width: 0;
  flex: 1;
}

.name-line {
  display: flex;
  align-items: baseline;
  gap: 8px;
  min-width: 0;
  white-space: nowrap;
}

.filename {
  flex: 0 1 auto;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 13.5px;
  font-weight: 500;
  color: var(--q-text, #0f172a);
}

.task-path {
  flex: 1 1 0;
  min-width: 48px;
  overflow: hidden;
  text-overflow: ellipsis;
  font-size: 12px;
  color: var(--q-text-muted, #94a3b8);
}

.task-error {
  margin-top: 1px;
  overflow: hidden;
  text-overflow: ellipsis;
  white-space: nowrap;
  font-size: 12px;
  color: var(--q-danger, #dc2626);
}

/* Status, progress, size and speed are grid cells on wide screens (see the mobile override). */
.task-meta {
  display: contents;
}

.task-progress {
  min-width: 0;
}

.task-progress :deep(.el-progress__text) {
  min-width: 50px;
  font-size: 12px !important;
  color: var(--q-text-secondary, #475569);
}

.cell-size {
  font-size: 12.5px;
  color: var(--q-text-secondary, #475569);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.task-actions {
  position: absolute;
  top: 50%;
  right: 8px;
  transform: translateY(-50%);
  display: flex;
  gap: 10px;
  padding: 2px 6px 2px 28px;
  white-space: nowrap;
  background: linear-gradient(to right, transparent, var(--q-surface-hover, #f8fafc) 24px);
  opacity: 0;
  pointer-events: none;
  transition: opacity 0.12s ease;
}

.task-row:hover .task-actions,
.task-row:focus-within .task-actions,
.task-row.is-busy .task-actions {
  opacity: 1;
  pointer-events: auto;
}

.task-actions .el-button {
  margin-left: 0;
}

/* Touch screens cannot hover: keep the controls visible at the end of the row. */
@media (hover: none) {
  .task-row {
    grid-template-columns: var(--task-columns) auto;
  }

  .task-actions {
    position: static;
    transform: none;
    padding: 0;
    background: none;
    opacity: 1;
    pointer-events: auto;
  }
}

@media (max-width: 960px) {
  .metrics-strip {
    grid-template-columns: 1fr;
  }
}

@media (max-width: 768px) {
  .downloads-page {
    padding: 12px;
  }

  .task-list-head {
    display: none;
  }

  /* Two short lines per file: name + actions, then status/progress/size. */
  .task-row {
    grid-template-columns: minmax(0, 1fr) auto;
    row-gap: 4px;
    padding-top: 7px;
    padding-bottom: 7px;
  }

  .task-actions {
    grid-column: 2;
    grid-row: 1;
  }

  .task-meta {
    grid-column: 1 / -1;
    grid-row: 2;
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 2px 10px;
    padding-left: 30px;
    min-width: 0;
  }

  .task-progress {
    flex: 1 1 80px;
  }

  /* Wrap to a further line instead of truncating the size on narrow screens. */
  .cell-size {
    flex-shrink: 0;
    overflow: visible;
  }

  .task-search {
    width: 100%;
  }
}
</style>
