import { mount, flushPromises } from '@vue/test-utils'
import { createPinia, setActivePinia } from 'pinia'
import { beforeEach, afterEach, describe, expect, it, vi } from 'vitest'
import ElementPlus, { ElMessage, ElMessageBox } from 'element-plus'
import AccountView from '../AccountView.vue'
import { accountApi, useQuarkAccountStore, type AccountProfile } from '../account'
const client = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), put: vi.fn(), delete: vi.fn() }))
vi.mock('@/quark/http', () => ({ quarkClient: client, quarkSilentClient: client, getWebAuthAccessToken: () => null, QUARK_API_BASE: '/api/v1/quark' }))
const profile = { fingerprint: 'a'.repeat(64), nickname: 'Alice', verified_at: 1, avatar_url: 'https://image.quark.cn/test-avatar.png' }
const waiting = () => ({ id: 'qr-one', state: 'waiting', image_data: 'data:image/svg+xml;base64,PHN2Zy8+', expires_at: Math.floor(Date.now() / 1000) + 180, message: null, account: null })
let wrapper: ReturnType<typeof mount> | undefined
function button(text: string) { return wrapper!.findAll('button').find(b => b.text().trim() === text)! }
function render() { const pinia = createPinia(); setActivePinia(pinia); wrapper = mount(AccountView, { attachTo: document.body, global: { plugins: [pinia, ElementPlus] } }); return wrapper }
beforeEach(() => {
  vi.restoreAllMocks(); vi.resetAllMocks(); vi.spyOn(accountApi, 'accounts').mockResolvedValue({ active_id: 'default', accounts: [] }); client.get.mockResolvedValue({ state: 'logged_out', profile: null, message: null })
  client.post.mockImplementation((path: string) => path === '/quark-account/login' ? Promise.resolve(waiting()) : Promise.resolve('paused'))
  client.delete.mockResolvedValue('cancelled')
})
afterEach(() => { wrapper?.unmount(); vi.useRealTimers(); document.body.innerHTML = ''; localStorage.clear() })
describe('Quark account controls', () => {
  it('offers only QR and SMS login while displaying the existing account', async () => {
    client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
    const w = render(); await flushPromises()
    expect(w.text()).toContain('Alice'); expect(w.text()).toContain('已登录')
    expect(w.text()).toContain('管理服务端使用的夸克网盘账号')
    expect(w.findAll('[role=tab]').map(tab => tab.text())).toEqual(['扫码登录', '手机号登录'])
    expect(w.find('#pane-cookie').exists()).toBe(false)
    expect('cookie' in accountApi).toBe(false)
    // Sessions are re-verified by the server's periodic check; no manual verify button.
    expect(w.text()).not.toContain('验证当前会话')
    expect(w.text()).toContain('退出网盘账号')
  })
  it('applies a QR confirmation once and updates the account badge state', async () => {
    vi.useFakeTimers(); render(); await flushPromises()
    await button('生成登录二维码').trigger('click'); await flushPromises()
    expect(wrapper!.find('img[alt="夸克账号登录二维码"]').exists()).toBe(true)
    client.get.mockResolvedValue({ ...waiting(), state: 'ready', image_data: null, account: profile })
    client.post.mockResolvedValue({ ...waiting(), state: 'succeeded', image_data: null, account: profile })
    await vi.advanceTimersByTimeAsync(2000); await flushPromises()
    expect(client.post.mock.calls.filter(c => c[0] === '/quark-account/login/qr-one/apply')).toHaveLength(1)
    expect(useQuarkAccountStore().account?.profile?.nickname).toBe('Alice')
  })
  it('does not apply a late poll response after the QR flow has been cancelled', async () => {
    vi.useFakeTimers(); render(); await flushPromises()
    await button('生成登录二维码').trigger('click'); await flushPromises()
    let respond!: (value: unknown) => void
    client.get.mockReturnValueOnce(new Promise(resolve => { respond = resolve }))
    await vi.advanceTimersByTimeAsync(2000)
    await button('取消扫码').trigger('click'); await flushPromises()
    respond({ ...waiting(), state: 'ready', account: profile }); await flushPromises()
    expect(client.delete).toHaveBeenCalledWith('/quark-account/login/qr-one')
    expect(client.post.mock.calls.some(c => c[0].endsWith('/apply'))).toBe(false)
  })
  it('waits for a pending create request before exposing a QR, and cancels it on navigation', async () => {
    let respond!: (value: unknown) => void
    client.post.mockReturnValueOnce(new Promise(resolve => { respond = resolve }))
    render(); await flushPromises()
    await button('生成登录二维码').trigger('click'); await button('生成登录二维码').trigger('click')
    expect(client.post).toHaveBeenCalledTimes(1)
    wrapper!.unmount(); wrapper = undefined
    respond(waiting()); await flushPromises()
    expect(client.delete).toHaveBeenCalledWith('/quark-account/login/qr-one')
  })
  it('does not start two fresh QR sessions while a previous cancellation is still pending', async () => {
    render(); await flushPromises(); await button('生成登录二维码').trigger('click'); await flushPromises()
    let finishCancel!: (value: string) => void
    client.delete.mockReturnValueOnce(new Promise(resolve => { finishCancel = resolve }))
    await button('刷新二维码').trigger('click'); await flushPromises()
    await button('生成登录二维码').trigger('click'); await flushPromises()
    expect(client.post.mock.calls.filter(c => c[0] === '/quark-account/login')).toHaveLength(1)
    finishCancel('cancelled'); await flushPromises()
    expect(client.post.mock.calls.filter(c => c[0] === '/quark-account/login')).toHaveLength(2)
  })
  it('does not overwrite a new login result with an older status request', async () => {
    const pinia = createPinia(); setActivePinia(pinia)
    let respond!: (value: unknown) => void
    client.get.mockReturnValueOnce(new Promise(resolve => { respond = resolve }))
    const store = useQuarkAccountStore(); const pending = store.load()
    store.adopt({ state: 'logged_in', profile, message: null })
    respond({ state: 'logged_out', profile: null, message: null }); await pending
    expect(store.account?.state).toBe('logged_in')
    expect(store.account?.profile?.nickname).toBe('Alice')
  })

})

