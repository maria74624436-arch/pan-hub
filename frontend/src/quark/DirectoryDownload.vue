<template>
  <span class="directory-download">
    <el-button
      link
      :type="added ? 'success' : 'primary'"
      :disabled="disabled || busy || added"
      :loading="busy"
      :title="error || undefined"
      @click="download"
    >
      {{ label }}
    </el-button>
    <el-button v-if="busy && jobId" link type="info" class="scan-cancel" @click="cancel">取消</el-button>
  </span>
</template>

<script setup lang="ts">
import { computed, ref } from 'vue'
import { ElMessage } from 'element-plus'
import {
  cancelDirectoryScan,
  createGroup,
  getDirectoryScan,
  startDirectoryScan,
  type DirectorySource,
  type ScanJob,
} from './api'

const POLL_MS = 1000
const MAX_POLL_MISSES = 5
const props = defineProps<{ source: DirectorySource; disabled?: boolean }>()
const busy = ref(false)
const error = ref('')
const addedSource = ref('')
const jobId = ref('')
const scanned = ref(0)
const added = computed(() => addedSource.value === JSON.stringify(props.source))
const label = computed(() => {
  if (added.value) return '已加入下载'
  if (!busy.value) return '下载目录'
  return scanned.value > 0 ? `正在扫描 · ${scanned.value} 个文件` : '正在整理目录'
})
const sleep = (ms: number) => new Promise(resolve => setTimeout(resolve, ms))

/**
 * One click: scan in the background (large trees take minutes), then queue the whole plan.
 * This continues after the row unmounts (e.g. the user opens another folder meanwhile): the
 * click asked for the download, and the scan's plan is only retained server-side.
 */
async function download() {
  if (props.disabled || busy.value || added.value) return
  const source = { ...props.source }
  const key = JSON.stringify(source)
  busy.value = true
  error.value = ''
  scanned.value = 0
  try {
    jobId.value = await startDirectoryScan(source)
    let job: ScanJob
    let misses = 0
    for (;;) {
      try {
        job = await getDirectoryScan(jobId.value)
        misses = 0
      } catch (e) {
        // A brief network failure must not abandon a scan that keeps running server-side.
        if (++misses >= MAX_POLL_MISSES) throw e
        await sleep(POLL_MS)
        continue
      }
      if (job.state !== 'scanning') break
      scanned.value = job.files
      await sleep(POLL_MS)
    }
    if (job.state === 'cancelled') {
      ElMessage.info('已取消目录扫描')
      return
    }
    if (job.state === 'failed' || !job.plan) throw new Error(job.error || '目录扫描失败')
    jobId.value = ''
    await createGroup(job.plan.plan_id)
    addedSource.value = key
    ElMessage.success(`整个目录（${job.plan.total_files} 个文件）已加入下载队列，可在下载管理中查看进度`)
  } catch (e) {
    error.value = (e as Error).message
    ElMessage.error(error.value)
  } finally {
    busy.value = false
    jobId.value = ''
  }
}

async function cancel() {
  if (!jobId.value) return
  try {
    await cancelDirectoryScan(jobId.value)
  } catch {
    /* API client displays failures; the poll loop reports the final state. */
  }
}
</script>

<style scoped>
.directory-download {
  display: inline-flex;
  align-items: center;
  gap: 4px;
}
.scan-cancel {
  margin-left: 0;
}
</style>
