<template>
  <div class="login-container" :class="{ 'is-mobile': isMobile, 'tips-expanded': !tipsCollapsed }">
    <!-- 右上角小贴士（仅二维码登录时显示） -->
    <div v-show="activeTab === 'qrcode'" class="tips-card" :class="{ collapsed: tipsCollapsed }">
      <div class="tips-header" @click="tipsCollapsed = !tipsCollapsed">
        <div class="tips-title">
          <span class="tips-title-icon">
            <el-icon :size="15">
              <InfoFilled />
            </el-icon>
          </span>
          <span>扫码登录指南</span>
        </div>
        <el-icon :size="14" class="collapse-icon" :class="{ rotated: tipsCollapsed }">
          <ArrowDown />
        </el-icon>
      </div>

      <div v-show="!tipsCollapsed" class="tips-content">
        <div class="tips-section">
          <h4>操作步骤</h4>
          <ol>
            <li>打开百度网盘 APP</li>
            <li>点击"扫一扫"功能</li>
            <li>扫描页面上的二维码</li>
            <li><strong>在 APP 中点击确认登录</strong></li>
          </ol>
        </div>

        <div class="tips-section warning">
          <h4>重要提示</h4>
          <ul>
            <li><strong>扫码后请保持 APP 打开</strong></li>
            <li>不要立即在 APP 中点击确认，先稍等片刻</li>
            <li>等待网页显示“扫码成功”后，再按提示继续操作</li>
          </ul>
        </div>

        <div class="tips-section info">
          <p class="small-text">
            <el-icon :size="14"><Warning /></el-icon>
            如果在网页提示成功前关闭 APP，可能导致登录失败。如失败，请点击“重新扫码”重试。
          </p>
        </div>
      </div>
    </div>

    <div class="login-card">
      <!-- Logo 和标题 -->
      <div class="header">
        <div class="logo">
          <svg viewBox="0 0 48 48" width="44" height="44" fill="none" aria-hidden="true">
            <rect x="2" y="2" width="44" height="44" rx="14" fill="url(#loginBrandGrad)" />
            <path
              d="M14.5 29.2c0-3.1 2.4-5.5 5.5-5.7 1.1-3.3 4.1-5.6 7.7-5.6 4.5 0 8.1 3.6 8.1 8.1 0 .3 0 .6-.1.9 1.8.8 3 2.5 3 4.5 0 2.7-2.2 4.8-4.8 4.8H19.1c-2.6 0-4.6-2-4.6-4.6v-2.4Z"
              fill="#fff"
              fill-opacity=".96"
            />
            <defs>
              <linearGradient id="loginBrandGrad" x1="2" y1="2" x2="46" y2="46" gradientUnits="userSpaceOnUse">
                <stop stop-color="#3b82f6" />
                <stop offset="1" stop-color="#1d4ed8" />
              </linearGradient>
            </defs>
          </svg>
        </div>
        <h1>{{ isAddAccountMode ? '添加百度账号' : 'PanHub 百度网盘' }}</h1>
        <p class="subtitle">
          {{ isAddAccountMode ? '当前账号将保持登录，登录新账号后自动切换' : '高性能多网盘客户端 · Rust + Vue 3' }}
        </p>
        <!-- 只用夸克网盘时无需登录百度 -->
        <button
          v-if="!isAddAccountMode"
          type="button"
          class="quark-entry-pill"
          @click="router.push('/quark/files')"
        >
          <span class="quark-dot" />
          <span>直接使用夸克网盘</span>
          <span class="quark-arrow">→</span>
        </button>
      </div>

      <!-- 多账号 add 模式横幅 -->
      <el-alert
          v-if="isAddAccountMode"
          type="info"
          show-icon
          :closable="false"
          class="add-account-banner"
      >
        <template #default>
          <div class="add-account-banner__content">
            <span>正在添加新账号；当前已有 <strong>{{ authStore.accounts.length }}</strong> 个账号。</span>
            <el-button text type="primary" size="small" @click="router.push({ path: '/settings', query: { tab: 'accounts' } })">
              返回账号管理
            </el-button>
          </div>
        </template>
      </el-alert>

      <!-- 登录方式切换 Tab -->
      <div class="login-tabs">
        <button
            class="tab-btn"
            :class="{ active: activeTab === 'qrcode' }"
            @click="switchTab('qrcode')"
        >
          <el-icon :size="16"><Camera /></el-icon>
          <span>扫码登录</span>
        </button>
        <button
            class="tab-btn"
            :class="{ active: activeTab === 'password' }"
            @click="switchTab('password')"
        >
          <el-icon :size="16"><User /></el-icon>
          <span>账密登录</span>
        </button>
        <button
            class="tab-btn"
            :class="{ active: activeTab === 'sms' }"
            @click="switchTab('sms')"
        >
          <el-icon :size="16"><Iphone /></el-icon>
          <span>短信登录</span>
        </button>
        <button
            class="tab-btn"
            :class="{ active: activeTab === 'cookie' }"
            @click="switchTab('cookie')"
        >
          <el-icon :size="16"><Key /></el-icon>
          <span>Cookie 登录</span>
        </button>
      </div>

      <!-- 二维码区域 -->
      <div v-show="activeTab === 'qrcode'" class="qrcode-section">
        <div v-if="loading" class="loading">
          <el-icon class="is-loading" :size="32">
            <Loading />
          </el-icon>
          <p>正在生成二维码...</p>
        </div>

        <div v-else-if="error" class="error-state">
          <el-icon :size="48" color="#f56c6c">
            <CircleClose />
          </el-icon>
          <p class="error-text">{{ error }}</p>
          <el-button type="primary" @click="refreshQRCode">
            <el-icon><Refresh /></el-icon>
            重新获取
          </el-button>
        </div>

        <div v-else-if="qrcode" class="qrcode-content">
          <!-- 二维码图片 -->
          <div class="qrcode-image">
            <img :src="qrcodeUrl" alt="登录二维码" />

            <!-- 过期遮罩 -->
            <div v-if="isExpired" class="expired-mask">
              <el-icon :size="48" color="#ffffff">
                <RefreshRight />
              </el-icon>
              <p>二维码已过期</p>
              <el-button type="primary" size="large" @click="refreshQRCode">
                刷新二维码
              </el-button>
            </div>

            <!-- 扫描成功遮罩 -->
            <div v-else-if="isScanned" class="scanned-mask">
              <el-icon :size="48" color="#ffffff">
                <SuccessFilled />
              </el-icon>
              <p class="success-text">扫描成功！</p>
              <p class="hint-text">请在手机上确认登录</p>
              <el-button type="success" size="large" plain @click="refreshQRCode">
                <el-icon><Refresh /></el-icon>
                重新扫码
              </el-button>
            </div>
          </div>

          <!-- 扫码提示 -->
          <div class="scan-tips">
            <div v-if="!isScanned" class="tip-item">
              <el-icon :size="20" color="#409eff">
                <Camera />
              </el-icon>
              <span>请使用百度APP扫描二维码登录</span>
            </div>
            <div v-else class="tip-item success">
              <div class="success-header">
                <el-icon :size="24" color="#67c23a">
                  <SuccessFilled />
                </el-icon>
                <span class="success-title">扫描成功！</span>
              </div>
              <div class="important-notes">
                <div class="note-item highlight">
                  <el-icon :size="18" color="#e6a23c">
                    <Warning />
                  </el-icon>
                  <span>请在手机百度APP中点击"确认登录"</span>
                </div>
                <div class="note-item highlight">
                  <el-icon :size="18" color="#e6a23c">
                    <Warning />
                  </el-icon>
                  <span>确认后，APP不能立即关闭或切换到后台，否则会登入失败</span>
                </div>
              </div>
            </div>
          </div>

          <!-- 倒计时 -->
          <div class="countdown">
            <span>{{ countdown }}秒后自动刷新</span>
          </div>
        </div>
      </div>

      <!-- 账号密码登录区域 -->
      <div v-show="activeTab === 'password'" class="password-section">
        <!-- 第一步：输入账号密码 -->
        <template v-if="pwStep === 'input'">
          <el-input
              v-model="pwUsername"
              size="large"
              placeholder="百度账号（用户名/手机号/邮箱）"
              :disabled="pwLoading"
              @keyup.enter="doPasswordLogin"
          >
            <template #prefix>
              <el-icon><User /></el-icon>
            </template>
          </el-input>

          <el-input
              v-model="pwPassword"
              type="password"
              size="large"
              placeholder="密码"
              show-password
              :disabled="pwLoading"
              @keyup.enter="doPasswordLogin"
          >
            <template #prefix>
              <el-icon><Lock /></el-icon>
            </template>
          </el-input>

          <div class="pw-note">
            <el-icon :size="13" color="#e6a23c"><Warning /></el-icon>
            <span>
              陌生 IP 登录时百度会强制短信验证，届时需要输入手机收到的验证码；
              若账号要求图形验证码或 APP 确认，请改用扫码登录。
            </span>
          </div>

          <div v-if="pwError" class="pw-error">
            <el-icon :size="14" color="#f56c6c"><CircleClose /></el-icon>
            <span>{{ pwError }}</span>
          </div>

          <el-button
              type="primary"
              size="large"
              :loading="pwLoading"
              :disabled="!pwUsername.trim() || !pwPassword"
              class="pw-submit-btn"
              @click="doPasswordLogin"
          >
            <el-icon v-if="!pwLoading"><User /></el-icon>
            {{ pwLoading ? '登录中...' : '登录' }}
          </el-button>
        </template>

        <!-- 第二步：短信二次验证 -->
        <template v-else>
          <div class="verify-tip">
            <el-icon :size="16" color="#409eff"><InfoFilled /></el-icon>
            <span>
              百度要求短信二次验证{{ pwPhoneMask ? `（${pwPhoneMask}）` : '' }}，
              点击“获取验证码”后输入收到的 {{ pwCodeLength }} 位验证码。
            </span>
          </div>

          <div class="sms-row">
            <el-input
                v-model="pwCode"
                size="large"
                :maxlength="pwCodeLength"
                placeholder="短信验证码"
                :disabled="pwLoading"
                @keyup.enter="doVerify"
            />
            <el-button
                size="large"
                :loading="smsSending"
                :disabled="smsCountdown > 0"
                @click="doSendSms"
            >
              {{ smsCountdown > 0 ? `${smsCountdown}s 后重发` : '获取验证码' }}
            </el-button>
          </div>

          <div v-if="pwError" class="pw-error">
            <el-icon :size="14" color="#f56c6c"><CircleClose /></el-icon>
            <span>{{ pwError }}</span>
          </div>

          <el-button
              type="primary"
              size="large"
              :loading="pwLoading"
              :disabled="!pwCode.trim()"
              class="pw-submit-btn"
              @click="doVerify"
          >
            {{ pwLoading ? '验证中...' : '验证并登录' }}
          </el-button>

          <el-button text type="primary" @click="resetPasswordFlow">
            返回重新输入账号
          </el-button>
        </template>
      </div>

      <!-- 短信登录区域 -->
      <div v-show="activeTab === 'sms'" class="password-section">
        <el-input
            v-model="smsPhone"
            size="large"
            maxlength="11"
            placeholder="手机号（中国大陆）"
            :disabled="smsLoginLoading || smsLoginSending"
            @input="onSmsPhoneInput"
        >
          <template #prefix>
            <el-icon><Iphone /></el-icon>
          </template>
        </el-input>

        <div class="sms-row">
          <el-input
              v-model="smsLoginCode"
              size="large"
              maxlength="8"
              placeholder="短信验证码"
              :disabled="smsLoginLoading"
              @keyup.enter="doSmsLogin"
          />
          <el-button
              size="large"
              :loading="smsLoginSending"
              :disabled="!smsPhoneValid || smsLoginCountdown > 0"
              @click="doSendSmsLoginCode"
          >
            {{ smsLoginCountdown > 0 ? `${smsLoginCountdown}s 后重发` : '获取验证码' }}
          </el-button>
        </div>

        <div class="pw-note">
          <el-icon :size="13" color="#e6a23c"><Warning /></el-icon>
          <span>
            仅支持已注册百度账号的大陆手机号，点击“获取验证码”会向该手机发送真实短信；
            若百度要求滑块/图形验证，请改用扫码登录。
          </span>
        </div>

        <div v-if="smsLoginError" class="pw-error">
          <el-icon :size="14" color="#f56c6c"><CircleClose /></el-icon>
          <span>{{ smsLoginError }}</span>
        </div>

        <el-button
            type="primary"
            size="large"
            :loading="smsLoginLoading"
            :disabled="!smsLoginSessionId || !smsLoginCode.trim()"
            class="pw-submit-btn"
            @click="doSmsLogin"
        >
          <el-icon v-if="!smsLoginLoading"><Iphone /></el-icon>
          {{ smsLoginLoading ? '登录中...' : '登录' }}
        </el-button>
      </div>

      <!-- Cookie 登录区域 -->
      <div v-show="activeTab === 'cookie'" class="cookie-section">
        <!-- 操作说明 -->
        <div class="cookie-tips">
          <div class="cookie-tips-title">
            <el-icon :size="16" color="#409eff"><InfoFilled /></el-icon>
            <span>如何一键获取完整 Cookie？</span>
          </div>
          <ol class="cookie-steps">
            <li>浏览器打开 <strong>pan.baidu.com</strong> 并登录账号</li>
            <li>按 <strong>F12</strong> → 切换到 <strong>Network（网络）</strong> 标签页</li>
            <li>刷新页面，点击列表中任意一个请求（如 <code>netdisk</code> 或 <code>api?...</code>）</li>
            <li>右侧 <strong>Headers → Request Headers</strong> 中找到 <code>cookie</code> 字段</li>
            <li>点击该行右侧的复制按钮，或右键 → 复制值，粘贴到下方即可</li>
          </ol>
          <div class="cookie-tip-note">
            <el-icon :size="13" color="#e6a23c"><Warning /></el-icon>
            <span>整个 <code>cookie</code> 请求头的值就是所需格式，无需手动整理</span>
          </div>
        </div>

        <!-- Cookie 输入框 -->
        <div class="cookie-input-wrap">
          <el-input
              v-model="cookieInput"
              type="textarea"
              :rows="5"
              placeholder="粘贴完整 Cookie 字符串，例如：&#10;BDUSS=xxxx; PTOKEN=yyyy; STOKEN=zzzz; BAIDUID=aaaa"
              resize="none"
              :disabled="cookieLoading"
          />
        </div>

        <!-- 错误信息 -->
        <div v-if="cookieError" class="cookie-error">
          <el-icon :size="14" color="#f56c6c"><CircleClose /></el-icon>
          <span>{{ cookieError }}</span>
        </div>

        <!-- 登录按钮 -->
        <el-button
            type="primary"
            size="large"
            :loading="cookieLoading"
            :disabled="!cookieInput.trim()"
            class="cookie-login-btn"
            @click="loginWithCookie"
        >
          <el-icon v-if="!cookieLoading"><Key /></el-icon>
          {{ cookieLoading ? '登录中...' : '使用 Cookie 登录' }}
        </el-button>
      </div>

      <!-- 底部信息 -->
      <div class="footer">
        <p>基于 Rust + Axum + Vue 3 构建</p>
        <p class="version">{{ APP_VERSION_LABEL }}</p>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, onMounted, onUnmounted } from 'vue'
