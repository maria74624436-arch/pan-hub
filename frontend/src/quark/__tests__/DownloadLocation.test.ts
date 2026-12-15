import { mount, flushPromises } from '@vue/test-utils'
import { beforeEach, afterEach, describe, it, expect, vi } from 'vitest'
import ElementPlus from 'element-plus'
import DownloadLocation from '../DownloadLocation.vue'
const backend = vi.hoisted(() => ({ save: vi.fn() }))
vi.mock('../api', () => ({ setDownloadLocation: backend.save }))
const location = { path: '/data/accounts/current/downloads', allowed_root: '/mnt/storage/downloads', can_change: true }
let wrapper: ReturnType<typeof mount> | undefined
function render(props = {}) {
  wrapper = mount(DownloadLocation, { props: { location, hasTasks: false, ...props }, global: { plugins: [ElementPlus] } })
  return wrapper
}
beforeEach(() => vi.clearAllMocks())
afterEach(() => wrapper?.unmount())
describe('Account default download location', () => {
  it('saves once, waits for the server, then reports the persisted directory', async () => {
    let respond!: (value: typeof location) => void
    backend.save.mockReturnValue(new Promise(resolve => { respond = resolve }))
    const w = render()
    await w.find('input').setValue('/mnt/storage/downloads')
    await w.find('form').trigger('submit')
    await w.find('form').trigger('submit')
    expect(backend.save).toHaveBeenCalledTimes(1)
    expect(backend.save).toHaveBeenCalledWith('/mnt/storage/downloads')
    expect(w.emitted('changed')).toBeUndefined()
    const saved = { ...location, path: '/mnt/storage/downloads' }
    respond(saved); await flushPromises()
    expect(w.emitted('changed')).toEqual([[saved]])
    expect(w.find('[role="status"]').text()).toContain('已保存')
    await w.setProps({ location: saved })
    expect(w.find('.current-location').text()).toBe(saved.path)
  })
  it('requires an empty task list and a configured writable mount', async () => {
    const w = render({ hasTasks: true })
    expect(w.find('input').attributes('disabled')).toBeDefined()
    expect(w.text()).toContain('清空当前账号')
    await w.find('form').trigger('submit')
    expect(backend.save).not.toHaveBeenCalled()
    await w.setProps({ hasTasks: false })
    expect(w.find('input').attributes('disabled')).toBeUndefined()
    await w.setProps({ location: { ...location, allowed_root: null, can_change: false } })
    expect(w.find('input').attributes('disabled')).toBeDefined()
    expect(w.text()).toContain('尚未配置')
  })
  it('keeps the current location on server rejection and allows retry', async () => {
    backend.save.mockRejectedValue(new Error('该目录已绑定其他账号'))
    const w = render()
    await w.find('input').setValue('/mnt/storage/downloads/other')
    await w.find('form').trigger('submit'); await flushPromises()
    expect(w.text()).toContain('该目录已绑定其他账号')
    expect(w.find('.current-location').text()).toBe(location.path)
    expect(w.emitted('changed')).toBeUndefined()
    expect(w.find('button').attributes('disabled')).toBeUndefined()
  })
})
