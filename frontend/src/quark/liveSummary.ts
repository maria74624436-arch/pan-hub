import { ref } from 'vue'
import { groupActiveFiles, type Group, type Task } from './api'

/**
 * Lightweight reactive download summary shared between DownloadsView and QuarkLayout
 * without requiring Pinia inside isolated component unit tests.
 */
export const liveActiveCount = ref(0)
export const liveFailedCount = ref(0)
export const liveTotalSpeed = ref(0)
export const liveWsOnline = ref(false)

export function publishDownloadSummary(
  tasks: Task[],
  speeds: Record<string, number> = {},
  online?: boolean,
  groups?: Group[],
) {
  let active = 0
  let failed = 0
  // With group summaries, grouped children are counted from them (snapshots omit most children).
  for (const t of groups ? tasks.filter(task => !task.group) : tasks) {
    if (t.status === 'pending' || t.status === 'downloading') active++
    else if (t.status === 'failed') failed++
  }
  for (const g of groups ?? []) {
    active += groupActiveFiles(g)
    failed += g.failed_files
  }
  liveActiveCount.value = active
  liveFailedCount.value = failed
  liveTotalSpeed.value = Object.values(speeds).reduce((sum, v) => sum + (Number.isFinite(v) ? v : 0), 0)
  if (online !== undefined) liveWsOnline.value = online
}