import { useRouter, useRoute } from 'vue-router'
import { ElMessage } from 'element-plus'
import { useAuthStore } from '@/stores/auth'
import { useIsMobile } from '@/utils/responsive'
import { APP_VERSION_LABEL } from '@/utils/version'
import {
  Loading,
  CircleClose,
  Refresh,
  RefreshRight,
  Camera,
  SuccessFilled,
  Warning,
  InfoFilled,
  ArrowDown,
  Key,
  User,
  Lock,
  Iphone,
} from '@element-plus/icons-vue'

const router = useRouter()
const route = useRoute()
const authStore = useAuthStore()

// 响应式检测
const isMobile = useIsMobile()

// 多账号"添加账号"模式
//   URL: /login?mode=add
//   - 已登录用户也可进入此页登录新账号
//   - 登录成功后刷新 accounts 列表，并跳回 /settings?tab=accounts
const isAddAccountMode = computed(() => route.query.mode === 'add')

// 登录方式
const activeTab = ref<'qrcode' | 'password' | 'sms' | 'cookie'>('qrcode')

// 状态
const loading = ref(false)
const error = ref('')
const qrcode = computed(() => authStore.qrcode)
const isScanned = ref(false)
const isExpired = ref(false)
const countdown = ref(120)
// 贴士折叠状态：移动端默认折叠，桌面端默认展开
const tipsCollapsed = ref(isMobile.value)

