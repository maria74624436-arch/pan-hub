import { quarkClient as apiClient, quarkSilentClient, getWebAuthAccessToken, QUARK_API_BASE } from './http'
import { ensureAccountContext } from './context'

/** For background polls: a missed poll is retried, so it should not raise a toast every time. */

export type Status = 'pending' | 'downloading' | 'paused' | 'completed' | 'failed'
export type Phase = 'resolving' | 'downloading' | 'verifying' | 'publishing'
export interface ShareRef { url: string; path: string }
export interface Task {
  id: string
  source: { provider: 'quark'; credential_ref: string; remote_id: string; share?: ShareRef }
  filename: string
  group?: { id: string; path: string; expected_size: number; api_md5: string | null } | null
  total_size: number
  downloaded_size: number
  received_bytes: number
  verification_bytes: number
  status: Status
  phase: Phase
  created_at: number
  error: string | null
  receipt: { sha256: string; crc64: string; bytes: number } | null
}
export interface FileEntry { remote_id: string; file_name: string; size: number; is_dir: boolean }
export function listFiles(parent: string, page: number): Promise<FileEntry[]> { return apiClient.get('/files', { params: { parent, page } }) }
export function createDownload(remote_id: string): Promise<string> { return apiClient.post('/downloads', { remote_id }) }
export function createShareDownload(share: ShareRef): Promise<string> { return apiClient.post('/downloads/share', share) }
export interface ShareLinkRequest { request_id: string; fids: string[]; title: string; expired_type: number; protection: 'public' | 'random' | 'custom'; passcode?: string }
export interface ShareLinkView { id: string; state: 'pending' | 'command_failed' | 'completed' | 'failed' | 'unconfirmed' | 'revoked'; result: { url: string; passcode: string | null; expired_type: number; expires_at: number | null; title: string; text: string; command: string | null } | null; message: string | null; can_revoke: boolean }
export function createShareLink(value: ShareLinkRequest): Promise<ShareLinkView> { return apiClient.post('/share-links', value, { timeout: 40000 }) }
export function shareLinkStatus(id: string): Promise<ShareLinkView> { return apiClient.get(`/share-links/${encodeURIComponent(id)}`, { timeout: 110000 }) }
export function revokeShareLink(id: string): Promise<ShareLinkView> { return apiClient.delete(`/share-links/${encodeURIComponent(id)}`, { timeout: 40000 }) }
export interface RecognizedShare { url: string; has_passcode: boolean; error: string | null }
export interface ShareRecognition { shares: RecognizedShare[] }
export interface ShareEntry { name: string; path: string; is_dir: boolean; size: number }
export interface SharePage { entries: ShareEntry[]; has_more: boolean }
export function recognizeShares(text: string, passcode?: string): Promise<ShareRecognition> { return apiClient.post('/shares/recognize', { text, passcode: passcode || undefined }, { timeout: 95000 }) }
export function browseShare(url: string, path: string, page: number): Promise<SharePage> { return apiClient.post('/shares/browse', { url, path, page }, { timeout: 95000 }) }
export type DirectorySource = { kind: 'personal'; parent_id: string; remote_id: string } | { kind: 'share'; url: string; path: string }
export interface Group { id: string; name: string; total_files: number; total_bytes: number; downloaded_bytes: number; completed_files: number; failed_files: number; paused_files: number; status: Status }
/** Children of a group still queued or running (not completed, failed or paused). */
export const groupActiveFiles = (g: Group) => Math.max(0, g.total_files - g.completed_files - g.failed_files - g.paused_files)
export function downloadDirectory(source: DirectorySource): Promise<string> { return apiClient.post('/download-groups/directory', source, { timeout: 130000 }) }
export interface PlanSummary { plan_id: string; root_name: string; total_files: number; total_directories: number; total_bytes: number }
export interface ScanJob { id: string; state: 'scanning' | 'ready' | 'failed' | 'cancelled'; files: number; lists: number; elapsed_secs: number; plan: PlanSummary | null; error: string | null }
/** Large directories are scanned in the background; poll the job, then confirm its plan. */
export function startDirectoryScan(source: DirectorySource): Promise<string> { return apiClient.post('/download-groups/scans', source) }
export function getDirectoryScan(id: string): Promise<ScanJob> { return apiClient.get(`/download-groups/scans/${encodeURIComponent(id)}`) }
export function cancelDirectoryScan(id: string): Promise<string> { return apiClient.delete(`/download-groups/scans/${encodeURIComponent(id)}`) }
export function createGroup(plan_id: string): Promise<string> { return apiClient.post('/download-groups', { plan_id }, { timeout: 130000 }) }
export type TaskFilter = 'all' | 'active' | 'paused' | 'completed' | 'failed'
export interface GroupTaskPage { total: number; offset: number; items: Task[] }
/** Live snapshots carry only running and failed group children; the rest are paged here. */
/** Every task (standalone and grouped) with a status, newest first: for statuses the live snapshot omits. */
export function listTaskPage(status: TaskFilter, offset: number, limit = 100): Promise<GroupTaskPage> { return apiClient.get('/download-tasks', { params: { status, offset, limit } }) }
export function listGroupTasks(id: string, status: TaskFilter, offset: number, limit = 100): Promise<GroupTaskPage> { return apiClient.get(`/download-groups/${encodeURIComponent(id)}/tasks`, { params: { status, offset, limit } }) }
export function listGroups(): Promise<Group[]> { return apiClient.get('/download-groups') }
export function pauseGroup(id: string): Promise<string> { return apiClient.post(`/download-groups/${encodeURIComponent(id)}/pause`) }
export function resumeGroup(id: string, retry_failed = false): Promise<string> { return apiClient.post(`/download-groups/${encodeURIComponent(id)}/resume`, { retry_failed }) }
export function removeGroup(id: string): Promise<string> { return apiClient.delete(`/download-groups/${encodeURIComponent(id)}`) }
export interface DownloadRuntime { file_workers: number; active_files: number; range_workers?: number; configured_file_workers?: number; member_file_limit?: number }
export function getDownloadRuntime(): Promise<DownloadRuntime> { return apiClient.get('/download-runtime') }
export interface DownloadLocation { path: string; allowed_root: string | null; can_change: boolean }
export function getDownloadLocation(): Promise<DownloadLocation> { return apiClient.get('/download-location') }
export function setDownloadLocation(path: string): Promise<DownloadLocation> { return apiClient.put('/download-location', { path }) }
export function pauseAllDownloads(): Promise<string> { return apiClient.post('/downloads/pause-all') }
export function listDownloads(): Promise<Task[]> { return apiClient.get('/downloads') }
export function pause(id: string): Promise<string> { return apiClient.post(`/downloads/${encodeURIComponent(id)}/pause`) }
export function resume(id: string): Promise<string> { return apiClient.post(`/downloads/${encodeURIComponent(id)}/resume`) }
export function remove(id: string): Promise<string> { return apiClient.delete(`/downloads/${encodeURIComponent(id)}`) }
/**
 * Full rehash of completed files against their receipts (startup only checks size and that the
 * file is still this task's publication). One run at a time; mismatching files become failed.
 */
