import { defineStore } from 'pinia'
import { ref } from 'vue'
import { quarkClient as apiClient } from './http'
import { setAccountContext, accountContextVersion } from './context'
export interface CaptchaConfig { prefix: string; scene_id: string; slide_scene_id: string }
export interface Membership { member_type: 'NORMAL' | 'MINI_VIP' | 'VIP' | 'SUPER_VIP' | 'EXP_VIP' | 'EXP_SVIP' | 'Z_VIP' | 'UNKNOWN'; expires_at: number | null; total_bytes: number | null; used_bytes: number | null }
export interface AccountPhone { number: string; source: 'provider' | 'sms' | 'note' }
export interface AccountProfile { fingerprint: string; nickname: string; verified_at: number; membership?: Membership | null; phone?: AccountPhone | null; avatar_url?: string | null }
export interface QuarkAccount { state: 'logged_in' | 'logged_out' | 'expired' | 'unknown' | 'mismatch'; profile: AccountProfile | null; message: string | null }
export interface QrLogin { id: string; state: 'waiting' | 'ready' | 'succeeded' | 'expired'; image_data: string | null; expires_at: number; message: string | null; account: AccountProfile | null }
export interface SmsLoginAttempt { id: string; state: 'prepared' | 'captcha_required' | 'sent' | 'ready' | 'succeeded'; masked_phone: string; expires_at: number; resend_at: number; /** seconds to wait, computed by the server at response time */ resend_in: number; captcha: CaptchaConfig; auto_available?: boolean; message: string | null; account: AccountProfile | null }
export interface SavedAccount { id: string; profile: AccountProfile | null; active: boolean; state: 'saved' | 'logged_out' | 'expired' | 'mismatch' }
export interface SavedAccounts { active_id: string; accounts: SavedAccount[] }
/** remote: confirmed = old credential verified as signed out at Quark; unconfirmed = still not confirmed after 3 retries; not_needed = no credential was held. */
export interface RemovedAccount { accounts: SavedAccounts; remote: 'confirmed' | 'unconfirmed' | 'not_needed'; attempts: number; cleanup_complete: boolean; message: string }
export const accountApi = {
  accounts: (): Promise<SavedAccounts> => apiClient.get('/quark-accounts'),
  refresh: (id: string): Promise<QuarkAccount> => apiClient.post(`/quark-accounts/${encodeURIComponent(id)}/refresh`, undefined, { timeout: 35000 }),
  phone: (id: string, phone: string): Promise<AccountProfile> => apiClient.put(`/quark-accounts/${encodeURIComponent(id)}/phone`, { phone }),
  switch: (id: string): Promise<SavedAccounts> => apiClient.post(`/quark-accounts/${encodeURIComponent(id)}/switch`, undefined, { timeout: 70000 }),
  // Sign-out at Quark is retried and verified server-side, which can take up to ~45s.
  remove: (id: string): Promise<RemovedAccount> => apiClient.delete(`/quark-accounts/${encodeURIComponent(id)}`, { timeout: 70000 }),
  smsPrepare: (phone: string): Promise<SmsLoginAttempt> => apiClient.post('/quark-account/sms', { phone }),
  smsSolve: (id: string): Promise<{ captcha_data: string }> => apiClient.post(`/quark-account/sms/${encodeURIComponent(id)}/solve`, undefined, { timeout: 40000 }),
  smsSend: (id: string, captcha_data: string): Promise<SmsLoginAttempt> => apiClient.post(`/quark-account/sms/${encodeURIComponent(id)}/send`, { captcha_data }),
  smsCommit: (id: string, code: string): Promise<SmsLoginAttempt> => apiClient.post(`/quark-account/sms/${encodeURIComponent(id)}/commit`, { code }),
  smsApply: (id: string): Promise<SmsLoginAttempt> => apiClient.post(`/quark-account/sms/${encodeURIComponent(id)}/apply`, undefined, { timeout: 70000 }),
  smsCancel: (id: string): Promise<string> => apiClient.delete(`/quark-account/sms/${encodeURIComponent(id)}`),
  status: (force = false): Promise<QuarkAccount> => apiClient.get('/quark-account', { params: { force } }),
  logout: (): Promise<QuarkAccount> => apiClient.post('/quark-account/logout'),
  begin: (): Promise<QrLogin> => apiClient.post('/quark-account/login'),
  poll: (id: string): Promise<QrLogin> => apiClient.get(`/quark-account/login/${encodeURIComponent(id)}`),
  apply: (id: string): Promise<QrLogin> => apiClient.post(`/quark-account/login/${encodeURIComponent(id)}/apply`, undefined, { timeout: 70000 }),
  cancel: (id: string): Promise<string> => apiClient.delete(`/quark-account/login/${encodeURIComponent(id)}`),
}
export const accountStateText = (state?: QuarkAccount['state']) => ({ logged_in: '已登录', logged_out: '未登录', expired: '登录已失效', unknown: '待验证', mismatch: '账号不匹配' })[state || 'unknown']
export function memberExpired(profile?: AccountProfile | null, now = Date.now()) { const expiry = profile?.membership?.expires_at; return expiry != null && expiry * 1000 <= now }
export function membershipLabel(profile?: AccountProfile | null, now = Date.now()): string {
  const labels = { NORMAL: '普通用户', MINI_VIP: 'MINI VIP', VIP: 'VIP', SUPER_VIP: '超级 VIP', EXP_VIP: '体验 VIP', EXP_SVIP: '体验超级 VIP', Z_VIP: '超级 VIP+', UNKNOWN: '会员状态未知' }
  const type = profile?.membership?.member_type
  if (!type) return '会员待验证'
  return (labels[type] || '会员状态未知') + (memberExpired(profile, now) && type !== 'NORMAL' && type !== 'UNKNOWN' ? ' · 已到期' : '')
}
export function membershipTag(profile?: AccountProfile | null, now = Date.now()): 'info' | 'primary' | 'warning' {
  if (memberExpired(profile, now)) return 'info'
  const type = profile?.membership?.member_type
  return type === 'SUPER_VIP' || type === 'EXP_SVIP' || type === 'Z_VIP' ? 'warning' : type === 'VIP' || type === 'EXP_VIP' ? 'primary' : 'info'
}
export const phoneSourceLabel = (phone?: AccountPhone | null) => phone ? ({ provider: '绑定手机号', sms: '短信验证手机号', note: '手机号备注' })[phone.source] : '手机号未提供'
export const useQuarkAccountStore = defineStore('quark-account', () => {
  const account = ref<QuarkAccount | null>(null)
  const savedAccounts = ref<SavedAccounts | null>(null)
  async function loadAccounts() {
    const before = accountContextVersion.value
    const value = await accountApi.accounts()
    if (before !== accountContextVersion.value) return savedAccounts.value || value
    savedAccounts.value = value
    setAccountContext(value.active_id)
    return value
  }
  async function switchAccount(id: string) {
    const value = await accountApi.switch(id)
    // Invalidate an older status response before it can overwrite the new account.
    revision++; account.value = null; checkedAt = 0; pending = null
    savedAccounts.value = value
    setAccountContext(value.active_id)
    await load(true)
  }
  async function removeAccount(id: string) {
    const wasActive = savedAccounts.value?.active_id === id
    const result = await accountApi.remove(id)
    savedAccounts.value = result.accounts
    setAccountContext(result.accounts.active_id)
    if (wasActive) {
      // The active account changed (or became an empty slot): drop any in-flight status.
      revision++; account.value = null; checkedAt = 0; pending = null
      await load(true)
    }
    return result
  }
  let pending: Promise<QuarkAccount> | null = null
  let checkedAt = 0
  let revision = 0
  function adopt(value: QuarkAccount) { revision++; account.value = value; checkedAt = Date.now() }
  function load(force = false): Promise<QuarkAccount> {
    if (!force && account.value && Date.now() - checkedAt < 30000) return Promise.resolve(account.value)
    if (pending) return pending
    const before = revision
    pending = accountApi.status(force).then(value => { if (before === revision) adopt(value); return account.value || value }).finally(() => { pending = null })
    return pending
  }
  return { account, savedAccounts, adopt, load, loadAccounts, switchAccount, removeAccount }
})