// Cookie 登录状态
const cookieInput = ref('')
const cookieLoading = ref(false)
const cookieError = ref('')

// 账密登录状态（input = 填账号密码；verify = 短信二次验证）
const pwStep = ref<'input' | 'verify'>('input')
const pwUsername = ref('')
const pwPassword = ref('')
const pwLoading = ref(false)
const pwError = ref('')
// 二次验证会话（后端持有本次 login 的 authid/loginproxy，10 分钟内有效）
const pwSessionId = ref('')
const pwPhoneMask = ref('')
const pwCode = ref('')
const pwCodeLength = ref(6)
const smsSending = ref(false)
const smsCountdown = ref(0)
let smsTimer: number | null = null

// 短信登录状态（手机号 + 验证码；后端会话持有本次 passport 会话，10 分钟内有效）
const smsPhone = ref('')
const smsLoginCode = ref('')
const smsLoginSessionId = ref('')
const smsLoginSending = ref(false)
const smsLoginLoading = ref(false)
const smsLoginError = ref('')
const smsLoginCountdown = ref(0)
let smsLoginTimer: number | null = null
const smsPhoneValid = computed(() => /^1\d{10}$/.test(smsPhone.value.trim()))

// 计算二维码URL
const qrcodeUrl = computed(() => {
  if (!qrcode.value) return ''
  return qrcode.value.image_base64
})

