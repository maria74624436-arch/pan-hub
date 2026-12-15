import { mount, flushPromises } from '@vue/test-utils'
import { beforeEach, afterEach, describe, it, expect, vi } from 'vitest'
import ElementPlus, { ElMessage } from 'element-plus'
import DownloadsView from '../DownloadsView.vue'
import type { Task } from '../api'
const backend = vi.hoisted(() => ({ list: vi.fn(), groups: vi.fn(), runtime: vi.fn(), location: vi.fn(), pauseAll: vi.fn(), pause: vi.fn(), resume: vi.fn(), remove: vi.fn(), watch: vi.fn(), groupTasks: vi.fn(), taskPage: vi.fn(), verification: vi.fn(), startVerification: vi.fn(), cancelVerification: vi.fn() }))
vi.mock('../api', async importOriginal => ({
  ...await importOriginal<typeof import('../api')>(),
  getDownloadLocation: backend.location,
  listDownloads: backend.list, listGroups: backend.groups, listGroupTasks: backend.groupTasks, listTaskPage: backend.taskPage, getDownloadRuntime: backend.runtime, pauseAllDownloads: backend.pauseAll, pause: backend.pause, resume: backend.resume, remove: backend.remove, watchDownloads: backend.watch,
  getVerification: backend.verification, startVerification: backend.startVerification, cancelVerification: backend.cancelVerification,
}))
const task: Task = {
  id: 'task-1', source: { provider: 'quark', credential_ref: 'quark:test', remote_id: '12345678901234567890123456789012' },
  filename: 'sample.bin', total_size: 1024, downloaded_size: 1024, received_bytes: 1024, verification_bytes: 512,
  status: 'downloading', phase: 'verifying', created_at: 1, error: null, receipt: null,
}
let wrapper: ReturnType<typeof mount> | undefined
function render() { wrapper = mount(DownloadsView, { global: { plugins: [ElementPlus], stubs: { Document: true, VideoPlay: true, VideoPause: true, Delete: true } } }); return wrapper }
beforeEach(() => { vi.clearAllMocks(); backend.list.mockResolvedValue([task]); backend.groups.mockResolvedValue([]); backend.runtime.mockResolvedValue({ file_workers: 3, active_files: 2 }); backend.location.mockResolvedValue({ path: '/mnt/storage/downloads', allowed_root: '/mnt/storage/downloads', can_change: false }); backend.watch.mockReturnValue(vi.fn()); backend.verification.mockResolvedValue(null) })
afterEach(() => wrapper?.unmount())
describe('Quark task controls', () => {
  it('distinguishes account file concurrency from ranges within each file', async () => {
    backend.runtime.mockResolvedValue({ file_workers: 5, active_files: 4, range_workers: 5, configured_file_workers: 5, member_file_limit: 5 })
    const w = render(); await flushPromises(); expect(w.text()).toContain('运行 4 / 5');expect(w.text()).toContain('文件并行 5 · 每文件 5 路')
    backend.watch.mock.calls[0][3]({ file_workers: 3, active_files: 2, range_workers: 5, configured_file_workers: 5, member_file_limit: 3 });await flushPromises()
    expect(w.text()).toContain('运行 2 / 3');expect(w.text()).toContain('文件并行 3 · 每文件 5 路')
  })
  it('keeps 100% received data in verification until a completion receipt arrives', async () => {
    const w = render(); await flushPromises()
    expect(w.text()).toContain('校验中')
    expect(w.text()).not.toContain('SHA256：')
    expect(w.find('[data-task-id="task-1"]').text()).not.toContain('已完成')
    const snapshot = backend.watch.mock.calls[0][0]
    snapshot([{ ...task, status: 'completed', phase: 'publishing', receipt: { sha256: 'abc', crc64: '123', bytes: 1024 } }])
    await flushPromises()
    expect(w.find('[data-task-id="task-1"]').text()).toContain('已完成')
    // Integrity receipts stay server-side; the list no longer shows a details section.
    expect(w.text()).not.toContain('校验详情')
    expect(w.text()).not.toContain('SHA256')
  })
  it('holds the pause control busy until the writer acknowledgement returns', async () => {
    let acknowledge!: () => void
    backend.pause.mockReturnValue(new Promise<void>(resolve => { acknowledge = resolve }))
    const w = render(); await flushPromises()
    const button = w.findAll('button').find(b => b.text() === '暂停')!
    await button.trigger('click'); await button.trigger('click')
    expect(backend.pause).toHaveBeenCalledTimes(1)
    expect(backend.pause).toHaveBeenCalledWith(task.id)
    expect(button.classes()).toContain('is-loading')
    backend.list.mockResolvedValue([{ ...task, status: 'paused' }]); acknowledge(); await flushPromises()
    expect(w.find('[data-task-id="task-1"]').text()).toContain('继续')
  })
  it('does not apply an older HTTP snapshot after a WebSocket update', async () => {
    let respond!: (tasks: Task[]) => void
    backend.list.mockReturnValue(new Promise<Task[]>(resolve => { respond = resolve }))
    const w = render(); await flushPromises()
    backend.watch.mock.calls[0][0]([{ ...task, status: 'failed', error: 'integrity failure' }]); await flushPromises()
    respond([task]); await flushPromises()
    expect(w.find('[data-task-id="task-1"]').text()).toContain('integrity failure')
  })
  it('shows the configured shared capacity and updates it from WebSocket snapshots', async () => {
    const w = render(); await flushPromises()
    expect(w.text()).toContain('运行 2 / 3')
    backend.watch.mock.calls[0][3]({ file_workers: 3, active_files: 0 }); await flushPromises()
    expect(w.text()).toContain('运行 0 / 3')
  })
  it('shows two-decimal progress and no per-file speed', async () => {
    backend.list.mockResolvedValue([{ ...task, total_size: 3000, downloaded_size: 1000 }])
    const w = render(); await flushPromises()
    const row = w.find('[data-task-id="task-1"]')
    expect(row.find('.el-progress__text').text()).toBe('33.33%')
    expect(row.text()).not.toMatch(/\/s|速度/)
  })
  it('renders each file as one compact row with its folder beside the name', async () => {
    const grouped: Task = {
      ...task, id: 'task-2', status: 'completed', phase: 'publishing',
      receipt: { sha256: 'abc', crc64: '123', bytes: 1024 },
      group: { id: 'g1', path: 'Collection/nested/sample.bin', expected_size: 1024, api_md5: null },
    }
    backend.list.mockResolvedValue([grouped])
    const w = render(); await flushPromises()
    const row = w.find('[data-task-id="task-2"]')
    expect(row.classes()).toContain('task-row')
    expect(row.find('.filename').text()).toBe('sample.bin')
    expect(row.find('.task-path').text()).toBe('Collection/nested')
    expect(row.find('.task-name').attributes('title')).toBe('Collection/nested/sample.bin')
    // Completed rows show just the size, and grouped children have no per-file delete.
    expect(row.find('.cell-size').text()).toBe('1.00 KB')
    expect(row.text()).not.toContain('删除')
    // Speed and actions take no column; actions are revealed on the row itself.
    expect(w.findAll('.task-list-head [role="columnheader"]').map(h => h.text())).toEqual([
      '文件', '状态', '进度', '大小',
    ])
  })
  it('samples live transfer speed into the total, ignores near-duplicate snapshots, and resets it on pause or rewind', async () => {
    let time = 0
    const clock = vi.spyOn(performance, 'now').mockImplementation(() => time)
    try {
      const current = { ...task, status: 'downloading' as const, phase: 'downloading' as const, total_size: 10 * 1024 * 1024, downloaded_size: 0 }
      backend.list.mockResolvedValue([current])
      const w = render(); await flushPromises()
      const snapshot = backend.watch.mock.calls[0][0]
      const total = () => w.find('.total-speed').text()
      time = 1000; snapshot([{ ...current, downloaded_size: 1024 * 1024 }]); await flushPromises()
      expect(total()).toBe('1.00 MB/s')
      time = 1010; snapshot([{ ...current, downloaded_size: 1024 * 1024 }]); await flushPromises()
      expect(total()).toBe('1.00 MB/s')
      time = 2000; snapshot([{ ...current, downloaded_size: 2 * 1024 * 1024 }]); await flushPromises()
      expect(total()).toBe('1.00 MB/s')
      time = 3000; snapshot([{ ...current, downloaded_size: 0 }]); await flushPromises()
      expect(total()).toBe('计算中...')
      snapshot([{ ...current, status: 'paused' }]); await flushPromises()
      expect(total()).toBe('0 B/s')
      time = 4000; snapshot([current]); await flushPromises()
      expect(total()).toBe('计算中...')
    } finally { clock.mockRestore() }
  })
  it('pauses the whole queue with one backend request and waits for its acknowledgement', async () => {
    let acknowledge!: () => void
    backend.pauseAll.mockReturnValueOnce(new Promise<void>(resolve => { acknowledge = resolve }))
    const w = render(); await flushPromises()
    const button = w.findAll('button').find(b => b.text() === '全部暂停')!
    await button.trigger('click'); await button.trigger('click')
    expect(backend.pauseAll).toHaveBeenCalledTimes(1)
    expect(backend.pause).not.toHaveBeenCalled()
    expect(button.classes()).toContain('is-loading')
    acknowledge(); await flushPromises()
  })
  it('counts group children from group summaries, not from the slim live snapshot', async () => {
    backend.groups.mockResolvedValue([{ id: 'g1', name: 'Backup', total_files: 1326, total_bytes: 9, downloaded_bytes: 1, completed_files: 1000, failed_files: 6, paused_files: 300, status: 'downloading' }])
    const w = render(); await flushPromises()
    // Standalone task (downloading) + 20 queued/running children of the group.
    expect(w.text()).toContain('21 个任务进行中')
    expect(w.text()).toContain('完成 1000 · 暂停 300 · 失败 6')
    const counts = w.findAll('.status-count').map(c => c.text())
    expect(counts).toEqual(['1327', '21', '300', '1000', '6'])
    // The live list omits most group children; say so instead of silently showing fewer rows.
    expect(w.find('.group-hint').text()).toContain('另有 1326 个目录任务组中的文件')
  })
  it('pages a selected group from the backend and follows the status filter', async () => {
    const child = (n: number): Task => ({ ...task, id: `c${n}`, filename: `f${n}.bin`, status: 'paused', group: { id: 'g1', path: `Backup/f${n}.bin`, expected_size: 1024, api_md5: null } })
    backend.groups.mockResolvedValue([{ id: 'g1', name: 'Backup', total_files: 250, total_bytes: 9, downloaded_bytes: 0, completed_files: 0, failed_files: 0, paused_files: 250, status: 'paused' }])
    backend.groupTasks.mockImplementation(async (_id: string, _status: string, offset: number) => ({ total: 250, offset, items: [child(offset), child(offset + 1)] }))
    const w = render(); await flushPromises()
    await w.find('.group-name-btn').trigger('click'); await flushPromises()
    expect(backend.groupTasks).toHaveBeenLastCalledWith('g1', 'all', 0, 100)
    expect(w.find('[data-task-id="c0"]').exists()).toBe(true)
    expect(w.find('[data-task-id="task-1"]').exists()).toBe(false)
    expect(w.find('.group-pagination').exists()).toBe(true)
    await w.findAll('.group-pagination .number').find(n => n.text() === '2')!.trigger('click'); await flushPromises()
    expect(backend.groupTasks).toHaveBeenLastCalledWith('g1', 'all', 100, 100)
    expect(w.find('[data-task-id="c100"]').exists()).toBe(true)
    await w.findAll('.el-radio-button').find(b => b.text().startsWith('已暂停'))!.find('input').setValue(true); await flushPromises()
    expect(backend.groupTasks).toHaveBeenLastCalledWith('g1', 'paused', 0, 100)
  })
  it('lists completed files of every group from the backend when no group is selected', async () => {
    const done = (n: number): Task => ({ ...task, id: `d${n}`, filename: `d${n}.mp3`, status: 'completed', phase: 'publishing', group: { id: 'g1', path: `初章/d${n}.mp3`, expected_size: 1024, api_md5: null } })
    backend.groups.mockResolvedValue([{ id: 'g1', name: '初章', total_files: 1600, total_bytes: 9, downloaded_bytes: 9, completed_files: 1599, failed_files: 1, paused_files: 0, status: 'failed' }])
    backend.taskPage.mockImplementation(async (_status: string, offset: number) => ({ total: 1599, offset, items: [done(offset), done(offset + 1)] }))
    const w = render(); await flushPromises()
    await w.findAll('.el-radio-button').find(b => b.text().startsWith('已完成'))!.find('input').setValue(true); await flushPromises()
    expect(backend.taskPage).toHaveBeenLastCalledWith('completed', 0, 100)
    expect(w.find('[data-task-id="d0"]').exists()).toBe(true)
    expect(w.find('.group-hint').exists()).toBe(false)
    expect(w.find('.group-pagination').exists()).toBe(true)
    // Back to the live list for all tasks.
    await w.findAll('.el-radio-button').find(b => b.text().startsWith('全部'))!.find('input').setValue(true); await flushPromises()
    expect(w.find('[data-task-id="d0"]').exists()).toBe(false)
    expect(w.find('[data-task-id="task-1"]').exists()).toBe(true)
  })
  describe('full verification of completed files', () => {
    const doneGroup = [{ id: 'g1', name: '初章', total_files: 1600, total_bytes: 9, downloaded_bytes: 9, completed_files: 1600, failed_files: 0, paused_files: 0, status: 'completed' }]
    const view = (over: object = {}) => ({ state: 'running', total: 1600, checked: 0, failed: 0, unsaved: 0, failures: [], ...over })
    const verifyButton = (w: ReturnType<typeof mount>) => w.find('.verify-button')
    beforeEach(() => { vi.useFakeTimers({ toFake: ['setTimeout', 'clearTimeout', 'setInterval', 'clearInterval'] }); backend.groups.mockResolvedValue(doneGroup) })
    afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks() })
    it('is disabled when nothing has completed', async () => {
      backend.groups.mockResolvedValue([])
      const w = render(); await flushPromises()
      expect(verifyButton(w).text()).toBe('校验已完成')
      expect(verifyButton(w).attributes('disabled')).toBeDefined()
    })
    it('starts one run, polls its progress, and reports mismatches when it ends', async () => {
      backend.startVerification.mockResolvedValue(view())
      const w = render(); await flushPromises()
      await verifyButton(w).trigger('click'); await flushPromises()
      expect(backend.startVerification).toHaveBeenCalledTimes(1)
      expect(verifyButton(w).text()).toBe('校验中 0/1600')
      expect(verifyButton(w).attributes('disabled')).toBeDefined()
      expect(w.find('.verify-cancel').exists()).toBe(true)
      backend.verification.mockResolvedValue(view({ checked: 800 }))
      await vi.advanceTimersByTimeAsync(2000); await flushPromises()
      expect(verifyButton(w).text()).toBe('校验中 800/1600')
      backend.list.mockClear()
      backend.verification.mockResolvedValue(view({ state: 'done', checked: 1600, failed: 5, failures: ['初章/a.mp3', '初章/b.mp3', '初章/c.mp3', '初章/d.mp3', '初章/e.mp3'] }))
      await vi.advanceTimersByTimeAsync(2000); await flushPromises()
      expect(verifyButton(w).text()).toBe('校验已完成')
      expect(w.find('.verify-cancel').exists()).toBe(false)
      expect(document.body.textContent).toContain('5/1600 个文件内容不一致')
      expect(document.body.textContent).toContain('初章/a.mp3、初章/b.mp3、初章/c.mp3 等 5 个')
      expect(document.body.textContent).not.toContain('初章/d.mp3')
      // Failed rows and counts are refreshed once the run ends; polling stops.
      expect(backend.list).toHaveBeenCalled()
      const polls = backend.verification.mock.calls.length
      await vi.advanceTimersByTimeAsync(6000)
      expect(backend.verification.mock.calls.length).toBe(polls)
      ElMessage.closeAll()
    })
    it('reports an all-clear run', async () => {
      const success = vi.spyOn(ElMessage, 'success')
      backend.startVerification.mockResolvedValue(view())
      const w = render(); await flushPromises()
      await verifyButton(w).trigger('click'); await flushPromises()
      backend.verification.mockResolvedValue(view({ state: 'done', checked: 1600 }))
      await vi.advanceTimersByTimeAsync(2000); await flushPromises()
      expect(success).toHaveBeenCalledWith('校验完成：1600 个文件全部一致')
    })
    it('cancels the run and reports how far it got', async () => {
      const info = vi.spyOn(ElMessage, 'info')
      backend.startVerification.mockResolvedValue(view())
      backend.cancelVerification.mockResolvedValue('cancelled')
      const w = render(); await flushPromises()
      await verifyButton(w).trigger('click'); await flushPromises()
      await w.find('.verify-cancel').trigger('click'); await flushPromises()
      expect(backend.cancelVerification).toHaveBeenCalledTimes(1)
      backend.verification.mockResolvedValue(view({ state: 'cancelled', checked: 300 }))
      await vi.advanceTimersByTimeAsync(2000); await flushPromises()
      expect(info).toHaveBeenCalledWith('已取消校验（已校验 300/1600）')
      expect(verifyButton(w).text()).toBe('校验已完成')
    })
    it('follows a run already in progress when the page opens or the start conflicts', async () => {
      backend.verification.mockResolvedValue(view({ checked: 42 }))
      const w = render(); await flushPromises()
      expect(verifyButton(w).text()).toBe('校验中 42/1600')
      w.unmount(); wrapper = undefined
      backend.verification.mockResolvedValue(null)
      const again = render(); await flushPromises()
      backend.startVerification.mockRejectedValue(new Error('verification is already running'))
      backend.verification.mockResolvedValue(view({ checked: 7 }))
      await verifyButton(again).trigger('click'); await flushPromises()
      expect(verifyButton(again).text()).toBe('校验中 7/1600')
    })
    it('keeps polling through brief failures and stops after the page closes', async () => {
      backend.startVerification.mockResolvedValue(view())
      const w = render(); await flushPromises()
      await verifyButton(w).trigger('click'); await flushPromises()
      backend.verification.mockRejectedValueOnce(new Error('offline')).mockRejectedValueOnce(new Error('offline')).mockResolvedValue(view({ checked: 99 }))
      await vi.advanceTimersByTimeAsync(6000); await flushPromises()
      expect(verifyButton(w).text()).toBe('校验中 99/1600')
      w.unmount(); wrapper = undefined
      const polls = backend.verification.mock.calls.length
      await vi.advanceTimersByTimeAsync(10000)
      expect(backend.verification.mock.calls.length).toBe(polls)
    })
  })
})
