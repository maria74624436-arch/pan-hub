import { ref } from 'vue'
import type { AxiosInstance } from 'axios'
import { quarkClient } from './http'

// Keep selection in memory. Another tab's switch must fail stale requests instead of
// silently applying an old file selection or action to the newly active account.
let activeId: string | null = null
let pending: Promise<string> | null = null
export const accountContextVersion = ref(0)
export function getAccountContext(): string | null { return activeId }
export function setAccountContext(id: string) {
  if (!id || id === activeId) return
  const previous = activeId
  activeId = id
  if (previous !== null) accountContextVersion.value++
}
export async function ensureAccountContext(): Promise<string> {
  if (activeId) return activeId
  const before = accountContextVersion.value
  if (!pending) pending = quarkClient.get('/quark-accounts').then((value: any) => {
    if (typeof value?.active_id !== 'string' || !Array.isArray(value.accounts)) throw new Error('账号列表响应无效')
    if (before === accountContextVersion.value) setAccountContext(value.active_id)
    return activeId || value.active_id as string
  }).finally(() => { pending = null })
  return pending
}
/** 给夸克客户端加账号上下文请求头；状态查询和账号列表本身不需要 */
export function installAccountContextInterceptor(client: AxiosInstance) {
  client.interceptors.request.use(async config => {
    if (config.url?.startsWith('/web-auth/') || config.url === '/quark-accounts' || config.url === '/status') return config
    // Preserve the original context during authentication retries.
    if (!config.headers.has('X-Quark-Account')) config.headers.set('X-Quark-Account', await ensureAccountContext())
    return config
  })
}