// 倒计时定时器
let countdownTimer: number | null = null

// 开始倒计时
function startCountdown() {
  countdown.value = 120
  isExpired.value = false

  if (countdownTimer) {
    clearInterval(countdownTimer)
  }

  countdownTimer = window.setInterval(() => {
    countdown.value--
    if (countdown.value <= 0) {
      stopCountdown()
      isExpired.value = true
      authStore.stopPolling()
    }
  }, 1000)
}

// 停止倒计时
function stopCountdown() {
  if (countdownTimer) {
    clearInterval(countdownTimer)
    countdownTimer = null
  }
}

// 生成二维码
async function generateQRCode() {
  loading.value = true
  error.value = ''
  isScanned.value = false
  isExpired.value = false

  try {
    await authStore.generateQRCode()

    // 开始轮询
    authStore.startPolling(
        // 成功回调
        async () => {
          stopCountdown()
          // 多账号：登录成功后刷新账号列表（无论是否 add 模式），
          // 让 store 拿到新增账号 + 服务端切换后的 active_uid
          try {
            await authStore.fetchAccountList()
          } catch (e) {
            console.warn('[LoginView] 登录成功但刷新账号列表失败:', e)
          }
          if (isAddAccountMode.value) {
            ElMessage.success('账号添加成功')
            router.push({ path: '/settings', query: { tab: 'accounts' } })
          } else {
            ElMessage.success('登录成功')
            router.push('/files')
          }
        },
        // 错误回调
        (err: any) => {
          error.value = err.message || '登录失败，请重试'
          stopCountdown()
        },
        // 扫码回调
        () => {
          isScanned.value = true
        },
        // 添加账号模式：后端跳过"已有活跃账号即成功"短路，必须真正扫码新账号
        isAddAccountMode.value
    )

    // 开始倒计时
    startCountdown()
  } catch (err: any) {
    error.value = err.message || '生成二维码失败，请重试'
  } finally {
    loading.value = false
  }
}

// 刷新二维码
async function refreshQRCode() {
  authStore.stopPolling()
  stopCountdown()
  await generateQRCode()
}

// 切换登录方式
function switchTab(tab: 'qrcode' | 'password' | 'sms' | 'cookie') {
  if (activeTab.value === tab) return
  activeTab.value = tab
  cookieError.value = ''
  pwError.value = ''
  smsLoginError.value = ''
  if (tab === 'qrcode') {
    // 切回二维码时重新生成（如果还没有二维码）
    generateQRCode()
  } else {
    // 切到其他登录方式时停止二维码轮询
    authStore.stopPolling()
    stopCountdown()
  }
}

// 登录成功后的统一收尾（刷新账号列表并跳转）
async function goAfterLogin(successMessage: string) {
  try {
    await authStore.fetchAccountList()
  } catch (e) {
    console.warn('[LoginView] 登录成功但刷新账号列表失败:', e)
  }
  ElMessage.success(isAddAccountMode.value ? '账号添加成功' : successMessage)
  if (isAddAccountMode.value) {
    router.push({ path: '/settings', query: { tab: 'accounts' } })
  } else {
    router.push('/files')
  }
}