export interface VerificationView { state: 'running' | 'done' | 'cancelled'; total: number; checked: number; failed: number; unsaved: number; failures: string[] }
/** The latest run, or null when none has run since the service started. */
export function getVerification(): Promise<VerificationView | null> { return quarkSilentClient.get('/download-verification') }
/** Rejects with a conflict when a run is already in progress. */
export function startVerification(): Promise<VerificationView> { return apiClient.post('/download-verification') }
export function cancelVerification(): Promise<string> { return apiClient.delete('/download-verification') }

// Attempts never overlap: the backend acknowledges pause only after the executor exits.
export function watchDownloads(onSnapshot: (tasks: Task[]) => void, onState: (online: boolean) => void, onGroups?: (groups: Group[]) => void, onRuntime?: (runtime: DownloadRuntime) => void): () => void {
  let stopped = false
  let socket: WebSocket | undefined
  let reconnect: ReturnType<typeof setTimeout> | undefined
  const connect = async () => {
    let accountId: string
    try { accountId = await ensureAccountContext() }
    catch { onState(false); if (!stopped) reconnect = setTimeout(connect, 2000); return }
    if (stopped) return
    const url = new URL(`${QUARK_API_BASE}/ws`, window.location.href)
    url.protocol = location.protocol === 'https:' ? 'wss:' : 'ws:'
    url.searchParams.set('account_id', accountId)
    const token = getWebAuthAccessToken()
    if (token) url.searchParams.set('access_token', token)
    socket = new WebSocket(url)
    socket.onopen = () => onState(true)
    socket.onmessage = event => {
      try {
        const message = JSON.parse(event.data)
        if (message.version === 1 && message.type === 'quark_snapshot' && Array.isArray(message.tasks)) { onSnapshot(message.tasks); if (Array.isArray(message.groups)) onGroups?.(message.groups); if (message.runtime) onRuntime?.(message.runtime) }
      } catch { /* Ignore unknown protocol frames; the polling fallback remains available. */ }
    }
    socket.onclose = () => { onState(false); if (!stopped) reconnect = setTimeout(connect, 2000) }
    socket.onerror = () => socket?.close()
  }
  connect()
  return () => { stopped = true; clearTimeout(reconnect); socket?.close() }
}
export function statusText(task: Task): string {
  if (task.status === 'downloading') return ({ resolving: '获取下载信息', downloading: '下载中', verifying: '校验中', publishing: '发布中' })[task.phase]
  return ({ pending: '排队中', paused: '已暂停', completed: '已完成', failed: '失败' })[task.status]
}

/** 夸克模块状态：disabled（未启用）/ initializing / ready / failed */
export type QuarkModuleState = 'disabled' | 'initializing' | 'ready' | 'failed'
export interface QuarkModuleStatus { state: QuarkModuleState; reason: string | null }
/** 查询夸克模块状态；不带账号头，失败不弹提示 */
export function getQuarkStatus(): Promise<QuarkModuleStatus> { return quarkSilentClient.get('/status') }
