import { mount, flushPromises } from '@vue/test-utils'
import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest'
import { markRaw } from 'vue'
import ElementPlus, { ElSelect, ElRadioGroup, ElMessageBox } from 'element-plus'
import CreateShare from '../CreateShare.vue'
import type { ShareLinkView } from '../api'
const backend = vi.hoisted(() => ({ create: vi.fn(), status: vi.fn(), revoke: vi.fn() }))
vi.mock('../api', () => ({ createShareLink: backend.create, shareLinkStatus: backend.status, revokeShareLink: backend.revoke }))
const files = [{ remote_id: 'file-a', file_name: '文件.png', size: 42, is_dir: false }, { remote_id: 'dir-b', file_name: '课程', size: 0, is_dir: true }]
const result = { url: 'https://pan.quark.cn/s/abc', passcode: 'Ab12', expired_type: 4, expires_at: 1893456000, title: '测试分享', command: '/~testcommand~:/', text: '/~testcommand~:/\n链接：https://pan.quark.cn/s/abc?pwd=Ab12\n提取码：Ab12' }
const completed: ShareLinkView = { id: 'operation-1', state: 'completed', result, message: null, can_revoke: true }
let wrapper: ReturnType<typeof mount> | undefined
function button(label: string) { return Array.from(document.querySelectorAll<HTMLButtonElement>('.el-dialog button')).find(b => b.textContent?.trim() === label)! }
async function open() { wrapper = mount(CreateShare, { props: { modelValue: false, files }, attachTo: document.body, global: { plugins: [ElementPlus] } }); await wrapper.setProps({ modelValue: true }); await flushPromises() }
async function protection(value: string) { wrapper!.findComponent(ElRadioGroup).vm.$emit('update:modelValue', value); await flushPromises() }
beforeEach(() => {
  vi.resetAllMocks()
  const Observer = globalThis.MutationObserver
  vi.stubGlobal('MutationObserver', class extends Observer { constructor(callback: MutationCallback) { super(callback); return markRaw(this) } })
  backend.create.mockResolvedValue(completed); backend.status.mockResolvedValue(completed); backend.revoke.mockResolvedValue({ ...completed, state: 'revoked', result: null, message: '本次分享已取消', can_revoke: false })
})
afterEach(() => { wrapper?.unmount(); wrapper = undefined; document.body.innerHTML = ''; vi.useRealTimers(); vi.unstubAllGlobals(); vi.restoreAllMocks() })
describe('create cloud share', () => {
  it('submits selected file and folder IDs with chosen expiry and custom password once', async () => {
    let done!: (v: ShareLinkView) => void
    backend.create.mockReturnValueOnce(new Promise(resolve => { done = resolve }))
    await open(); await protection('custom')
    wrapper!.findComponent(ElSelect).vm.$emit('update:modelValue', 3); await flushPromises()
    const input = document.querySelector<HTMLInputElement>('input[placeholder*="4位字母"]')!
    input.value = 'Ab12'; input.dispatchEvent(new Event('input', { bubbles: true })); await flushPromises()
    button('创建分享').click(); button('创建分享').click(); await flushPromises()
    expect(backend.create).toHaveBeenCalledTimes(1)
    expect(backend.create.mock.calls[0][0]).toMatchObject({ fids: ['file-a', 'dir-b'], expired_type: 3, protection: 'custom', passcode: 'Ab12' })
    expect(backend.create.mock.calls[0][0].request_id).toMatch(/^[a-f0-9-]{36}$/)
    expect(button('关闭').disabled).toBe(true)
    done(completed); await flushPromises()
    expect(document.querySelector('textarea')?.value).toContain('提取码：Ab12')
    expect(document.querySelector('textarea')?.value).toContain('/~testcommand~:/')
  })
  it('requires exactly four alphanumeric characters only for custom-password mode', async () => {
    await open(); await protection('custom'); button('创建分享').click(); await flushPromises()
    expect(backend.create).not.toHaveBeenCalled(); expect(document.body.textContent).toContain('4位字母或数字')
    await protection('public'); button('创建分享').click(); await flushPromises()
    expect(backend.create.mock.calls[0][0]).toMatchObject({ protection: 'public', passcode: undefined })
  })
  it('waits for the official async task before displaying a link', async () => {
    vi.useFakeTimers()
    backend.create.mockResolvedValueOnce({ ...completed, state: 'pending', result: null, can_revoke: false })
    await open(); button('创建分享').click(); await flushPromises()
    expect(document.querySelector('textarea')).toBeNull()
    expect(document.body.textContent).toContain('正在创建分享')
    await vi.advanceTimersByTimeAsync(700); await flushPromises()
    expect(backend.status).toHaveBeenCalledWith('operation-1')
    expect(document.querySelector('textarea')?.value).toContain('https://pan.quark.cn/s/abc')
  })
  it('keeps the original request ID and settings when the creation acknowledgement is lost', async () => {
    backend.create.mockRejectedValueOnce(new Error('network interrupted'))
    await open(); button('创建分享').click(); await flushPromises()
    const request = backend.create.mock.calls[0][0]
    expect(document.body.textContent).toContain('结果未确认')
    button('查询本次创建').click(); await flushPromises()
    expect(backend.create).toHaveBeenLastCalledWith(request)
    expect(backend.create.mock.calls[1][0].request_id).toBe(request.request_id)
  })
  it('does not show a link after provider rejection and supports explicit revocation', async () => {
    backend.create.mockResolvedValueOnce({ ...completed, state: 'failed', result: null, message: '分享设置不一致', can_revoke: true })
    vi.spyOn(ElMessageBox, 'confirm').mockResolvedValue('confirm' as Awaited<ReturnType<typeof ElMessageBox.confirm>>)
    await open(); button('创建分享').click(); await flushPromises()
    expect(document.querySelector('textarea')).toBeNull(); expect(document.body.textContent).toContain('分享设置不一致')
    button('取消本次分享').click(); await flushPromises()
    expect(backend.revoke).toHaveBeenCalledWith('operation-1')
    expect(document.body.textContent).toContain('本次分享已取消')
  })
  it('stops polling when the account view is left', async () => {
    vi.useFakeTimers()
    backend.create.mockResolvedValueOnce({ ...completed, state: 'pending', result: null })
    await open(); button('创建分享').click(); await flushPromises()
    wrapper!.unmount(); wrapper = undefined
    await vi.advanceTimersByTimeAsync(5000); await flushPromises()
    expect(backend.status).not.toHaveBeenCalled()
  })
  it('retries command generation without creating another share or copying incomplete content', async () => {
    backend.create.mockResolvedValueOnce({ ...completed, state: 'command_failed', result: { ...result, command: null }, message: '官方口令生成失败，可重试' })
    await open(); button('创建分享').click(); await flushPromises()
    expect(document.querySelector('textarea')).toBeNull();expect(button('复制分享内容')).toBeUndefined()
    expect(document.body.textContent).toContain('口令生成失败')
    button('重试生成口令').click(); await flushPromises()
    expect(backend.create).toHaveBeenCalledTimes(1);expect(backend.status).toHaveBeenCalledWith('operation-1')
    expect(document.querySelector('textarea')?.value).toContain('/~testcommand~:/')
  })
})
