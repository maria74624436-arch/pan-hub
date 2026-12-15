<template>
  <div class="web-login-container" :class="{ 'is-mobile': isMobile }">
    <div class="login-card">
      <!-- Logo 和标题 -->
      <div class="header">
        <div class="logo-badge">
          <el-icon :size="isMobile ? 22 : 26">
            <Lock />
          </el-icon>
        </div>
        <h1>Web 访问认证</h1>
        <p class="subtitle">{{ stepSubtitle }}</p>
      </div>

      <!-- 登录表单 -->
      <div class="login-form">
        <!-- 密码输入步骤 -->
        <div v-if="showPasswordStep" class="form-step">
          <el-form @submit.prevent="handlePasswordSubmit">
            <el-form-item>
              <el-input
                  ref="passwordInputRef"
                  v-model="password"
                  type="password"
                  placeholder="请输入访问密码"
                  size="large"
                  show-password
                  :disabled="isLoading || isLocked"
                  @keyup.enter="handlePasswordSubmit"
                  autocomplete="current-password"
              >
                <template #prefix>
                  <el-icon><Lock /></el-icon>
                </template>
              </el-input>
            </el-form-item>

            <el-button
                type="primary"
                size="large"
                :loading="isLoading"
                :disabled="isLocked"
                @click="handlePasswordSubmit"
                class="submit-btn"
            >
              {{ requiresOnlyPassword ? '登录' : '下一步' }}
            </el-button>
          </el-form>
        </div>

        <!-- TOTP 输入步骤 -->
        <div v-if="showTotpStep" class="form-step">
          <!-- 返回按钮（仅在两步验证时显示） -->
          <div v-if="loginStep === 'totp' && requiresPassword" class="back-link">
            <el-button link type="info" @click="handleBackToPassword">
              <el-icon><ArrowLeft /></el-icon>
              返回密码输入
            </el-button>
          </div>

          <el-form @submit.prevent="handleTotpSubmit">
            <el-form-item>
              <el-input
                  ref="totpInputRef"
                  v-model="totpCode"
                  placeholder="请输入 6 位验证码"
                  size="large"
                  maxlength="6"
                  :disabled="isLoading || isLocked"
                  @keyup.enter="handleTotpSubmit"
                  inputmode="numeric"
                  pattern="[0-9]*"
                  autocomplete="one-time-code"
              >
                <template #prefix>
                  <el-icon><Key /></el-icon>
                </template>
              </el-input>
            </el-form-item>

            <el-button
                type="primary"
                size="large"
                :loading="isLoading"
                :disabled="isLocked"
                @click="handleTotpSubmit"
                class="submit-btn"
            >
              验证
            </el-button>

            <!-- 恢复码入口 -->
            <div class="recovery-link">
              <el-button link type="primary" @click="showRecoveryInput = true">
                <el-icon><Ticket /></el-icon>
                使用恢复码登录
              </el-button>
            </div>
          </el-form>
        </div>

        <!-- 恢复码输入（移动端使用抽屉，桌面端使用对话框） -->
        <el-drawer
            v-if="isMobile"
            v-model="showRecoveryInput"
            title="使用恢复码登录"
            direction="btt"
            size="auto"
            :close-on-click-modal="true"
        >
          <div class="recovery-drawer-content">
            <p class="recovery-hint">请输入您保存的恢复码，每个恢复码只能使用一次</p>
            <el-form @submit.prevent="handleRecoverySubmit">
              <el-form-item>
                <el-input
                    ref="recoveryInputRef"
                    v-model="recoveryCode"
                    placeholder="XXXX-XXXX"
                    size="large"
                    :disabled="isLoading"
                    autocomplete="off"
                >
                  <template #prefix>
                    <el-icon><Ticket /></el-icon>
                  </template>
                </el-input>
              </el-form-item>
              <div class="recovery-actions">
                <el-button size="large" @click="showRecoveryInput = false">取消</el-button>
                <el-button type="primary" size="large" :loading="isLoading" @click="handleRecoverySubmit">
                  验证
                </el-button>
              </div>
            </el-form>
          </div>
        </el-drawer>

        <el-dialog
            v-else
            v-model="showRecoveryInput"
            title="使用恢复码登录"
            width="400px"
            :close-on-click-modal="false"
        >
          <p class="recovery-hint">请输入您保存的恢复码，每个恢复码只能使用一次</p>
          <el-form @submit.prevent="handleRecoverySubmit">
            <el-form-item>
              <el-input
                  ref="recoveryInputRef"
                  v-model="recoveryCode"
                  placeholder="XXXX-XXXX"
                  size="large"
                  :disabled="isLoading"
                  autocomplete="off"
              >
                <template #prefix>
                  <el-icon><Ticket /></el-icon>
                </template>
              </el-input>
            </el-form-item>
          </el-form>
          <template #footer>
            <el-button @click="showRecoveryInput = false">取消</el-button>
            <el-button type="primary" :loading="isLoading" @click="handleRecoverySubmit">
              验证
            </el-button>
          </template>
        </el-dialog>

        <!-- 错误提示 -->
        <transition name="fade">
          <div v-if="error" class="error-message">
            <el-alert :title="error" type="error" :closable="true" show-icon @close="clearError" />
          </div>
        </transition>

        <!-- 速率限制提示 -->
        <transition name="fade">
          <div v-if="lockoutRemaining && lockoutRemaining > 0" class="lockout-message">
            <el-alert
                :title="`请求过于频繁，请在 ${lockoutRemaining} 秒后重试`"
                type="warning"
                :closable="false"
                show-icon
            />
            <div class="lockout-countdown">
              <el-progress
                  :percentage="lockoutProgress"
                  :show-text="false"
                  :stroke-width="4"
                  status="warning"
              />
            </div>
          </div>
        </transition>
      </div>

      <!-- 底部信息 -->
      <div class="footer">
        <p>基于 Rust + Axum + Vue 3 构建</p>
      </div>
    </div>
  </div>