// 账密登录：提交账号密码
async function doPasswordLogin() {
  if (!pwUsername.value.trim() || !pwPassword.value) return

  pwError.value = ''
  pwLoading.value = true
  try {
    const result = await authStore.loginWithPassword(pwUsername.value.trim(), pwPassword.value)
    if (result.data.status === 'success') {
      await goAfterLogin(result.message || '登录成功')
      return
    }
    // 需要短信二次验证
    pwSessionId.value = result.data.session_id || ''
    pwPhoneMask.value = result.data.methods?.find((m) => m.field === 'mobile')?.mask || ''
    pwCode.value = ''
    pwStep.value = 'verify'
  } catch (err: any) {
    pwError.value = err.message || '登录失败，请检查账号密码'
  } finally {
    pwLoading.value = false
  }
}

// 账密登录：发送短信验证码（真实短信，用户主动触发）
async function doSendSms() {
  pwError.value = ''
  smsSending.value = true
  try {
    pwCodeLength.value = await authStore.sendLoginSms(pwSessionId.value)
    ElMessage.success('验证码已发送，请查收短信')
    startSmsCountdown()
  } catch (err: any) {
    pwError.value = err.message || '发送验证码失败'
  } finally {
    smsSending.value = false
  }
}

// 账密登录：提交验证码
async function doVerify() {
  if (!pwCode.value.trim()) return

  pwError.value = ''
  pwLoading.value = true
  try {
    const result = await authStore.verifyLoginSms(pwSessionId.value, pwCode.value.trim())
    await goAfterLogin(result.message || '登录成功')
  } catch (err: any) {
    pwError.value = err.message || '验证失败，请确认验证码是否正确'
  } finally {
    pwLoading.value = false
  }
}

// 重新回到账号密码输入（后端会话作废，需重新走完整登录）
function resetPasswordFlow() {
  pwStep.value = 'input'
  pwSessionId.value = ''
  pwCode.value = ''
  pwError.value = ''
  stopSmsCountdown()
}

function startSmsCountdown() {
  stopSmsCountdown()
  smsCountdown.value = 60
  smsTimer = window.setInterval(() => {
    smsCountdown.value--
    if (smsCountdown.value <= 0) stopSmsCountdown()
  }, 1000)
}

function stopSmsCountdown() {
  if (smsTimer) {
    clearInterval(smsTimer)
    smsTimer = null
  }
  smsCountdown.value = 0
}

// 短信登录：换手机号后旧会话作废（验证码是发给旧号码的）
function onSmsPhoneInput() {
  smsLoginSessionId.value = ''
  smsLoginCode.value = ''
  smsLoginError.value = ''
  stopSmsLoginCountdown()
}

// 短信登录：发送验证码（真实短信，用户主动触发）
async function doSendSmsLoginCode() {
  if (!smsPhoneValid.value) return

  smsLoginError.value = ''
  smsLoginSending.value = true
  try {
    smsLoginSessionId.value = await authStore.sendSmsLoginCode(
        smsPhone.value.trim(),
        smsLoginSessionId.value,
    )
    ElMessage.success('验证码已发送，请查收短信')
    startSmsLoginCountdown()
  } catch (err: any) {
    smsLoginError.value = err.message || '发送验证码失败'
  } finally {
    smsLoginSending.value = false
  }
}

// 短信登录：提交验证码
async function doSmsLogin() {
  if (!smsLoginSessionId.value || !smsLoginCode.value.trim()) return

  smsLoginError.value = ''
  smsLoginLoading.value = true
  try {
    const result = await authStore.loginWithSms(smsLoginSessionId.value, smsLoginCode.value.trim())
    await goAfterLogin(result.message || '登录成功')
  } catch (err: any) {
    smsLoginError.value = err.message || '登录失败，请确认验证码是否正确'
  } finally {
    smsLoginLoading.value = false
  }
}

function startSmsLoginCountdown() {
  stopSmsLoginCountdown()
  smsLoginCountdown.value = 60
  smsLoginTimer = window.setInterval(() => {
    smsLoginCountdown.value--
    if (smsLoginCountdown.value <= 0) stopSmsLoginCountdown()
  }, 1000)
}

function stopSmsLoginCountdown() {
  if (smsLoginTimer) {
    clearInterval(smsLoginTimer)
    smsLoginTimer = null
  }
  smsLoginCountdown.value = 0
}

// Cookie 登录
async function loginWithCookie() {
  cookieError.value = ''
  if (!cookieInput.value.trim()) return

  cookieLoading.value = true
  try {
    const result = await authStore.loginWithCookies(cookieInput.value.trim())
    if (result.message && !result.message.includes('预热完成')) {
      ElMessage({
        type: 'warning',
        message: result.message,
        duration: 8000,
        showClose: true,
      })
    } else {
      ElMessage.success(isAddAccountMode.value ? '账号添加成功' : 'Cookie 登录成功，预热完成')
    }
    // 多账号：刷新账号列表
    try {
      await authStore.fetchAccountList()
    } catch (e) {
      console.warn('[LoginView] Cookie 登录成功但刷新账号列表失败:', e)
    }
    if (isAddAccountMode.value) {
      router.push({ path: '/settings', query: { tab: 'accounts' } })
    } else {
      router.push('/files')
    }
  } catch (err: any) {
    cookieError.value = err.message || 'Cookie 登录失败，请检查 Cookie 是否完整有效'
  } finally {
    cookieLoading.value = false
  }
}

