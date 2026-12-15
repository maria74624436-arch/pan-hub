// 夸克页面专用的 HTTP 客户端：统一挂在 /api/v1/quark 下。
// 复用公共的 Web 认证（Bearer 令牌、419 刷新后重试），但与百度的 apiClient 分开，
// 这样夸克的 X-Quark-Account 请求头不会带到百度请求里。
import { createApiClient, getWebAuthAccessToken } from '@/api/client'

export const QUARK_API_BASE = '/api/v1/quark'

// 两个客户端都不计入全局后端健康状态：夸克把上游错误映射成 5xx，
// 计入会误报“无法连接后端服务”，并让百度页面的轮询降频。

/** 普通客户端：业务错误弹出提示 */
export const quarkClient = createApiClient({ baseURL: QUARK_API_BASE, trackHealth: false })

/** 静默客户端：用于轮询等不需要弹提示的请求 */
export const quarkSilentClient = createApiClient({
  baseURL: QUARK_API_BASE,
  showErrorMessage: false,
  trackHealth: false,
})

export { getWebAuthAccessToken }