</template>

<script setup lang="ts">
import { ref, computed, onMounted, watch, nextTick, onUnmounted } from 'vue'
import { useRouter } from 'vue-router'
import { ElMessage } from 'element-plus'
import { useWebAuthStore } from '@/stores/webAuth'
import { useIsMobile } from '@/utils/responsive'
import { Lock, Key, Ticket, ArrowLeft } from '@element-plus/icons-vue'

const router = useRouter()
const webAuthStore = useWebAuthStore()
const isMobile = useIsMobile()

// 输入框引用
const passwordInputRef = ref<InstanceType<typeof import('element-plus')['ElInput']> | null>(null)
const totpInputRef = ref<InstanceType<typeof import('element-plus')['ElInput']> | null>(null)
const recoveryInputRef = ref<InstanceType<typeof import('element-plus')['ElInput']> | null>(null)

// 表单状态
const password = ref('')
const totpCode = ref('')
const recoveryCode = ref('')
const showRecoveryInput = ref(false)

// 速率限制倒计时
const lockoutCountdown = ref<number | null>(null)
let lockoutTimer: ReturnType<typeof setInterval> | null = null

// 从 store 获取状态
const loginStep = computed(() => webAuthStore.loginStep)
const isLoading = computed(() => webAuthStore.isLoading)
const error = computed(() => webAuthStore.error)
const lockoutRemaining = computed(() => lockoutCountdown.value ?? webAuthStore.lockoutRemaining)
const requiresPassword = computed(() => webAuthStore.requiresPassword)
const requiresTotp = computed(() => webAuthStore.requiresTotp)
const requiresOnlyPassword = computed(() => requiresPassword.value && !requiresTotp.value)
const requiresOnlyTotp = computed(() => !requiresPassword.value && requiresTotp.value)

// 是否被锁定
const isLocked = computed(() => lockoutRemaining.value !== null && lockoutRemaining.value > 0)

// 锁定进度（用于进度条）
const lockoutProgress = computed(() => {
  if (!lockoutRemaining.value) return 0
  // 假设最大锁定时间为 15 分钟 (900 秒)
  const maxLockout = 900
  return Math.max(0, Math.min(100, (lockoutRemaining.value / maxLockout) * 100))
})

// 显示密码步骤
const showPasswordStep = computed(() => {
  return loginStep.value === 'password' && requiresPassword.value
})

// 显示 TOTP 步骤
const showTotpStep = computed(() => {
  // 两步验证的第二步
  if (loginStep.value === 'totp') return true
  // 仅 TOTP 模式
  if (loginStep.value === 'password' && requiresOnlyTotp.value) return true
  return false
})

