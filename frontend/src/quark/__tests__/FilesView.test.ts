import { mount, flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { markRaw } from 'vue'
import ElementPlus from 'element-plus'
import FilesView from '../FilesView.vue'
import router from '@/router'

const backend = vi.hoisted(() => ({
  listFiles: vi.fn(),
  createDownload: vi.fn(),
  downloadDirectory: vi.fn(),
}))

vi.mock('../api', async importOriginal => ({
  ...await importOriginal<typeof import('../api')>(),
  listFiles: backend.listFiles,
  createDownload: backend.createDownload,
  downloadDirectory: backend.downloadDirectory,
}))

const sampleEntries = [
  { remote_id: 'dir-1', file_name: '课程资料', size: 0, is_dir: true },
  { remote_id: 'vid-1', file_name: '01-介绍.mp4', size: 1024 * 1024 * 50, is_dir: false },
  { remote_id: 'doc-1', file_name: '说明文档.pdf', size: 2048, is_dir: false },
]

let wrapper: ReturnType<typeof mount> | undefined

function render() {
  wrapper = mount(FilesView, {
    attachTo: document.body,
    global: {
      plugins: [ElementPlus],
      mocks: { $router: { push: vi.fn() } },
    },
  })
  return wrapper
}

beforeEach(() => {
  const Observer = globalThis.MutationObserver
  vi.stubGlobal('MutationObserver', class extends Observer {
    constructor(callback: MutationCallback) {
      super(callback)
      return markRaw(this)
    }
  })
  vi.clearAllMocks()
  backend.listFiles.mockResolvedValue(sampleEntries)
  backend.createDownload.mockResolvedValue('task-1')
  backend.downloadDirectory.mockResolvedValue('group-1')
})

afterEach(() => {
  wrapper?.unmount()
  wrapper = undefined
  document.body.innerHTML = ''
  vi.unstubAllGlobals()
})

describe('Quark FilesView refactored UX', () => {
  it('filters entries by category pill and filename keyword', async () => {
    const w = render()
    await flushPromises()
    expect(w.text()).toContain('课程资料')
    expect(w.text()).toContain('01-介绍.mp4')
    expect(w.text()).toContain('说明文档.pdf')

    const videoPill = w.findAll('button.cat-pill').find(b => b.text().includes('视频'))!
    await videoPill.trigger('click')
    expect(w.text()).toContain('01-介绍.mp4')
    expect(w.text()).not.toContain('说明文档.pdf')

    const allPill = w.findAll('button.cat-pill').find(b => b.text().includes('全部'))!
    await allPill.trigger('click')
    const input = w.find<HTMLInputElement>('input[placeholder*="筛选当前目录"]')
    await input.setValue('说明')
    expect(w.text()).toContain('说明文档.pdf')
    expect(w.text()).not.toContain('01-介绍.mp4')
  })

  it('queues single file download and shows queued badge', async () => {
    const w = render()
    await flushPromises()
    const downloadBtn = w.findAll('button').find(b => b.text().trim() === '下载')!
    await downloadBtn.trigger('click')
    await flushPromises()
    expect(backend.createDownload).toHaveBeenCalledWith('vid-1')
    expect(w.text()).toContain('已加入队列')
  })

  it('registers the quark pages under /quark without requiring a Baidu login', () => {
    const resolved = router.resolve('/quark/files')
    expect(resolved.matched.map(r => r.path)).toEqual(['/quark', '/quark/files'])
    expect(resolved.matched.some(r => r.meta.requiresAuth)).toBe(false)
  })
})
