import { mount, flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import ElementPlus, { ElMessage } from 'element-plus'
import SmsLogin from '../SmsLogin.vue'
import { accountApi, useQuarkAccountStore } from '../account'
const backend = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), delete: vi.fn() }))
vi.mock('@/quark/http', () => ({ quarkClient: backend, quarkSilentClient: backend, getWebAuthAccessToken: () => null, QUARK_API_BASE: '/api/v1/quark' }))
const profile = { fingerprint: 'a'.repeat(64), nickname: 'SmsUser', verified_at: 1 }
const prepared = () => ({ id: 'sms-one', state: 'prepared', auto_available: true, masked_phone: '138****0000', expires_at: Math.floor(Date.now() / 1000) + 600, resend_at: 0, resend_in: 0, captcha: { prefix: 'prefix', scene_id: 'scene', slide_scene_id: 'slide' }, message: null, account: null })
let wrapper: ReturnType<typeof mount> | undefined
function button(text: string) { return wrapper!.findAll('button').find(b => b.text().trim() === text)! }
function phone() { return wrapper!.find<HTMLInputElement>('input[autocomplete=tel]') }
function code() { return wrapper!.find<HTMLInputElement>('input[autocomplete=one-time-code]') }
function render() { const pinia = createPinia(); setActivePinia(pinia); wrapper = mount(SmsLogin, { props: { active: true }, global: { plugins: [pinia, ElementPlus] } }); return wrapper }
async function send() { await phone().setValue('13800000000'); await button('获取验证码').trigger('click'); await flushPromises() }
beforeEach(() => {
  vi.restoreAllMocks(); vi.resetAllMocks(); vi.spyOn(accountApi, 'accounts').mockResolvedValue({ active_id: 'default', accounts: [] }); backend.delete.mockResolvedValue('cancelled')
  backend.post.mockImplementation((path: string) => {
    if (path.endsWith('/sms')) return Promise.resolve(prepared())
    if (path.endsWith('/solve')) return Promise.resolve({ captcha_data: 'automatic-proof' })
    if (path.endsWith('/send')) return Promise.resolve({ ...prepared(), state: 'sent', resend_at: Math.floor(Date.now() / 1000) + 60, resend_in: 60 })
    if (path.endsWith('/commit')) return Promise.resolve({ ...prepared(), state: 'ready', account: profile })
    if (path.endsWith('/apply')) return Promise.resolve({ ...prepared(), state: 'succeeded', account: profile })
    return Promise.resolve('paused')
  })
})
afterEach(() => { wrapper?.unmount(); vi.useRealTimers(); localStorage.clear() })
describe('automatic Quark SMS verification', () => {
  it('never sends on mount or phone input and has no manual verification controls', async () => {
    render(); await flushPromises(); await phone().setValue('123')
    expect(backend.post).not.toHaveBeenCalled(); expect(button('获取验证码').attributes('disabled')).toBeDefined()
    expect(wrapper!.find('input[type=checkbox]').exists()).toBe(false)
    expect(wrapper!.text()).not.toContain('手动'); expect(wrapper!.find('.captcha-host').exists()).toBe(false)
  })
  it('solves automatically before sending exactly once after a user click', async () => {
    render(); await send()
    expect(backend.post).toHaveBeenNthCalledWith(1, '/quark-account/sms', { phone: '13800000000' })
    expect(backend.post).toHaveBeenNthCalledWith(2, '/quark-account/sms/sms-one/solve', undefined, { timeout: 40000 })
    expect(backend.post).toHaveBeenNthCalledWith(3, '/quark-account/sms/sms-one/send', { captcha_data: 'automatic-proof' })
    expect(wrapper!.text()).toContain('60 秒后重发')
  })
  it('stops without sending when automatic verification fails and never prompts manual dragging', async () => {
    backend.post.mockImplementation((path: string) => path.endsWith('/sms') ? Promise.resolve(prepared()) : Promise.reject(new Error('自动验证未通过')))
    render(); await send()
    expect(backend.post.mock.calls.some(c => c[0].endsWith('/send'))).toBe(false)
    expect(wrapper!.text()).toContain('自动验证未通过'); expect(wrapper!.text()).not.toContain('手动')
  })
  it('does not send when the configured verification browser is unavailable', async () => {
    backend.post.mockResolvedValueOnce({ ...prepared(), auto_available: false })
    render(); await send()
    expect(backend.post).toHaveBeenCalledTimes(1); expect(wrapper!.text()).toContain('服务未就绪')
  })
  it('verifies the SMS code, applies the account and clears sensitive inputs', async () => {
    render(); await send(); await code().setValue('1234'); await button('验证并登录').trigger('click'); await flushPromises()
    expect(backend.post).toHaveBeenCalledWith('/quark-account/sms/sms-one/commit', { code: '1234' })
    expect(useQuarkAccountStore().account?.profile?.nickname).toBe('SmsUser')
    expect(phone().element.value).toBe(''); expect(code().element.value).toBe('')
    expect(JSON.stringify(localStorage)).not.toContain('13800000000')
  })
  it('invalidates an old phone attempt and retains cooldown after changing the phone', async () => {
    render(); await send(); await phone().setValue('13900000000'); await flushPromises()
    expect(backend.delete).toHaveBeenCalledWith('/quark-account/sms/sms-one'); expect(wrapper!.text()).toContain('秒后重发')
  })
  it('discards late automatic results after the login page is left', async () => {
    let finish!: (value: unknown) => void
    backend.post.mockImplementation((path: string) => path.endsWith('/sms') ? Promise.resolve(prepared()) : new Promise(resolve => { finish = resolve }))
    render(); await phone().setValue('13800000000'); await button('获取验证码').trigger('click'); await flushPromises()
    await wrapper!.setProps({ active: false }); await flushPromises(); finish({ captcha_data: 'late-proof' }); await flushPromises()
    expect(backend.post.mock.calls.some(c => c[0].endsWith('/send'))).toBe(false)
  })
  it('does not duplicate automatic verification while a preparation request is pending', async () => {
    let finish!: (value: unknown) => void; backend.post.mockReturnValueOnce(new Promise(resolve => { finish = resolve }))
    render(); await phone().setValue('13800000000'); await button('获取验证码').trigger('click'); await button('获取验证码').trigger('click')
    expect(backend.post).toHaveBeenCalledTimes(1); finish(prepared()); await flushPromises()
    expect(backend.post.mock.calls.filter(c => c[0].endsWith('/solve'))).toHaveLength(1)
    expect(backend.post.mock.calls.filter(c => c[0].endsWith('/send'))).toHaveLength(1)
  })
  it('automatically verifies again when a sent code is explicitly resent after cooldown', async () => {
    vi.useFakeTimers()
    render(); await send(); await vi.advanceTimersByTimeAsync(61000)
    await button('获取验证码').trigger('click'); await flushPromises()
    expect(backend.post.mock.calls.filter(c => c[0].endsWith('/solve'))).toHaveLength(2)
    expect(backend.post.mock.calls.filter(c => c[0].endsWith('/send'))).toHaveLength(2)
  })
  it('retains a provider risk requirement without automatically sending a second SMS', async () => {
    vi.useFakeTimers()
    backend.post.mockImplementation((path: string) => {
      if (path.endsWith('/sms')) return Promise.resolve(prepared())
      if (path.endsWith('/solve')) return Promise.resolve({ captcha_data: 'automatic-proof' })
      return Promise.resolve({ ...prepared(), state: 'captcha_required', message: '请在冷却结束后重试', resend_at: Math.floor(Date.now() / 1000) + 60, resend_in: 60 })
    })
    render(); await send(); await vi.advanceTimersByTimeAsync(61000)
    expect(backend.post.mock.calls.filter(c => c[0].endsWith('/send'))).toHaveLength(1)
    expect(wrapper!.text()).not.toContain('手动')
    await button('获取验证码').trigger('click'); await flushPromises()
    expect(backend.post.mock.calls.filter(c => c[0].endsWith('/solve'))).toHaveLength(2)
  })
})

