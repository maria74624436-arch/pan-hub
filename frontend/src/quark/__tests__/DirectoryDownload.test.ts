import { mount, flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import ElementPlus from 'element-plus'
import DirectoryDownload from '../DirectoryDownload.vue'
import type { ScanJob } from '../api'
const backend = vi.hoisted(() => ({ start: vi.fn(), job: vi.fn(), group: vi.fn(), cancel: vi.fn() }))
vi.mock('../api', () => ({ startDirectoryScan: backend.start, getDirectoryScan: backend.job, createGroup: backend.group, cancelDirectoryScan: backend.cancel }))
let wrapper: ReturnType<typeof mount> | undefined
const source = { kind: 'personal' as const, parent_id: '0', remote_id: '12345678901234567890123456789012' }
const plan = { plan_id: 'plan-1', root_name: 'Collection', total_files: 1326, total_directories: 4, total_bytes: 1 }
const job = (state: ScanJob['state'], extra: Partial<ScanJob> = {}): ScanJob => ({ id: 'scan-1', state, files: 0, lists: 0, elapsed_secs: 0, plan: null, error: null, ...extra })
function render(props = {}) { wrapper = mount(DirectoryDownload, { props: { source, ...props }, global: { plugins: [ElementPlus] } }); return wrapper }
const main = () => wrapper!.findAll('button')[0]
beforeEach(() => {
  vi.resetAllMocks()
  backend.start.mockResolvedValue('scan-1')
  backend.job.mockResolvedValue(job('ready', { files: 1326, plan }))
  backend.group.mockResolvedValue('group-1')
  backend.cancel.mockResolvedValue('cancelled')
})
afterEach(() => { wrapper?.unmount(); wrapper = undefined; vi.useRealTimers() })
describe('one-click entire directory download', () => {
  it('scans in the background then queues the plan with no confirmation dialog', async () => {
    const w = render(); await main().trigger('click'); await flushPromises()
    expect(backend.start).toHaveBeenCalledWith(source)
    expect(backend.group).toHaveBeenCalledWith('plan-1')
    expect(w.text()).toContain('已加入下载'); expect(main().attributes('disabled')).toBeDefined()
    expect(document.querySelector('.el-dialog')).toBeNull()
  })
  it('shows scan progress, allows only one scan, and polls until the plan is ready', async () => {
    vi.useFakeTimers()
    backend.job.mockResolvedValueOnce(job('scanning', { files: 812, lists: 1 })).mockResolvedValueOnce(job('ready', { files: 1326, plan }))
    const w = render(); await main().trigger('click'); await flushPromises()
    await main().trigger('click')
    expect(backend.start).toHaveBeenCalledTimes(1)
    expect(w.text()).toContain('正在扫描 · 812 个文件')
    expect(backend.group).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1000); await flushPromises()
    expect(backend.group).toHaveBeenCalledWith('plan-1')
    expect(w.text()).toContain('已加入下载')
  })
  it('cancels a running scan without creating a group', async () => {
    vi.useFakeTimers()
    backend.job.mockResolvedValueOnce(job('scanning', { files: 10 })).mockResolvedValueOnce(job('cancelled'))
    const w = render(); await main().trigger('click'); await flushPromises()
    const cancel = w.findAll('button').find(b => b.text() === '取消')!
    await cancel.trigger('click'); expect(backend.cancel).toHaveBeenCalledWith('scan-1')
    await vi.advanceTimersByTimeAsync(1000); await flushPromises()
    expect(backend.group).not.toHaveBeenCalled()
    expect(w.text()).toBe('下载目录')
  })
  it('shows a failed scan and allows retry without pretending a group was created', async () => {
    backend.job.mockResolvedValueOnce(job('failed', { error: 'invalid request: directory exceeds 5000-file limit' }))
    const w = render(); await main().trigger('click'); await flushPromises()
    expect(main().attributes('title')).toBe('invalid request: directory exceeds 5000-file limit')
    expect(main().attributes('disabled')).toBeUndefined()
    expect(backend.group).not.toHaveBeenCalled()
    await main().trigger('click'); await flushPromises(); expect(backend.start).toHaveBeenCalledTimes(2)
    expect(w.text()).toContain('已加入下载')
  })
  it('keeps polling through a brief network failure and after the row unmounts', async () => {
    vi.useFakeTimers()
    backend.job.mockResolvedValueOnce(job('scanning', { files: 5 })).mockRejectedValueOnce(new Error('network')).mockResolvedValueOnce(job('ready', { files: 1326, plan }))
    const w = render(); await main().trigger('click'); await flushPromises()
    w.unmount(); wrapper = undefined
    await vi.advanceTimersByTimeAsync(1000); await flushPromises()
    await vi.advanceTimersByTimeAsync(1000); await flushPromises()
    expect(backend.job).toHaveBeenCalledTimes(3)
    expect(backend.group).toHaveBeenCalledWith('plan-1')
  })
  it('preserves the submitted directory when a row changes during the request', async () => {
    let done!: (id: string) => void
    backend.start.mockReturnValueOnce(new Promise(resolve => { done = resolve }))
    const w = render(); await main().trigger('click')
    const next = { ...source, remote_id: 'other-directory' }; await w.setProps({ source: next })
    done('scan-1'); await flushPromises(); expect(w.text()).toBe('下载目录')
    await main().trigger('click'); await flushPromises(); expect(backend.start).toHaveBeenLastCalledWith(next)
  })
})