it('lists saved accounts and switches without submitting login credentials', async () => {
  const bob = { fingerprint: 'b'.repeat(64), nickname: 'Bob', verified_at: 2 }
  const saved = [{ id: 'default', profile, active: true, state: 'saved' as const }, { id: bob.fingerprint, profile: bob, active: false, state: 'saved' as const }]
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: saved })
  client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
  render(); await flushPromises()
  expect(wrapper!.text()).toContain('已保存账号'); expect(wrapper!.text()).toContain('Bob')
  client.post.mockResolvedValueOnce({ active_id: bob.fingerprint, accounts: saved.map(a => ({ ...a, active: a.id === bob.fingerprint })) })
  client.get.mockResolvedValue({ state: 'logged_in', profile: bob, message: null })
  await button('切换').trigger('click'); await flushPromises()
  expect(client.post).toHaveBeenCalledWith(`/quark-accounts/${bob.fingerprint}/switch`, undefined, { timeout: 70000 })
  expect(useQuarkAccountStore().account?.profile?.nickname).toBe('Bob')
  expect(client.post.mock.calls.some(c => c[0].includes('/cookie') || c[0].includes('/sms'))).toBe(false)
})
it('retains the current account and shows a failed switch without silently changing selection', async () => {
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: [{ id: 'default', profile, active: true, state: 'saved' }, { id: 'b'.repeat(64), profile: { ...profile, nickname: 'Bob' }, active: false, state: 'saved' }] })
  client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
  client.post.mockRejectedValueOnce(new Error('当前账号已切换，请刷新页面后重试'))
  render(); await flushPromises(); await button('切换').trigger('click'); await flushPromises()
  expect(useQuarkAccountStore().account?.profile?.nickname).toBe('Alice')
  expect(wrapper!.text()).toContain('请刷新页面后重试')
})

