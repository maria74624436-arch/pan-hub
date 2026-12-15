import { mount, flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import { markRaw } from 'vue'
import ElementPlus, { ElSelect } from 'element-plus'
import ShareDownload from '../ShareDownload.vue'
const backend = vi.hoisted(() => ({ recognize: vi.fn(), browse: vi.fn(), create: vi.fn(), directory: vi.fn(), job: vi.fn(), group: vi.fn(), cancel: vi.fn() }))
vi.mock('../api', () => ({ recognizeShares: backend.recognize, browseShare: backend.browse, createShareDownload: backend.create, startDirectoryScan: backend.directory, getDirectoryScan: backend.job, createGroup: backend.group, cancelDirectoryScan: backend.cancel }))
const url = 'https://pan.quark.cn/s/abc'
const file = { name: '01 视频.mp4', path: '01 视频.mp4', is_dir: false, size: 42 }
const folder = { name: '课程', path: '课程', is_dir: true, size: 0 }
let wrapper: ReturnType<typeof mount> | undefined
function dialog(title = '分享链接下载') { return Array.from(document.querySelectorAll<HTMLElement>('.el-dialog')).find(d => d.querySelector('.el-dialog__title')?.textContent === title)! }
function button(label: string, title?: string) { return Array.from(dialog(title).querySelectorAll<HTMLButtonElement>('button')).find(b => b.textContent?.trim() === label)! }
async function input(value: string, selector = 'textarea') { const el = dialog().querySelector<HTMLInputElement>(selector)!; el.value = value; el.dispatchEvent(new Event('input', { bubbles: true })); await flushPromises() }
async function open() { wrapper = mount(ShareDownload, { attachTo: document.body, global: { plugins: [ElementPlus], stubs: { Folder: true } } }); await wrapper.find('button').trigger('click'); await flushPromises() }
async function recognize(text = url) { await input(text); button('识别并读取文件').click(); await flushPromises() }
async function selectAll() { (dialog().querySelector('thead input[type=checkbox]') as HTMLInputElement).click(); await vi.waitFor(() => expect(button('确认下载').disabled).toBe(false)); await flushPromises() }
beforeEach(() => {
  const Observer = globalThis.MutationObserver
  vi.stubGlobal('MutationObserver', class extends Observer { constructor(callback: MutationCallback) { super(callback); return markRaw(this) } })
  vi.resetAllMocks()
  backend.recognize.mockResolvedValue({ shares: [{ url, has_passcode: false, error: null }] })
  backend.browse.mockResolvedValue({ entries: [folder, file], has_more: false })
  backend.create.mockResolvedValue('task-id')
  backend.directory.mockResolvedValue('scan-id')
  backend.job.mockResolvedValue({ id: 'scan-id', state: 'ready', files: 2, lists: 1, elapsed_secs: 0, error: null, plan: { plan_id: 'plan-id', root_name: '课程', total_files: 2, total_directories: 0, total_bytes: 84 } })
  backend.group.mockResolvedValue('group-id')
})
afterEach(() => { wrapper?.unmount(); wrapper = undefined; document.body.innerHTML = ''; vi.unstubAllGlobals() })
describe('paste recognition to share download', () => {
  it('reads a pasted share without creating tasks and keeps download disabled until selection', async () => {
    await open(); await recognize('分享文案\n/~abcdefgh~:/\n链接：' + url + '?pwd=Ab12')
    expect(backend.recognize).toHaveBeenCalledWith('分享文案\n/~abcdefgh~:/\n链接：' + url + '?pwd=Ab12', undefined)
    expect(backend.browse).toHaveBeenCalledWith(url, '', 1)
    expect(backend.create).not.toHaveBeenCalled()
    expect(button('确认下载').disabled).toBe(true)
    expect(dialog().textContent).toContain(file.name)
  })
  it('submits selected files once, waits for acknowledgement and excludes credentials', async () => {
    let acknowledge!: (id: string) => void
    backend.create.mockImplementationOnce(() => new Promise<string>(resolve => { acknowledge = resolve }))
    await open(); await recognize(); await selectAll()
    button('确认下载').click(); button('确认下载').click(); await flushPromises()
    expect(backend.create).toHaveBeenCalledTimes(1)
    expect(backend.create).toHaveBeenCalledWith({ url, path: file.path })
    expect(button('关闭').disabled).toBe(true)
    acknowledge('id'); await flushPromises()
    expect(dialog().textContent).toContain('已加入队列')
    expect(button('确认下载').disabled).toBe(true)
  })
  it('opens directories and returns to the share root with selection cleared', async () => {
    await open(); await recognize(); await selectAll()
    backend.browse.mockResolvedValueOnce({ entries: [{ ...file, path: '课程/' + file.name }], has_more: false })
    button(folder.name).click(); await flushPromises()
    expect(backend.browse).toHaveBeenLastCalledWith(url, '课程', 1)
    expect(button('确认下载').disabled).toBe(true)
    button('分享根目录').click(); await flushPromises()
    expect(backend.browse).toHaveBeenLastCalledWith(url, '', 1)
  })
  it('shows authorization failure and allows a separate passcode to be supplied', async () => {
    backend.recognize.mockResolvedValueOnce({ shares: [{ url, has_passcode: false, error: '提取码错误或缺失' }] })
    await open(); await recognize()
    expect(dialog().textContent).toContain('提取码错误或缺失')
    expect(backend.browse).not.toHaveBeenCalled()
    await input('Ab12', 'input[type=password]')
    button('识别并读取文件').click(); await flushPromises()
    expect(backend.recognize).toHaveBeenLastCalledWith(url, 'Ab12')
    expect(backend.browse).toHaveBeenCalledWith(url, '', 1)
  })
  it('switches between recognized shares without mixing paths or successful submissions', async () => {
    const second = 'https://pan.quark.cn/s/def'
    backend.recognize.mockResolvedValue({ shares: [{ url, has_passcode: false, error: null }, { url: second, has_passcode: true, error: null }] })
    await open(); await recognize(url + '\n' + second); await selectAll(); button('确认下载').click(); await flushPromises()
    const select = wrapper!.findComponent(ElSelect)
    select.vm.$emit('update:modelValue', second); select.vm.$emit('change', second); await flushPromises()
    expect(backend.browse).toHaveBeenLastCalledWith(second, '', 1)
    expect(dialog().textContent).not.toContain('已加入队列')
    await selectAll(); button('确认下载').click(); await flushPromises()
    expect(backend.create).toHaveBeenLastCalledWith({ url: second, path: file.path })
  })
  it('retries only files which were not successfully queued after a partial failure', async () => {
    const second = { ...file, name: '第二课.mp4', path: '第二课.mp4' }
    backend.browse.mockResolvedValue({ entries: [file, second], has_more: false })
    backend.create.mockResolvedValueOnce('first').mockRejectedValueOnce(new Error('request failed')).mockResolvedValueOnce('second')
    await open(); await recognize(); await selectAll(); button('确认下载').click(); await flushPromises()
    expect(dialog().textContent).toContain('已加入 1 个文件')
    button('确认下载').click(); await flushPromises()
    expect(backend.create.mock.calls.map(c => c[0].path)).toEqual([file.path, second.path, second.path])
  })
  it('stops submitting further files when the account view is unmounted', async () => {
    let acknowledge!: (id: string) => void
    backend.browse.mockResolvedValue({ entries: [file, { ...file, name: 'next', path: 'next' }], has_more: false })
    backend.create.mockImplementationOnce(() => new Promise<string>(resolve => { acknowledge = resolve }))
    await open(); await recognize(); await selectAll(); button('确认下载').click(); await flushPromises()
    wrapper!.unmount(); wrapper = undefined; acknowledge('first'); await flushPromises()
    expect(backend.create).toHaveBeenCalledTimes(1)
  })
  it('starts all files in a shared directory with a single click', async () => {
    await open(); await recognize(); button('下载目录').click(); await flushPromises()
    expect(backend.directory).toHaveBeenCalledWith({ kind: 'share', url, path: folder.path })
    expect(backend.group).toHaveBeenCalledWith('plan-id')
    expect(dialog().textContent).toContain('已加入下载')
    expect(Array.from(document.querySelectorAll('.el-dialog__title')).some(t => t.textContent === '目录下载预览')).toBe(false)
  })
})