// 步骤副标题
const stepSubtitle = computed(() => {
  if (showPasswordStep.value) {
    return '请输入访问密码'
  }
  if (showTotpStep.value) {
    if (loginStep.value === 'totp') {
      return '请输入双因素验证码'
    }
    return '请输入验证码以访问系统'
  }
  return '请输入凭证以访问系统'
})

// 清除错误
function clearError() {
  // 直接设置 store 的 error ref
  webAuthStore.$patch({ error: null })
}

// 开始锁定倒计时
function startLockoutCountdown(seconds: number) {
  stopLockoutCountdown()
  lockoutCountdown.value = seconds

  lockoutTimer = setInterval(() => {
    if (lockoutCountdown.value !== null && lockoutCountdown.value > 0) {
      lockoutCountdown.value--
    } else {
      stopLockoutCountdown()
    }
  }, 1000)
}

// 停止锁定倒计时
function stopLockoutCountdown() {
  if (lockoutTimer) {
    clearInterval(lockoutTimer)
    lockoutTimer = null
  }
  lockoutCountdown.value = null
}

// 返回密码输入
function handleBackToPassword() {
  webAuthStore.resetLoginFlow()
  password.value = ''
  totpCode.value = ''
  nextTick(() => {
    passwordInputRef.value?.focus()
  })
}

// 密码提交
async function handlePasswordSubmit() {
  if (!password.value) {
    ElMessage.warning('请输入密码')
    return
  }

  if (isLocked.value) {
    return
  }

  try {
    const response = await webAuthStore.loginWithPassword(password.value)
    if (response.status === 'success') {
      ElMessage.success('登录成功')
      router.push('/login')
    } else if (response.status === 'need_totp') {
      // 清空密码，聚焦 TOTP 输入框
      nextTick(() => {
        totpInputRef.value?.focus()
      })
    } else if (response.lockout_remaining) {
      startLockoutCountdown(response.lockout_remaining)
    }
  } catch (err: any) {
    // 检查是否有锁定时间
    const lockout = err.response?.data?.details?.lockout_remaining
    if (lockout) {
      startLockoutCountdown(lockout)
    }
  }
}

// TOTP 提交
async function handleTotpSubmit() {
  if (!totpCode.value || totpCode.value.length !== 6) {
    ElMessage.warning('请输入 6 位验证码')
    return
  }

  if (isLocked.value) {
    return
  }

  try {
    const response = await webAuthStore.verifyTotp(totpCode.value)
    if (response.status === 'success') {
      ElMessage.success('登录成功')
      router.push('/login')
    }
  } catch (err) {
    // 错误已在 store 中处理
    totpCode.value = ''
  }
}

// 恢复码提交
async function handleRecoverySubmit() {
  if (!recoveryCode.value) {
    ElMessage.warning('请输入恢复码')
    return
  }

  try {
    const response = await webAuthStore.loginWithRecoveryCode(recoveryCode.value)
    if (response.status === 'success') {
      ElMessage.success('登录成功')
      showRecoveryInput.value = false
      router.push('/login')
    }
  } catch (err) {
    // 错误已在 store 中处理
    recoveryCode.value = ''
  }
}

// 监听恢复码对话框打开
watch(showRecoveryInput, (show) => {
  if (show) {
    nextTick(() => {
      recoveryInputRef.value?.focus()
    })
  } else {
    recoveryCode.value = ''
  }
})

// 监听 store 的 lockoutRemaining 变化
watch(() => webAuthStore.lockoutRemaining, (newVal) => {
  if (newVal && newVal > 0) {
    startLockoutCountdown(newVal)
  }
})

// 组件挂载
onMounted(async () => {
  // 检查认证状态（先等待 store 初始化完成，确保本地令牌已加载/刷新）
  try {
    await webAuthStore.initialize()
    await webAuthStore.checkAuthStatus()

    // 如果认证未启用或已认证，跳转到登录页
    if (!webAuthStore.isAuthEnabled || webAuthStore.isAuthenticated) {
      router.push('/login')
      return
    }
  } catch (err) {
    console.error('获取认证状态失败:', err)
  }

  // 重置登录流程
  webAuthStore.resetLoginFlow()

  // 聚焦第一个输入框
  nextTick(() => {
    if (showPasswordStep.value) {
      passwordInputRef.value?.focus()
    } else if (showTotpStep.value) {
      totpInputRef.value?.focus()
    }
  })
})

