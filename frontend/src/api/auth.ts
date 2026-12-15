// 认证API封装

import axios from 'axios'
import { addWebAuthInterceptor } from './client'

const apiClient = axios.create({
  baseURL: '/api/v1',
  timeout: 10000,
  headers: {
    'Content-Type': 'application/json'
  }
})

// 添加 Web 认证拦截器（附带令牌；419 时先刷新令牌再重试，刷新失败才跳 Web 登录页）
// 必须在下面的响应拦截器之前注册
addWebAuthInterceptor(apiClient)

// 响应拦截器
apiClient.interceptors.response.use(
    response => response.data,
    error => {
      console.error('API Error:', error)
      return Promise.reject(error)
    }
)

export interface ApiResponse<T> {
  code: number
  message: string
  data?: T
}

export interface QRCode {
  sign: string
  image_base64: string
  qrcode_url: string
  created_at: number
}

/** 当前用户信息（后端 `PublicUserInfo`，已脱敏，不含任何凭证） */
export interface UserAuth {
  uid: number
  username: string
  nickname?: string
  avatar_url?: string
  vip_type?: number
  vip_level?: number
  /** 绑定手机号（百度返回的脱敏号码，如 138*****000；未绑定或旧后端不返回时为空） */
  phone?: string | null
  total_space?: number
  used_space?: number
  login_time: number
}

export interface QRCodeStatus {
  status: 'waiting' | 'scanned' | 'success' | 'expired' | 'failed'
  user?: UserAuth
  reason?: string
}

/**
 * 生成登录二维码
 */
export async function generateQRCode(): Promise<QRCode> {
  const response = (await apiClient.post('/auth/qrcode/generate')) as ApiResponse<QRCode>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '生成二维码失败')
  }
  return response.data
}

/**
 * 查询扫码状态
 *
 * @param sign 二维码 sign
 * @param addMode 是否处于"添加账号"模式。为 true 时附带 `add=true`，
 *   后端会跳过"已有活跃账号即视为登录成功"的短路，避免尚未扫码就误报成功。
 */
export async function getQRCodeStatus(sign: string, addMode = false): Promise<QRCodeStatus> {
  const params = new URLSearchParams({ sign })
  if (addMode) params.set('add', 'true')
  const response = (await apiClient.get(`/auth/qrcode/status?${params.toString()}`)) as ApiResponse<QRCodeStatus>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '查询状态失败')
  }
  return response.data
}

/**
 * 获取当前用户信息
 */
export async function getCurrentUser(): Promise<UserAuth> {
  const response = (await apiClient.get('/auth/user')) as ApiResponse<UserAuth>
  if (response.code === 0 && response.data) {
    return response.data
  }
  // 如果没有数据或者返回错误码，抛出异常
  throw new Error(response.message || '获取用户信息失败')
}

export interface CookieLoginResult {
  user: UserAuth
  message: string
}

/**
 * Cookie 登录
 */
export async function cookieLogin(cookies: string): Promise<CookieLoginResult> {
  const response = (await apiClient.post('/auth/cookie/login', { cookies })) as ApiResponse<UserAuth>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || 'Cookie 登录失败')
  }
  return { user: response.data, message: response.message }
}

export interface VerifyMethod {
  /** 验证字段，如 mobile / bankcard / mobileCarrier */
  field: string
  /** 脱敏手机号等展示文案（百度未返回时为空串） */
  mask: string
}

export interface PasswordLoginData {
  /** success = 已登录；need_verify = 需短信二次验证 */
  status: 'success' | 'need_verify'
  session_id?: string
  methods?: VerifyMethod[]
  user?: UserAuth
}

export interface PasswordLoginResult {
  data: PasswordLoginData
  message: string
}

/**
 * 账号密码登录
 *
 * 陌生 IP 会被百度强制短信二次验证，此时返回 status='need_verify' + session_id，
 * 前端接着调用 sendLoginSmsCode / verifyLoginSmsCode 完成登录。
 */
export async function passwordLogin(username: string, password: string): Promise<PasswordLoginResult> {
  const response = (await apiClient.post('/auth/password/login', {
    username,
    password,
  })) as ApiResponse<PasswordLoginData>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '账号密码登录失败')
  }
  return { data: response.data, message: response.message }
}

/**
 * 发送登录短信验证码（会发真实短信）
 */
export async function sendLoginSmsCode(sessionId: string): Promise<number> {
  const response = (await apiClient.post('/auth/password/send-code', {
    session_id: sessionId,
  })) as ApiResponse<{ sms_code_length: number }>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '发送验证码失败')
  }
  return response.data.sms_code_length
}

/**
 * 提交短信验证码完成登录
 */
export async function verifyLoginSmsCode(sessionId: string, code: string): Promise<CookieLoginResult> {
  const response = (await apiClient.post('/auth/password/verify', {
    session_id: sessionId,
    code,
  })) as ApiResponse<UserAuth>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '验证码校验失败')
  }
  return { user: response.data, message: response.message }
}

/**
 * 短信登录：向手机号发送验证码（会发真实短信）
 *
 * 返回 session_id，提交验证码时带回；重发时把上一次的 session_id 传进来以复用会话。
 */
export async function sendSmsLoginCode(phone: string, sessionId?: string): Promise<string> {
  const response = (await apiClient.post('/auth/sms/send-code', {
    phone,
    session_id: sessionId || undefined,
  })) as ApiResponse<{ session_id: string }>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '发送验证码失败')
  }
  return response.data.session_id
}

/**
 * 短信登录：提交验证码完成登录
 */
export async function smsLogin(sessionId: string, code: string): Promise<CookieLoginResult> {
  const response = (await apiClient.post('/auth/sms/login', {
    session_id: sessionId,
    code,
  })) as ApiResponse<UserAuth>
  if (response.code !== 0 || !response.data) {
    throw new Error(response.message || '短信登录失败')
  }
  return { user: response.data, message: response.message }
}

/**
 * 登出
 */
export async function logout(): Promise<void> {
  await apiClient.post('/auth/logout')
}