it('distinguishes ordinary, VIP and super VIP accounts and identifies phone sources', async () => {
  const make = (name: string, type: 'NORMAL' | 'VIP' | 'SUPER_VIP', source: 'sms' | 'provider' | 'note'): AccountProfile => ({
    fingerprint: name[0].toLowerCase().repeat(64), nickname: name, verified_at: 1, avatar_url: 'https://image.quark.cn/test-avatar.png',
    membership: { member_type: type, expires_at: type === 'NORMAL' ? null : 1893456000, used_bytes: 1024, total_bytes: 2048 },
    phone: { number: '138****5678', source },
  })
  const people = [make('Alice', 'NORMAL', 'sms'), make('Bob', 'VIP', 'provider'), make('Carol', 'SUPER_VIP', 'note')]
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: people.map((p, i) => ({ id: i ? p.fingerprint : 'default', profile: p, active: i === 0, state: 'saved' })) })
  client.get.mockResolvedValue({ state: 'logged_in', profile: people[0], message: null })
  const w = render(); await flushPromises()
  const rows = w.findAll('.saved-account')
  expect(rows[0].text()).toContain('普通用户'); expect(rows[0].text()).toContain('短信验证手机号')
  expect(rows[1].text()).toContain('VIP'); expect(rows[1].text()).toContain('绑定手机号')
  expect(rows[2].text()).toContain('超级 VIP'); expect(rows[2].text()).toContain('手机号备注')
  expect(rows[1].text()).toContain('会员到期'); expect(rows[2].text()).toContain('空间')
})

it('refreshes an inactive account without switching the current account', async () => {
  const bob: AccountProfile = { ...profile, fingerprint: 'b'.repeat(64), nickname: 'Bob' }
  const saved = [{ id: 'default', profile, active: true, state: 'saved' as const }, { id: bob.fingerprint, profile: bob, active: false, state: 'saved' as const }]
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: saved })
  client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
  const w = render(); await flushPromises()
  const fresh: AccountProfile = { ...bob, membership: { member_type: 'SUPER_VIP', expires_at: 1893456000, total_bytes: 6601096298496, used_bytes: 1024 } }
  client.post.mockResolvedValueOnce({ state: 'logged_in', profile: fresh, message: null })
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: [saved[0], { ...saved[1], profile: fresh }] })
  await w.find(`[data-account-id="${bob.fingerprint}"]`).findAll('button').find(b => b.text() === '刷新资料')!.trigger('click'); await flushPromises()
  expect(client.post).toHaveBeenCalledWith(`/quark-accounts/${bob.fingerprint}/refresh`, undefined, { timeout: 35000 })
  expect(useQuarkAccountStore().account?.profile?.nickname).toBe('Alice')
  expect(w.find(`[data-account-id="${bob.fingerprint}"]`).text()).toContain('超级 VIP')
  expect(client.post.mock.calls.some(c => c[0].endsWith('/switch'))).toBe(false)
})

it('waits for a phone note acknowledgement, then displays only the masked result', async () => {
  const saved = { id: 'default', profile, active: true, state: 'saved' as const }
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: [saved] })
  client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
  const w = render(); await flushPromises()
  await w.find('[data-account-id="default"]').findAll('button').find(b => b.text() === '补充手机号')!.trigger('click'); await flushPromises()
  const dialog = Array.from(document.querySelectorAll<HTMLElement>('.el-dialog')).find(d => d.textContent?.includes('手机号备注'))!
  const input = dialog.querySelector<HTMLInputElement>('input[type=tel]')!
  input.value = '13800001234'; input.dispatchEvent(new Event('input', { bubbles: true })); await flushPromises()
  let acknowledge!: (p: AccountProfile) => void
  client.put.mockReturnValueOnce(new Promise(resolve => { acknowledge = resolve }))
  const save = Array.from(dialog.querySelectorAll<HTMLButtonElement>('button')).find(b => b.textContent?.trim() === '保存备注')!
  save.click(); save.click(); await flushPromises()
  expect(client.put).toHaveBeenCalledTimes(1)
  expect(client.put).toHaveBeenCalledWith('/quark-accounts/default/phone', { phone: '13800001234' })
  expect(w.find('[data-account-id="default"]').text()).not.toContain('138****1234')
  const updated: AccountProfile = { ...profile, phone: { number: '138****1234', source: 'note' } }
  vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: [{ ...saved, profile: updated }] })
  acknowledge(updated); await flushPromises()
  expect(w.find('[data-account-id="default"]').text()).toContain('138****1234')
  expect(input.value).toBe(''); expect(JSON.stringify(localStorage)).not.toContain('13800001234')
})