// 组件挂载
onMounted(async () => {
  // 多账号添加账号模式：即使已登录也保留在登录页
  if (!isAddAccountMode.value && authStore.isLoggedIn) {
    router.push('/files')
    return
  }

  // 生成二维码
  await generateQRCode()
})

// 组件卸载
onUnmounted(() => {
  authStore.stopPolling()
  stopCountdown()
  stopSmsCountdown()
  stopSmsLoginCountdown()
})
</script>

<style scoped lang="scss">
.login-container {
  display: flex;
  justify-content: center;
  align-items: center;
  min-height: 100vh;
  padding: 28px 20px;
  position: relative;
  overflow-y: auto;
  background-color: #f4f7fb;
  background-image:
    radial-gradient(at 15% 18%, rgba(59, 130, 246, 0.14) 0px, transparent 48%),
    radial-gradient(at 86% 14%, rgba(124, 58, 237, 0.1) 0px, transparent 46%),
    radial-gradient(at 72% 88%, rgba(14, 165, 233, 0.1) 0px, transparent 50%),
    radial-gradient(rgba(148, 163, 184, 0.22) 1px, transparent 1px);
  background-size: 100% 100%, 100% 100%, 100% 100%, 24px 24px;
}

.tips-card {
  position: fixed;
  top: 20px;
  right: 20px;
  width: 304px;
  background: rgba(255, 255, 255, 0.92);
  backdrop-filter: blur(12px);
  -webkit-backdrop-filter: blur(12px);
  border: 1px solid var(--app-border);
  border-radius: 14px;
  box-shadow: var(--app-shadow-md);
  overflow: hidden;
  transition: all 0.24s ease;
  z-index: 100;

  &.collapsed {
    width: auto;
  }

  .tips-header {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 10px;
    padding: 11px 14px;
    background: var(--app-surface-muted);
    border-bottom: 1px solid var(--app-border-light);
    color: var(--app-text);
    cursor: pointer;
    user-select: none;
    transition: background-color 0.15s ease;

    .tips-title {
      display: flex;
      align-items: center;
      gap: 8px;
      font-size: 13px;
      font-weight: 600;
    }

    .tips-title-icon {
      width: 24px;
      height: 24px;
      border-radius: 7px;
      background: var(--app-primary-soft);
      color: var(--app-primary);
      display: inline-flex;
      align-items: center;
      justify-content: center;
    }

    .collapse-icon {
      color: var(--app-text-muted);
      transition: transform 0.24s ease;

      &.rotated {
        transform: rotate(-90deg);
      }
    }

    &:hover {
      background: var(--app-surface-subtle);
    }
  }

  &.collapsed .tips-header {
    border-bottom: none;
  }

  .tips-content {
    padding: 14px 16px;
    max-height: calc(100vh - 120px);
    overflow-y: auto;

    .tips-section {
      margin-bottom: 14px;

      &:last-child {
        margin-bottom: 0;
      }

      h4 {
        margin: 0 0 6px 0;
        font-size: 12.5px;
        font-weight: 600;
        color: var(--app-text);
        letter-spacing: 0.01em;
      }

      ol, ul {
        margin: 0;
        padding-left: 18px;
        font-size: 12.5px;
        line-height: 1.75;
        color: var(--app-text-secondary);

        li {
          margin-bottom: 3px;

          strong {
            color: var(--app-text);
            font-weight: 600;
          }
        }
      }

      &.warning {
        background: var(--app-warning-soft);
        padding: 10px 12px;
        border-radius: 10px;
        border: 1px solid #fde68a;

        h4 {
          color: #b45309;
        }

        ul li {
          color: #92400e;

          strong {
            color: #78350f;
          }
        }
      }

      &.info {
        .small-text {
          display: flex;
          align-items: flex-start;
          gap: 6px;
          margin: 0;
          font-size: 12px;
          color: var(--app-text-secondary);
          line-height: 1.6;
          padding: 10px 12px;
          background: var(--app-surface-muted);
          border: 1px solid var(--app-border-light);
          border-radius: 10px;
        }
      }
    }
  }
}

.login-card {
  width: 100%;
  max-width: 468px;
  padding: 36px 36px 28px;
  background: rgba(255, 255, 255, 0.96);
  backdrop-filter: blur(16px);
  -webkit-backdrop-filter: blur(16px);
  border: 1px solid rgba(226, 232, 240, 0.95);
  border-radius: 20px;
  box-shadow:
    0 24px 64px -16px rgba(15, 23, 42, 0.12),
    0 4px 16px -4px rgba(15, 23, 42, 0.05);
}

.header {
  text-align: center;
  margin-bottom: 24px;

  .logo {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    margin-bottom: 14px;
    filter: drop-shadow(0 6px 14px rgba(37, 99, 235, 0.24));
  }

  h1 {
    margin: 0 0 6px 0;
    font-size: 22px;
    font-weight: 700;
    color: var(--app-text);
    letter-spacing: -0.02em;
  }

  .subtitle {
    margin: 0;
    font-size: 13px;
    color: var(--app-text-muted);
  }
}