describe('SMS feedback while requesting a code', () => {
  it('normalizes pasted numbers and explains an invalid one instead of silently disabling the button', async () => {
    render(); await phone().setValue('+86 138-0000-0000'); await flushPromises()
    expect(phone().element.value).toBe('13800000000')
    expect(button('获取验证码').attributes('disabled')).toBeUndefined()
    await phone().setValue('23800000000'); await flushPromises()
    expect(wrapper!.text()).toContain('请输入以 1 开头的 11 位中国大陆手机号')
    expect(button('获取验证码').attributes('disabled')).toBeDefined()
    await phone().setValue('138'); await flushPromises()
    expect(wrapper!.text()).not.toContain('请输入以 1 开头')
  })
  it('shows what it is doing during verification and keeps a sent confirmation visible', async () => {
    let finish!: (value: unknown) => void
    backend.post.mockImplementation((path: string) => {
      if (path.endsWith('/sms')) return Promise.resolve(prepared())
      if (path.endsWith('/solve')) return new Promise(resolve => { finish = resolve })
      if (path.endsWith('/send')) return Promise.resolve({ ...prepared(), state: 'sent', resend_at: Math.floor(Date.now() / 1000) + 60, resend_in: 60 })
      return Promise.resolve('paused')
    })
    render(); await send()
    expect(wrapper!.text()).toContain('正在进行官方安全验证，约需 10 秒')
    finish({ captcha_data: 'automatic-proof' }); await flushPromises()
    expect(wrapper!.text()).not.toContain('正在进行官方安全验证')
    expect(wrapper!.text()).toContain('验证码已发送至 138****0000')
  })
  it('says the SMS was not sent when the user leaves the phone tab during verification', async () => {
    const warn = vi.spyOn(ElMessage, 'warning')
    let finish!: (value: unknown) => void
    backend.post.mockImplementation((path: string) => {
      if (path.endsWith('/sms')) return Promise.resolve(prepared())
      if (path.endsWith('/solve')) return new Promise(resolve => { finish = resolve })
      return Promise.resolve({ ...prepared(), state: 'sent' })
    })
    render(); await send()
    await wrapper!.setProps({ active: false }); await flushPromises()
    expect(warn).toHaveBeenCalledWith('已离开手机号登录，本次获取验证码已取消，未发送短信')
    finish({ captcha_data: 'automatic-proof' }); await flushPromises()
    expect(backend.post.mock.calls.some(c => c[0].endsWith('/send'))).toBe(false)
  })
  it('explains a click during the shared cooldown instead of returning silently', async () => {
    const info = vi.spyOn(ElMessage, 'info')
    backend.post.mockResolvedValueOnce({ ...prepared(), resend_at: Math.floor(Date.now() / 1000) + 40, resend_in: 40 })
    render(); await send()
    expect(info).toHaveBeenCalledWith('距离上次发送不足 60 秒，请在倒计时结束后再获取验证码')
    expect(backend.post).toHaveBeenCalledTimes(1)
  })
})

it('starts verification on the first click even when the device clock is minutes behind the server', async () => {
  // Server time is 5 minutes ahead of this browser: resend_at looks far in the future, but no wait is required.
  backend.post.mockImplementation((path: string) => {
    if (path.endsWith('/sms')) return Promise.resolve({ ...prepared(), resend_at: Math.floor(Date.now() / 1000) + 300, resend_in: 0 })
    if (path.endsWith('/solve')) return Promise.resolve({ captcha_data: 'automatic-proof' })
    if (path.endsWith('/send')) return Promise.resolve({ ...prepared(), state: 'sent', resend_at: Math.floor(Date.now() / 1000) + 360, resend_in: 60 })
    return Promise.resolve('paused')
  })
  const info = vi.spyOn(ElMessage, 'info')
  render(); await send()
  expect(backend.post.mock.calls.map(c => c[0])).toEqual(['/quark-account/sms', '/quark-account/sms/sms-one/solve', '/quark-account/sms/sms-one/send'])
  expect(info).not.toHaveBeenCalled()
  // The countdown follows the server's 60 seconds, not the skewed 360-second timestamp.
  expect(wrapper!.text()).toMatch(/(59|60) 秒后重发/)
})