it('loads missing saved-account avatars without switching accounts', async () => {
  const missing = { ...profile, avatar_url: undefined }
  const saved = { id: 'default', profile: missing, active: true, state: 'saved' as const }
  vi.mocked(accountApi.accounts).mockResolvedValueOnce({ active_id: 'default', accounts: [saved] }).mockResolvedValue({ active_id: 'default', accounts: [{ ...saved, profile }] })
  vi.spyOn(accountApi, 'refresh').mockResolvedValue({ state: 'logged_in', profile, message: null })
  client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
  const w = render(); await flushPromises()
  expect(accountApi.refresh).toHaveBeenCalledWith('default')
  expect(w.find('[data-account-id="default"] .account-avatar img').attributes('src')).toBe(profile.avatar_url)
  expect(client.post.mock.calls.some(c => c[0].endsWith('/switch'))).toBe(false)
})

describe('removing a saved account', () => {
  const bob: AccountProfile = { ...profile, fingerprint: 'b'.repeat(64), nickname: 'Bob' }
  const saved = [{ id: 'default', profile, active: true, state: 'saved' as const }, { id: bob.fingerprint, profile: bob, active: false, state: 'saved' as const }]
  const confirm = () => vi.spyOn(ElMessageBox, 'confirm').mockResolvedValue('confirm' as Awaited<ReturnType<typeof ElMessageBox.confirm>>)
  function rowButton(id: string, text: string) { return wrapper!.find(`[data-account-id="${id}"]`).findAll('button').find(b => b.text().trim() === text)! }
  beforeEach(() => {
    vi.mocked(accountApi.accounts).mockResolvedValue({ active_id: 'default', accounts: saved })
    client.get.mockResolvedValue({ state: 'logged_in', profile, message: null })
  })
  it('does nothing when the confirmation is cancelled', async () => {
    vi.spyOn(ElMessageBox, 'confirm').mockRejectedValue('cancel')
    render(); await flushPromises()
    await rowButton(bob.fingerprint, '移除').trigger('click'); await flushPromises()
    expect(client.delete.mock.calls.some(c => c[0].startsWith('/quark-accounts/'))).toBe(false)
  })
  it('removes an inactive account after confirmation without changing the current account', async () => {
    const box = confirm(); const success = vi.spyOn(ElMessage, 'success')
    render(); await flushPromises()
    client.delete.mockResolvedValueOnce({ accounts: { active_id: 'default', accounts: [saved[0]] }, remote: 'confirmed', attempts: 1, cleanup_complete: true, message: '已在夸克服务端退出该账号，并从本服务移除' })
    await rowButton(bob.fingerprint, '移除').trigger('click'); await flushPromises()
    expect(box.mock.calls[0][0]).toContain('已下载完成的文件保留')
    expect(client.delete).toHaveBeenCalledWith(`/quark-accounts/${bob.fingerprint}`, { timeout: 70000 })
    expect(wrapper!.text()).not.toContain('Bob')
    expect(useQuarkAccountStore().account?.profile?.nickname).toBe('Alice')
    expect(success).toHaveBeenCalledWith('已在夸克服务端退出该账号，并从本服务移除')
  })
  it('reloads the status after removing the active account and warns when sign-out was not confirmed', async () => {
    confirm()
    render(); await flushPromises()
    client.delete.mockResolvedValueOnce({ accounts: { active_id: bob.fingerprint, accounts: [{ ...saved[1], active: true }] }, remote: 'unconfirmed', attempts: 4, cleanup_complete: true, message: '已从本服务移除并删除登录凭据，但重试3次后仍未确认夸克服务端已退出该登录' })
    client.get.mockResolvedValue({ state: 'logged_in', profile: bob, message: null })
    await rowButton('default', '移除').trigger('click'); await flushPromises()
    expect(client.delete).toHaveBeenCalledWith('/quark-accounts/default', { timeout: 70000 })
    expect(useQuarkAccountStore().savedAccounts?.active_id).toBe(bob.fingerprint)
    expect(useQuarkAccountStore().account?.profile?.nickname).toBe('Bob')
    expect(document.body.textContent).toContain('重试3次后仍未确认')
  })
  it('shows a failed removal on the account row and keeps it listed', async () => {
    confirm()
    render(); await flushPromises()
    client.delete.mockRejectedValueOnce(new Error('目录扫描正在运行，请稍后再移除账号'))
    await rowButton(bob.fingerprint, '移除').trigger('click'); await flushPromises()
    expect(wrapper!.find(`[data-account-id="${bob.fingerprint}"]`).text()).toContain('目录扫描正在运行')
  })
})