.quark-entry-pill {
  margin-top: 14px;
  display: inline-flex;
  align-items: center;
  gap: 7px;
  padding: 6px 14px;
  border-radius: 999px;
  border: 1px solid var(--app-border);
  background: var(--app-surface-muted);
  color: var(--app-text-secondary);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: all 0.16s ease;

  .quark-dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: #7c3aed;
  }

  .quark-arrow {
    color: var(--app-text-muted);
    transition: transform 0.16s ease, color 0.16s ease;
  }

  &:hover {
    border-color: #c4b5fd;
    background: #f5f3ff;
    color: #6d28d9;

    .quark-arrow {
      color: #6d28d9;
      transform: translateX(2px);
    }
  }
}

.add-account-banner {
  margin-bottom: 18px;
}

.add-account-banner__content {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 8px;
  flex-wrap: wrap;
}

/* ===== 登录方式 Segmented Tab ===== */
.login-tabs {
  display: grid;
  grid-template-columns: repeat(4, 1fr);
  gap: 4px;
  padding: 4px;
  margin-bottom: 22px;
  border-radius: 12px;
  border: 1px solid var(--app-border-light);
  background: var(--app-surface-subtle);
}

.tab-btn {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 5px;
  padding: 9px 4px;
  border: none;
  border-radius: 8px;
  background: transparent;
  font-size: 12.5px;
  font-weight: 500;
  white-space: nowrap;
  color: var(--app-text-secondary);
  cursor: pointer;
  transition: background-color 0.16s ease, color 0.16s ease, box-shadow 0.16s ease;

  &:hover:not(.active) {
    color: var(--app-text);
    background: rgba(255, 255, 255, 0.55);
  }

  &.active {
    background: var(--app-surface);
    color: var(--app-primary);
    font-weight: 600;
    box-shadow: 0 1px 3px rgba(15, 23, 42, 0.08), 0 1px 1px rgba(15, 23, 42, 0.04);
  }
}

.qrcode-section {
  min-height: 320px;
  display: flex;
  flex-direction: column;
  justify-content: center;
  align-items: center;
}

.loading {
  text-align: center;
  color: var(--app-primary);

  p {
    margin-top: 12px;
    font-size: 13px;
    color: var(--app-text-secondary);
  }
}

.error-state {
  text-align: center;

  .error-text {
    margin: 16px 0;
    color: var(--app-danger-strong);
    font-size: 13.5px;
  }
}

.qrcode-content {
  width: 100%;
  display: flex;
  flex-direction: column;
  align-items: center;
}

.qrcode-image {
  position: relative;
  width: 224px;
  height: 224px;
  padding: 14px;
  background: #ffffff;
  border: 1px solid var(--app-border);
  border-radius: 16px;
  box-shadow: var(--app-shadow-sm);
  margin-bottom: 18px;

  img {
    width: 100%;
    height: 100%;
    display: block;
    border-radius: 6px;
  }

  .expired-mask {
    position: absolute;
    inset: 0;
    background: rgba(15, 23, 42, 0.78);
    backdrop-filter: blur(4px);
    border-radius: 16px;
    display: flex;
    flex-direction: column;
    justify-content: center;
    align-items: center;
    color: #ffffff;

    p {
      margin: 12px 0 18px 0;
      font-size: 14px;
      font-weight: 500;
    }
  }

  .scanned-mask {
    position: absolute;
    inset: 0;
    background: rgba(16, 185, 129, 0.94);
    backdrop-filter: blur(4px);
    border-radius: 16px;
    display: flex;
    flex-direction: column;
    justify-content: center;
    align-items: center;
    color: #ffffff;
    animation: fadeIn 0.25s ease-out;

    .success-text {
      margin: 12px 0 4px 0;
      font-size: 16px;
      font-weight: 600;
    }

    .hint-text {
      margin: 0 0 18px 0;
      font-size: 13px;
      opacity: 0.92;
    }
  }
}

.scan-tips {
  width: 100%;
  margin-bottom: 12px;

  .tip-item {
    display: flex;
    align-items: center;
    justify-content: center;
    gap: 8px;
    padding: 10px 14px;
    background: var(--app-primary-soft);
    border: 1px solid #dbeafe;
    border-radius: 10px;
    font-size: 13px;
    font-weight: 500;
    color: var(--app-primary);

    &.success {
      flex-direction: column;
      gap: 10px;
      background: var(--app-success-soft);
      border: 1px solid #a7f3d0;
      padding: 14px;
      animation: pulse 2s ease-in-out infinite;

      .success-header {
        display: flex;
        align-items: center;
        gap: 8px;

        .success-title {
          font-size: 14.5px;
          font-weight: 600;
          color: var(--app-success-strong);
        }
      }

      .important-notes {
        width: 100%;
        display: flex;
        flex-direction: column;
        gap: 8px;

        .note-item {
          display: flex;
          align-items: center;
          gap: 8px;
          padding: 9px 11px;
          background: #ffffff;
          border-radius: 8px;
          border: 1px solid #fde68a;
          font-size: 12.5px;
          color: var(--app-text);

          &.highlight {
            font-weight: 500;
          }

          span {
            flex: 1;
            line-height: 1.5;
          }
        }
      }
    }
  }
}

@keyframes pulse {
  0%, 100% {
    box-shadow: 0 0 0 0 rgba(16, 185, 129, 0.25);
  }
  50% {
    box-shadow: 0 0 0 6px rgba(16, 185, 129, 0);
  }
}

