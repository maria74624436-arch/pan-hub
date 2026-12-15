<template>
  <div class="sms-login">
    <p class="sms-guide">输入手机号并点击“获取验证码”，后台自动完成官方安全验证后发送 4 位短信验证码。</p>

    <el-form label-position="top" class="sms-form" @submit.prevent="commit">
      <el-form-item label="中国大陆手机号">
        <el-input
          v-model="phone"
          size="large"
          inputmode="tel"
          autocomplete="tel"
          maxlength="20"
          placeholder="请输入 11 位手机号"
          :disabled="busy"
          @input="changedPhone"
        >
          <template #prefix>
            <span class="phone-prefix">+86</span>
          </template>
        </el-input>
        <div v-if="phoneHint" class="sms-phone-hint" role="alert">{{ phoneHint }}</div>
      </el-form-item>

      <el-form-item label="短信验证码">
        <div class="sms-code-row">
          <el-input
            v-model="code"
            size="large"
            type="password"
            show-password
            inputmode="numeric"
            autocomplete="one-time-code"
            maxlength="4"
            placeholder="4 位验证码"
            :disabled="busy"
          />
          <el-button
            size="large"
            class="send-btn"
            :loading="sending"
            :disabled="busy || cooldown > 0 || !phoneValid"
            @click="send"
          >
            {{ cooldown ? `${cooldown} 秒后重发` : '获取验证码' }}
          </el-button>
        </div>
        <div v-if="stageText" class="sms-stage" role="status" aria-live="polite">{{ stageText }}</div>
      </el-form-item>

      <el-alert
        v-if="attempt?.state === 'sent' && !attempt.message"
        :title="`验证码已发送至 ${attempt.masked_phone}，请查收短信；如未收到，可在倒计时结束后重新获取`"
        type="success"
        :closable="false"
        class="sms-alert"
      />
      <el-alert v-if="attempt?.message" :title="attempt.message" type="warning" :closable="false" class="sms-alert" />
      <el-alert v-if="error" :title="error" type="error" :closable="false" class="sms-alert" />

      <div class="sms-actions">
        <el-button
          type="primary"
          size="large"
          :loading="submitting"
          :disabled="busy || !codeValid || attempt?.state !== 'sent'"
          @click="commit"
        >
          验证并登录
        </el-button>
        <el-button v-if="attempt?.state === 'ready'" size="large" type="warning" :loading="applying" @click="apply(true)">
          暂停全部任务并应用登录
        </el-button>
        <el-button v-if="attempt && attempt.state !== 'succeeded'" size="large" :disabled="busy" @click="reset">
          取消手机号登录
        </el-button>
      </div>
    </el-form>

    <p class="sms-footnote">仅在你主动点击后请求短信，每次发送间隔至少 60 秒。手机号和验证码仅用于本次登录，不保存到浏览器本地存储。</p>
  </div>
</template>

<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { ElMessage } from 'element-plus'
import { accountApi, useQuarkAccountStore, type SmsLoginAttempt } from './account'
import { pauseAllDownloads } from './api'

const props = defineProps<{ active: boolean }>()
const store = useQuarkAccountStore()
const emit = defineEmits<{ 'busy-change': [value: boolean] }>()

const phone = ref('')
const code = ref('')
const attempt = ref<SmsLoginAttempt | null>(null)
const sending = ref(false)
const submitting = ref(false)
const applying = ref(false)
const error = ref('')
const now = ref(Date.now())
const resendUntil = ref(0)

type Stage = '' | 'preparing' | 'verifying' | 'sending'
const stage = ref<Stage>('')
const stageText = computed(
  () =>
    ({
      '': '',
      preparing: '正在准备手机号登录…',
      verifying: '正在进行官方安全验证，约需 10 秒，请勿离开此页…',
      sending: '安全验证已通过，正在请求发送验证码…',
    })[stage.value],
)

const busy = computed(() => sending.value || submitting.value || applying.value)
watch(busy, value => emit('busy-change', value))

const phoneValid = computed(() => /^1\d{10}$/.test(phone.value))
// Explain why the send button is unavailable instead of silently disabling it.
const phoneHint = computed(() =>
  phone.value && !phoneValid.value && (phone.value.length >= 11 || phone.value[0] !== '1')
    ? '请输入以 1 开头的 11 位中国大陆手机号'
    : '',
)

/** Accepts pasted forms such as "+86 138-0000-0000" and keeps only the 11-digit number. */
function normalizePhone(value: string) {
  const digits = value.replace(/\D/g, '')
  return digits.length > 11 && digits.startsWith('86') ? digits.slice(2) : digits
}
const codeValid = computed(() => /^\d{4}$/.test(code.value))
const cooldown = computed(() => Math.max(0, Math.ceil((resendUntil.value - now.value) / 1000)))

function updateResend(until: number) {
  now.value = Date.now()
  resendUntil.value = until
}
/** Count down locally from the server's remaining seconds; the device clock may be skewed. */
function waitFrom(view: SmsLoginAttempt) {
  updateResend(Date.now() + Math.max(0, view.resend_in || 0) * 1000)
}

let stopped = false
let generation = 0
const clock = setInterval(() => {
  now.value = Date.now()
}, 500)

