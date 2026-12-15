import { mount, flushPromises } from '@vue/test-utils'
import { afterEach, describe, expect, it, vi } from 'vitest'
import ElementPlus from 'element-plus'
import GroupPanel from '../GroupPanel.vue'
import type { Group } from '../api'
const backend = vi.hoisted(() => ({ pause: vi.fn(), resume: vi.fn(), remove: vi.fn() }))
vi.mock('../api', () => ({ pauseGroup: backend.pause, resumeGroup: backend.resume, removeGroup: backend.remove }))
const group: Group = { id: 'group-1', name: '课程', total_files: 2, total_bytes: 100, downloaded_bytes: 50, completed_files: 1, failed_files: 0, paused_files: 0, status: 'downloading' }
let wrapper: ReturnType<typeof mount> | undefined
function render(value = group) { vi.clearAllMocks(); wrapper = mount(GroupPanel, { props: { groups: [value], modelValue: null }, global: { plugins: [ElementPlus] } }); return wrapper }
afterEach(() => wrapper?.unmount())
describe('directory group controls', () => {
  it('waits for the group pause acknowledgement and blocks duplicate requests', async () => {
    let acknowledge!: () => void
    backend.pause.mockReturnValueOnce(new Promise<void>(resolve => { acknowledge = resolve }))
    const w = render(); const button = w.findAll('button').find(b => b.text() === '暂停整组')!
    await button.trigger('click'); await button.trigger('click')
    expect(backend.pause).toHaveBeenCalledTimes(1)
    expect(w.emitted('changed')).toBeUndefined()
    acknowledge(); await flushPromises()
    expect(w.emitted('changed')).toHaveLength(1)
  })
  it('retries failures only through the explicit retry action', async () => {
    backend.resume.mockResolvedValue('queued')
    const w = render({ ...group, status: 'failed', failed_files: 1 })
    await w.findAll('button').find(b => b.text() === '重试失败项')!.trigger('click'); await flushPromises()
    expect(backend.resume).toHaveBeenCalledWith('group-1', true)
    expect(w.findAll('button').some(b => b.text() === '继续整组')).toBe(false)
  })
  it('filters children by group ID without deriving a numeric file ID', async () => {
    const w = render()
    await w.findAll('button').find(b => b.text() === '课程')!.trigger('click')
    expect(w.emitted('update:modelValue')).toEqual([['group-1']])
  })
})