@keyframes fadeIn {
  from {
    opacity: 0;
    transform: scale(0.95);
  }
  to {
    opacity: 1;
    transform: scale(1);
  }
}

.countdown {
  text-align: center;
  font-size: 12px;
  color: var(--app-text-muted);
  font-variant-numeric: tabular-nums;
}

.footer {
  margin-top: 24px;
  padding-top: 16px;
  border-top: 1px solid var(--app-border-light);
  display: flex;
  justify-content: space-between;
  align-items: center;
  font-size: 12px;
  color: var(--app-text-muted);

  p {
    margin: 0;
  }

  .version {
    font-weight: 600;
    color: var(--app-text-secondary);
    font-variant-numeric: tabular-nums;
  }
}

/* ===== Cookie 登录区域 ===== */
.cookie-section {
  width: 100%;
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding-bottom: 4px;
}

.cookie-tips {
  background: var(--app-surface-muted);
  border: 1px solid var(--app-border);
  border-radius: 12px;
  padding: 13px 15px;

  .cookie-tips-title {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 13px;
    font-weight: 600;
    color: var(--app-primary);
    margin-bottom: 8px;
  }

  .cookie-steps {
    margin: 0;
    padding-left: 18px;
    font-size: 12.5px;
    line-height: 1.8;
    color: var(--app-text-secondary);

    li {
      strong {
        color: var(--app-text);
      }
      code {
        background: var(--app-primary-soft);
        border-radius: 4px;
        padding: 1px 5px;
        font-size: 11.5px;
        color: var(--app-primary-hover);
        font-family: var(--app-font-mono);
      }
    }
  }

  .cookie-tip-note {
    display: flex;
    align-items: flex-start;
    gap: 6px;
    margin-top: 10px;
    padding: 8px 10px;
    background: var(--app-warning-soft);
    border: 1px solid #fde68a;
    border-radius: 8px;
    font-size: 12px;
    color: #92400e;
    line-height: 1.5;

    span {
      flex: 1;
      code {
        background: #fef3c7;
        padding: 0 4px;
        border-radius: 3px;
        font-family: var(--app-font-mono);
      }
    }
  }
}

.cookie-input-wrap {
  :deep(.el-textarea__inner) {
    font-family: var(--app-font-mono);
    font-size: 12px;
    line-height: 1.6;
    border-radius: 10px;
  }
}

/* ===== 账密 / 短信登录区域 ===== */
.password-section {
  width: 100%;
  display: flex;
  flex-direction: column;
  gap: 14px;
  padding-bottom: 4px;
}

.pw-note,
.verify-tip {
  display: flex;
  align-items: flex-start;
  gap: 7px;
  padding: 10px 12px;
  border-radius: 10px;
  font-size: 12px;
  line-height: 1.6;

  span {
    flex: 1;
  }
}

.pw-note {
  background: var(--app-warning-soft);
  border: 1px solid #fde68a;
  color: #92400e;
}

.verify-tip {
  background: var(--app-primary-soft);
  border: 1px solid #dbeafe;
  color: #1e40af;
}

.sms-row {
  display: flex;
  gap: 10px;

  .el-input {
    flex: 1;
  }
}

.cookie-error,
.pw-error {
  display: flex;
  align-items: flex-start;
  gap: 7px;
  padding: 10px 12px;
  background: var(--app-danger-soft);
  border: 1px solid #fecaca;
  border-radius: 10px;
  font-size: 12.5px;
  color: var(--app-danger-strong);
  line-height: 1.5;

  span {
    flex: 1;
  }
}

.cookie-login-btn,
.pw-submit-btn {
  width: 100%;
  height: 44px;
  font-size: 14.5px;
  font-weight: 600;
  border-radius: 10px;
}

/* 移动端适配 */
@media (max-width: 768px) {
  .login-container {
    padding: 16px;
    align-items: flex-start;
    padding-top: 28px;
    padding-bottom: 92px;
  }

  .login-container.tips-expanded {
    padding-bottom: 58vh;
  }

  .tips-card {
    position: fixed;
    top: auto;
    bottom: 0;
    left: 0;
    right: 0;
    width: 100%;
    border-radius: 16px 16px 0 0;
    max-height: 55vh;
    z-index: 100;
    box-shadow: 0 -8px 28px rgba(15, 23, 42, 0.12);

    &.collapsed {
      width: 100%;
    }

    .tips-header::after {
      content: '点击展开';
      font-size: 11px;
      color: var(--app-text-muted);
      margin-left: auto;
      margin-right: 6px;
    }

    &:not(.collapsed) .tips-header::after {
      content: '收起';
    }

    .tips-content {
      max-height: 45vh;
      overflow-y: auto;
    }
  }

  .login-card {
    padding: 24px 18px 20px;
    border-radius: 16px;
    max-width: 100%;
  }

  .header {
    margin-bottom: 20px;

    h1 {
      font-size: 19px;
    }
  }

  .tab-btn {
    font-size: 12px;
    gap: 3px;
    padding: 8px 2px;
  }

  .qrcode-section {
    min-height: 260px;
  }

  .qrcode-image {
    width: 192px;
    height: 192px;
    padding: 10px;
  }

  .footer {
    flex-direction: column;
    gap: 4px;
    margin-top: 20px;
  }
}
</style>