async function reset() {
  generation++
  const old = attempt.value
  attempt.value = null
  code.value = ''
  if (old && old.state !== 'succeeded') {
    try {
      await accountApi.smsCancel(old.id)
    } catch {
      /* Old attempts cannot be reused. */
    }
  }
}

function changedPhone() {
  const normalized = normalizePhone(phone.value)
  if (normalized !== phone.value) phone.value = normalized
  if (attempt.value) void reset()
  error.value = ''
}

watch(
  () => props.active,
  active => {
    if (!active) {
      // Leaving mid-request abandons the flow; say whether an SMS may already be on its way.
      if (stage.value === 'preparing' || stage.value === 'verifying') {
        ElMessage.warning('已离开手机号登录，本次获取验证码已取消，未发送短信')
      } else if (stage.value === 'sending') {
        ElMessage.warning('已离开手机号登录；验证码可能已经发出，如需重新获取请等待 60 秒冷却')
      }
      void reset()
      phone.value = ''
      code.value = ''
    }
  },
)

async function send() {
  if (busy.value || cooldown.value || !phoneValid.value) return
  sending.value = true
  error.value = ''
  const run = generation
  try {
    if (!attempt.value) {
      stage.value = 'preparing'
      const value = await accountApi.smsPrepare(phone.value)
      if (stopped || !props.active || run !== generation) {
        await accountApi.smsCancel(value.id)
        return
      }
      attempt.value = value
      waitFrom(value)
      if (resendUntil.value > Date.now()) {
        ElMessage.info('距离上次发送不足 60 秒，请在倒计时结束后再获取验证码')
        return
      }
    }
    if (!attempt.value.auto_available) throw new Error('自动安全验证服务未就绪，请稍后重试')
    stage.value = 'verifying'
    const solved = await accountApi.smsSolve(attempt.value.id)
    const proof = solved.captcha_data
    if (stopped || !props.active || run !== generation || !attempt.value) return
    // Reserve the UI cooldown before sending; a timeout does not prove the SMS was not sent.
    updateResend(Date.now() + 60000)
    stage.value = 'sending'
    const value = await accountApi.smsSend(attempt.value.id, proof)
    if (stopped || run !== generation) return
    attempt.value = value
    waitFrom(value)
    code.value = ''
    if (value.state === 'sent') ElMessage.success('验证码已发送')
  } catch (e) {
    if (!stopped && run === generation) error.value = (e as Error).message
  } finally {
    sending.value = false
    stage.value = ''
  }
}

async function commit() {
  if (busy.value || !codeValid.value || attempt.value?.state !== 'sent') return
  submitting.value = true
  error.value = ''
  const run = generation
  try {
    const value = await accountApi.smsCommit(attempt.value.id, code.value)
    if (stopped || run !== generation) return
    attempt.value = value
    if (value.state === 'ready') await apply(false)
  } catch (e) {
    if (!stopped && run === generation) error.value = (e as Error).message
  } finally {
    code.value = ''
    submitting.value = false
  }
}

async function apply(pause: boolean) {
  if (!attempt.value || applying.value) return
  applying.value = true
  error.value = ''
  try {
    if (pause) await pauseAllDownloads()
    const value = await accountApi.smsApply(attempt.value.id)
    if (stopped || !props.active) return
    attempt.value = value
    if (value.state === 'succeeded' && value.account) {
      store.adopt({ state: 'logged_in', profile: value.account, message: null })
      phone.value = ''
      code.value = ''
      await store.loadAccounts()
      ElMessage.success('手机号登录成功')
    }
  } catch (e) {
    if (!stopped) error.value = (e as Error).message
  } finally {
    applying.value = false
  }
}

onUnmounted(() => {
  emit('busy-change', false)
  stopped = true
  void reset()
  clearInterval(clock)
  phone.value = ''
  code.value = ''
})
</script>

<style scoped>
.sms-login {
  padding-top: 4px;
}

.sms-guide {
  color: var(--q-text-secondary, #475569);
  font-size: 13px;
  line-height: 1.65;
  margin: 0 0 16px;
}

.phone-prefix {
  font-size: 13px;
  font-weight: 600;
  color: var(--q-text-secondary, #475569);
  padding-right: 6px;
  border-right: 1px solid var(--q-border, #e5eaf3);
  margin-right: 4px;
}

.sms-code-row {
  display: flex;
  gap: 10px;
  width: 100%;
  min-width: 0;
}

.sms-code-row .el-input {
  flex: 1;
  min-width: 0;
}

.send-btn {
  flex-shrink: 0;
  min-width: 120px;
}

.sms-alert {
  margin-bottom: 14px;
}

.sms-phone-hint {
  width: 100%;
  margin-top: 6px;
  color: var(--el-color-danger, #dc2626);
  font-size: 12px;
  line-height: 1.5;
}

.sms-stage {
  width: 100%;
  margin-top: 8px;
  color: var(--el-color-primary, #2563eb);
  font-size: 13px;
  line-height: 1.5;
}

.sms-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  margin: 16px 0 12px;
}

.sms-actions .el-button {
  margin-left: 0;
}

.sms-footnote {
  color: var(--q-text-muted, #94a3b8);
  font-size: 12px;
  line-height: 1.65;
  margin: 8px 0 0;
}

@media (max-width: 480px) {
  .sms-code-row {
    flex-direction: column;
  }

  .send-btn {
    width: 100%;
  }
}
</style>