// 组件卸载
onUnmounted(() => {
  stopLockoutCountdown()
})
</script>

<style scoped lang="scss">
.web-login-container {
  display: flex;
  justify-content: center;
  align-items: center;
  min-height: 100vh;
  padding: 20px;
  background-color: #f4f7fb;
  background-image:
    radial-gradient(at 18% 20%, rgba(37, 99, 235, 0.13) 0px, transparent 50%),
    radial-gradient(at 85% 18%, rgba(124, 58, 237, 0.09) 0px, transparent 48%),
    radial-gradient(at 70% 86%, rgba(14, 165, 233, 0.09) 0px, transparent 48%),
    radial-gradient(rgba(148, 163, 184, 0.22) 1px, transparent 1px);
  background-size: 100% 100%, 100% 100%, 100% 100%, 24px 24px;
}

.login-card {
  width: 100%;
  max-width: 416px;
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
  margin-bottom: 28px;

  .logo-badge {
    width: 52px;
    height: 52px;
    margin: 0 auto 16px;
    border-radius: 15px;
    background: linear-gradient(135deg, #3b82f6 0%, #1d4ed8 100%);
    color: #ffffff;
    display: flex;
    align-items: center;
    justify-content: center;
    box-shadow: 0 8px 20px rgba(37, 99, 235, 0.28);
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
    font-size: 13.5px;
    color: var(--app-text-muted);
    transition: all 0.2s ease;
  }
}

.login-form {
  .form-step {
    margin-bottom: 16px;
  }

  .back-link {
    margin-bottom: 14px;

    .el-button {
      padding: 0;
      font-size: 13.5px;
    }
  }

  .submit-btn {
    width: 100%;
    margin-top: 6px;
    height: 44px;
    font-size: 15px;
    font-weight: 600;
    border-radius: 10px;
  }

  .recovery-link {
    text-align: center;
    margin-top: 16px;

    .el-button {
      font-size: 13.5px;
    }
  }

  .error-message,
  .lockout-message {
    margin-top: 16px;
  }

  .lockout-countdown {
    margin-top: 8px;
  }
}

.recovery-hint {
  margin: 0 0 16px 0;
  font-size: 13.5px;
  color: var(--app-text-secondary);
  line-height: 1.55;
}

.recovery-drawer-content {
  padding: 0 4px;

  .recovery-actions {
    display: flex;
    gap: 12px;
    margin-top: 16px;

    .el-button {
      flex: 1;
    }
  }
}

.footer {
  margin-top: 28px;
  padding-top: 16px;
  border-top: 1px solid var(--app-border-light);
  text-align: center;
  font-size: 12px;
  color: var(--app-text-muted);

  p {
    margin: 0;
  }
}

/* 过渡动画 */
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.25s ease;
}

.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}

/* 移动端适配 */
@media (max-width: 768px) {
  .web-login-container {
    padding: 16px;
    align-items: flex-start;
    padding-top: 56px;
  }

  .login-card {
    padding: 26px 20px 22px;
    border-radius: 16px;
  }

  .header {
    margin-bottom: 22px;

    h1 {
      font-size: 20px;
    }

    .subtitle {
      font-size: 13px;
    }
  }

  .login-form {
    .submit-btn {
      height: 46px;
      font-size: 15px;
    }

    :deep(.el-input__wrapper) {
      padding: 6px 12px;
    }

    :deep(.el-input__inner) {
      font-size: 16px;
      height: 28px;
    }
  }

  .recovery-link {
    margin-top: 18px;
  }
}

@media (max-width: 375px) {
  .web-login-container {
    padding: 12px;
    padding-top: 36px;
  }

  .login-card {
    padding: 22px 16px;
  }
}

@media (max-width: 768px) and (orientation: landscape) {
  .web-login-container {
    padding-top: 20px;
    padding-bottom: 20px;
    align-items: center;
  }

  .login-card {
    padding: 20px 24px;
    max-width: 460px;
  }
}

@media (hover: none) and (pointer: coarse) {
  .login-form {
    .submit-btn {
      min-height: 46px;
    }

    .recovery-link .el-button {
      padding: 10px 16px;
      margin: -6px -16px;
    }

    .back-link .el-button {
      padding: 8px 12px;
      margin: -4px -12px;
    }
  }
}
</style>
