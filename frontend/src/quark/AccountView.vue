<template>
  <div class="account-page">
    <div class="account-inner">
      <!-- Hero Current Account Card -->
      <section class="hero-card">
        <div class="hero-main">
          <div class="hero-identity">
            <AccountAvatar
              :profile="currentProfile"
              :state="store.account?.state"
              :interactive="false"
              :size="64"
            />
            <div class="hero-info">
              <div class="hero-title-row">
                <h2>{{ currentProfile?.nickname || '未登录夸克账号' }}</h2>
                <el-tag :type="store.account?.state === 'logged_in' ? 'success' : 'info'" effect="light">
                  {{ accountStateText(store.account?.state) }}
                </el-tag>
                <el-tag v-if="currentProfile" :type="membershipTag(currentProfile, now)" effect="light">
                  {{ membershipLabel(currentProfile, now) }}
                </el-tag>
              </div>
              <div v-if="currentProfile" class="hero-facts">
                <span class="fact-chip">
                  <el-icon><Iphone /></el-icon>
                  <span>{{ phoneSourceLabel(currentProfile.phone) }}</span>
                  <strong v-if="currentProfile.phone" class="tabular-nums">{{ currentProfile.phone.number }}</strong>
                </span>
                <span v-if="currentProfile.membership?.expires_at" class="fact-chip tabular-nums">
                  <el-icon><Calendar /></el-icon>
                  <span>会员到期：{{ dateText(currentProfile.membership.expires_at) }}</span>
                </span>
                <span v-if="capacityText(currentProfile)" class="fact-chip tabular-nums">
                  <el-icon><Coin /></el-icon>
                  <span>空间：{{ capacityText(currentProfile) }}</span>
                </span>
              </div>
              <p class="hero-desc">此处管理服务端使用的夸克网盘账号与多账号切换，每个账号独立保存会话、下载目录与任务断点。</p>
            </div>
          </div>

          <div class="hero-actions">
            <el-button v-if="store.account?.state !== 'logged_out'" type="danger" plain :loading="loggingOut" :disabled="busy" @click="logout">
              退出网盘账号
            </el-button>
          </div>
        </div>

        <div v-if="currentStorageTotal > 0" class="hero-storage">
          <div class="storage-header tabular-nums">
            <span>云盘已用空间</span>
            <span>{{ capacityText(currentProfile) }}（{{ currentStoragePercent }}%）</span>
          </div>
          <div class="storage-bar-track">
            <div class="storage-bar-fill" :style="{ width: `${currentStoragePercent}%` }" />
          </div>
        </div>

        <el-alert v-if="store.account?.message" :title="store.account.message" type="warning" :closable="false" class="hero-alert" />
      </section>

      <!-- Two-column workspace -->
      <div class="account-grid">
        <!-- Saved Accounts Column -->
        <el-card class="saved-card" shadow="never">
          <template #header>
            <div class="card-header">
              <div class="card-title-group">
                <h3>已保存账号</h3>
                <el-tag size="small" type="info" effect="plain" class="tabular-nums">
                  {{ (store.savedAccounts?.accounts || []).length }} 个
                </el-tag>
              </div>
              <el-button link type="primary" :loading="loadingAccounts" :disabled="busy" @click="refreshAccounts">
                刷新列表
              </el-button>
            </div>
          </template>

          <p class="section-hint">切换账号会自动暂停当前账号的下载。各账号的登录凭据、任务进度和已下载文件相互隔离，切回后可继续。</p>

          <div v-if="!(store.savedAccounts?.accounts || []).length" class="empty-saved">
            <el-empty description="暂无已保存账号，请在右侧登录" :image-size="68" />
          </div>

          <div v-else class="saved-list">
            <div
              v-for="saved in store.savedAccounts?.accounts || []"
              :key="saved.id"
              class="saved-account"
              :class="{ 'is-active': saved.active }"
              :data-account-id="saved.id"
            >
              <div class="saved-top">
                <AccountAvatar
                  :profile="saved.profile"
                  :state="saved.state === 'saved' ? 'logged_in' : saved.state"
                  :interactive="false"
                  :size="44"
                />
                <div class="saved-details">
                  <div class="identity-heading">
                    <strong class="saved-name">{{ saved.profile?.nickname || '未登录账号' }}</strong>
                    <el-tag size="small" :type="membershipTag(saved.profile, now)">
                      {{ membershipLabel(saved.profile, now) }}
                    </el-tag>
                    <el-tag v-if="saved.active" type="success" size="small">使用中</el-tag>
                  </div>

                  <div class="saved-meta-row">
                    <span class="phone-line">
                      {{ phoneSourceLabel(saved.profile?.phone) }}<strong v-if="saved.profile?.phone"> {{ saved.profile.phone.number }}</strong>
                    </span>
                    <span v-if="saved.profile?.membership?.expires_at" class="account-meta tabular-nums">
                      会员到期：{{ dateText(saved.profile.membership.expires_at) }}
                    </span>
                    <span v-if="capacityText(saved.profile)" class="account-meta tabular-nums">
                      空间：{{ capacityText(saved.profile) }}
                    </span>
                  </div>

                  <div class="saved-status-line">
                    {{
                      saved.active
                        ? '当前账号'
                        : saved.state === 'mismatch'
                          ? '身份不匹配，需重新登录'
                          : saved.state === 'expired'
                            ? '登录已失效'
                            : saved.state === 'logged_out'
                              ? '已退出，需重新登录'
                              : '已保存'
                    }}<template v-if="saved.profile?.verified_at"> · 上次验证 {{ dateText(saved.profile.verified_at) }}</template>
                  </div>

                  <div v-if="rowErrors[saved.id]" class="row-error">{{ rowErrors[saved.id] }}</div>
                </div>
              </div>

              <div class="saved-actions">
                <el-button
                  size="small"
                  :disabled="busy"
                  :loading="metadataRefreshing === saved.id"
                  @click="refreshMetadata(saved.id)"
                >
                  刷新资料
                </el-button>
                <el-button size="small" :disabled="busy || !saved.profile" @click="editPhone(saved)">
                  {{ saved.profile?.phone ? '手机号备注' : '补充手机号' }}
                </el-button>
                <el-button
                  v-if="!saved.active"
                  size="small"
                  type="primary"
                  :disabled="busy"
                  :loading="switching === saved.id"
                  @click="switchTo(saved.id)"
                >
                  切换
                </el-button>
                <el-button
                  size="small"
                  type="danger"
                  plain
                  :disabled="busy"
                  :loading="removing === saved.id"
                  @click="removeSaved(saved)"
                >
                  移除
                </el-button>
              </div>
            </div>
          </div>
        </el-card>

        <!-- Login Panel Column -->
        <el-card class="login-card" shadow="never">
          <template #header>
            <div class="card-header">
              <h3>添加或重新登录账号</h3>
            </div>
          </template>

          <el-tabs v-model="tab" class="login-tabs" @tab-change="stopQr">
            <el-tab-pane label="扫码登录" name="qr">
              <p class="section-hint">打开手机夸克 App 扫描下方二维码，并在手机端确认授权。</p>

              <div class="qr-stage">
                <div v-if="qr?.image_data && qr.state === 'waiting'" class="qr-frame">
                  <img :src="qr.image_data" alt="夸克账号登录二维码" class="qr-image" />
                  <div class="qr-countdown tabular-nums">等待手机确认，{{ remaining }} 秒后过期</div>
                </div>
                <el-empty
                  v-else
                  :description="
                    qr?.state === 'expired'
                      ? '二维码已过期，请重新生成'
                      : qr?.state === 'ready'
                        ? '手机已确认，等待应用登录'
                        : qr?.state === 'succeeded'
                          ? '登录成功'
                          : '点击下方按钮生成二维码'
                  "
                  :image-size="76"
                />
              </div>

              <div class="login-actions">
                <el-button type="primary" size="large" :loading="starting" :disabled="busy" @click="begin">
                  {{ qr ? '刷新二维码' : '生成登录二维码' }}
                </el-button>
                <el-button v-if="qr && qr.state !== 'succeeded'" size="large" :disabled="busy" @click="stopQr">
                  取消扫码
                </el-button>
                <el-button v-if="qr?.state === 'ready'" size="large" type="warning" :loading="applying" @click="apply(true)">
                  暂停全部任务并应用登录
                </el-button>
              </div>
            </el-tab-pane>

            <el-tab-pane label="手机号登录" name="sms">
              <SmsLogin :key="smsVersion" :active="tab === 'sms'" @busy-change="smsBusy = $event" />
            </el-tab-pane>
          </el-tabs>

          <el-alert v-if="error" :title="error" type="error" :closable="false" class="error" />

          <div class="scope-footer">
            <p class="scope-note">
              新账号登录后自动保存并切换，原账号和任务保留；重复登录同一账号仅更新凭据。若当前有活动下载任务，请先暂停再应用新账号。
            </p>
            <el-button size="small" plain :disabled="busy" @click="pauseTasks">
              <el-icon><VideoPause /></el-icon>
              <span>暂停全部下载任务</span>
            </el-button>
          </div>
        </el-card>
      </div>
    </div>

    <!-- Phone Note Dialog -->
    <el-dialog
      class="quark-overlay"
      v-model="phoneVisible"
      title="手机号备注"
      width="min(440px, 94vw)"
      :close-on-click-modal="!phoneSaving"
      :close-on-press-escape="!phoneSaving"
      :show-close="!phoneSaving"
      @closed="phoneDraft = ''; phoneError = ''"
    >
      <p class="dialog-target-name">{{ phoneTarget?.profile?.nickname }}</p>
      <p class="section-hint">备注仅用于区分账号，不会绑定或修改夸克账号的手机号。保存后脱敏显示。</p>
      <el-input
        v-model="phoneDraft"
        type="tel"
        maxlength="16"
        autocomplete="off"
        placeholder="11位手机号，或 138****5678"
        :disabled="phoneSaving"
        @keyup.enter="savePhone(phoneDraft)"
      />
      <el-alert v-if="phoneError" :title="phoneError" type="error" :closable="false" class="error" />
      <template #footer>
        <el-button :disabled="phoneSaving" @click="phoneVisible = false">取消</el-button>
        <el-button v-if="phoneTarget?.profile?.phone" :disabled="phoneSaving" @click="savePhone('')">清除号码</el-button>
        <el-button type="primary" :loading="phoneSaving" @click="savePhone(phoneDraft)">保存备注</el-button>
      </template>
    </el-dialog>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { Calendar, Coin, Iphone, VideoPause } from '@element-plus/icons-vue'
import {
  accountApi,
  accountStateText,
  membershipLabel,
  membershipTag,
  phoneSourceLabel,
  useQuarkAccountStore,
  type AccountProfile,
  type SavedAccount,
  type QrLogin,
} from './account'
import { formatFileSize } from '@/api/utils'
import { pauseAllDownloads } from './api'
import { formatStoragePercent } from '@/utils/filePresentation'
import SmsLogin from './SmsLogin.vue'
import AccountAvatar from './AccountAvatar.vue'

const store = useQuarkAccountStore()
const tab = ref('qr')
const qr = ref<QrLogin | null>(null)
const error = ref('')
const loggingOut = ref(false)
const starting = ref(false)
const applying = ref(false)
const loadingAccounts = ref(false)
const switching = ref('')
const removing = ref('')
const smsBusy = ref(false)
const smsVersion = ref(0)
const metadataRefreshing = ref('')
const rowErrors = ref<Record<string, string>>({})
const phoneVisible = ref(false)
const phoneTarget = ref<SavedAccount | null>(null)
const phoneDraft = ref('')
const phoneSaving = ref(false)
const phoneError = ref('')
const now = ref(Date.now())

const busy = computed(
  () =>
    loggingOut.value ||
    loadingAccounts.value ||
    starting.value ||
    applying.value ||
    smsBusy.value ||
    !!switching.value ||
    !!removing.value ||
    !!metadataRefreshing.value ||
    phoneSaving.value,
)

const currentProfile = computed(() => {
  const saved = store.savedAccounts?.accounts.find(a => a.active)?.profile
  const current = store.account?.profile
  if (store.account?.state === 'mismatch' || !current) return saved
  return saved?.fingerprint === current.fingerprint && saved.verified_at >= current.verified_at ? saved : current
})

const currentStorageUsed = computed(() => currentProfile.value?.membership?.used_bytes ?? 0)
const currentStorageTotal = computed(() => currentProfile.value?.membership?.total_bytes ?? 0)
const currentStoragePercent = computed(() => formatStoragePercent(currentStorageUsed.value, currentStorageTotal.value))

const dateText = (seconds: number) => new Date(seconds * 1000).toLocaleDateString('zh-CN')

function capacityText(profile?: AccountProfile | null) {
  const member = profile?.membership
  return member?.total_bytes != null
    ? `${member.used_bytes != null ? formatFileSize(member.used_bytes) + ' / ' : ''}${formatFileSize(member.total_bytes)}`
    : ''
}

const remaining = computed(() => Math.max(0, (qr.value?.expires_at || 0) - Math.floor(now.value / 1000)))

let stopped = false
let timer: ReturnType<typeof setTimeout> | undefined
let clock: ReturnType<typeof setInterval> | undefined
let generation = 0

async function stopQr() {
  generation++
  clearTimeout(timer)
  const previous = qr.value
  qr.value = null
  if (previous && previous.state !== 'succeeded') {
    try {
      await accountApi.cancel(previous.id)
    } catch {
      /* An expired/cancelled attempt has no authority. */
    }
  }
}

async function begin() {
  if (busy.value) return
  starting.value = true
  error.value = ''
  await stopQr()
  const run = generation
  try {
    const next = await accountApi.begin()
    if (!stopped && run === generation) {
      qr.value = next
      schedule(run)
    } else {
      await accountApi.cancel(next.id)
    }
  } catch (e) {
    if (!stopped) error.value = (e as Error).message
  } finally {
    starting.value = false
  }
}

function schedule(run: number) {
  clearTimeout(timer)
  timer = setTimeout(() => void poll(run), 2000)
}

async function poll(run: number) {
  if (stopped || run !== generation || !qr.value) return
  try {
    const next = await accountApi.poll(qr.value.id)
    if (stopped || run !== generation) return
    qr.value = next
    if (next.state === 'waiting') schedule(run)
    else if (next.state === 'ready') await apply(false)
  } catch (e) {
    if (!stopped && run === generation) error.value = (e as Error).message
  }
}

async function apply(pause: boolean) {
  if (!qr.value || applying.value) return
  applying.value = true
  error.value = ''
  try {
    if (pause) await pauseAllDownloads()
    const next = await accountApi.apply(qr.value.id)
    if (stopped) return
    qr.value = next
    if (next.state === 'succeeded' && next.account) {
      store.adopt({ state: 'logged_in', profile: next.account, message: null })
      await store.loadAccounts()
      ElMessage.success('夸克账号登录成功')
    }
  } catch (e) {
    if (!stopped) error.value = (e as Error).message
  } finally {
    applying.value = false
  }
}

async function pauseTasks() {
  try {
    await pauseAllDownloads()
    ElMessage.success('下载任务已全部暂停')
  } catch (e) {
    error.value = (e as Error).message
  }
}

async function logout() {
  try {
    await ElMessageBox.confirm('退出当前网盘账号？该账号的任务和文件会保留，其他已保存账号不受影响。', '退出网盘账号', {
      type: 'warning',
    })
  } catch {
    return
  }
  await stopQr()
  loggingOut.value = true
  error.value = ''
  try {
    store.adopt(await accountApi.logout())
    await store.loadAccounts()
    smsVersion.value++
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    loggingOut.value = false
  }
}

async function refreshAccounts() {
  loadingAccounts.value = true
  try {
    await store.loadAccounts()
  } catch (e) {
    error.value = (e as Error).message
  } finally {
    loadingAccounts.value = false
  }
}

async function refreshMetadata(id: string) {
  if (busy.value) return
  metadataRefreshing.value = id
  error.value = ''
  await stopQr()
  try {
    const result = await accountApi.refresh(id)
    if (stopped) return
    if (store.savedAccounts?.active_id === id) store.adopt(result)
    await store.loadAccounts()
    const saved = store.savedAccounts?.accounts.find(a => a.id === id)
    if (saved && (result.state === 'expired' || result.state === 'logged_out' || result.state === 'mismatch')) {
      saved.state = result.state
    }
    rowErrors.value[id] = result.state === 'logged_in' ? '' : result.message || accountStateText(result.state)
  } catch (e) {
    if (!stopped) rowErrors.value[id] = (e as Error).message
  } finally {
    metadataRefreshing.value = ''
  }
}

async function editPhone(saved: SavedAccount) {
  if (busy.value) return
  phoneSaving.value = true
  await stopQr()
  phoneTarget.value = saved
  phoneDraft.value = saved.profile?.phone?.number || ''
  phoneError.value = ''
  phoneVisible.value = true
  phoneSaving.value = false
}

async function savePhone(value: string) {
  if (phoneSaving.value || !phoneTarget.value) return
  phoneSaving.value = true
  phoneError.value = ''
  try {
    const profile = await accountApi.phone(phoneTarget.value.id, value.trim())
    if (stopped) return
    if (store.savedAccounts?.active_id === phoneTarget.value.id && store.account) {
      store.adopt({ ...store.account, profile })
    }
    await store.loadAccounts()
    phoneVisible.value = false
    phoneDraft.value = ''
  } catch (e) {
    if (!stopped) phoneError.value = (e as Error).message
  } finally {
    phoneSaving.value = false
  }
}

async function switchTo(id: string) {
  if (busy.value) return
  switching.value = id
  error.value = ''
  await stopQr()
  try {
    await store.switchAccount(id)
    ElMessage.success('已切换账号，原账号任务已暂停')
  } catch (e) {
    if (!stopped) error.value = (e as Error).message
  } finally {
    switching.value = ''
  }
}

async function removeSaved(saved: SavedAccount) {
  if (busy.value) return
  const name = saved.profile?.nickname || '该账号'
  try {
    await ElMessageBox.confirm(
      `移除「${name}」？将在夸克服务端退出该账号（失败自动重试 3 次并核实），删除本服务保存的登录凭据，以及该账号的全部下载任务记录和未完成的临时文件；正在进行的下载会被停止。已下载完成的文件保留在原目录。`,
      '移除账号',
      { type: 'warning', confirmButtonText: '移除', cancelButtonText: '取消' },
    )
  } catch {
    return
  }
  removing.value = saved.id
  error.value = ''
  await stopQr()
  try {
    const result = await store.removeAccount(saved.id)
    if (stopped) return
    delete rowErrors.value[saved.id]
    smsVersion.value++
    if (result.remote === 'unconfirmed' || !result.cleanup_complete) {
      ElMessage({ type: 'warning', message: result.message, duration: 10000, showClose: true })
    } else {
      ElMessage.success(result.message)
    }
  } catch (e) {
    if (!stopped) rowErrors.value[saved.id] = (e as Error).message
  } finally {
    removing.value = ''
  }
}

async function loadSavedAvatars() {
  loadingAccounts.value = true
  try {
    await store.loadAccounts()
    const missing = (store.savedAccounts?.accounts || []).filter(
      a => a.profile && !a.profile.avatar_url && a.state === 'saved',
    )
    for (const saved of missing) {
      if (stopped) return
      const result = await accountApi.refresh(saved.id)
      if (stopped) return
      if (result.state !== 'logged_in') rowErrors.value[saved.id] = result.message || accountStateText(result.state)
    }
    if (!stopped && missing.length) await store.loadAccounts()
  } catch (e) {
    if (!stopped) error.value = (e as Error).message
  } finally {
    loadingAccounts.value = false
  }
}

onMounted(() => {
  void loadSavedAvatars()
  void store.load().catch(e => {
    error.value = (e as Error).message
  })
  clock = setInterval(() => {
    now.value = Date.now()
  }, 1000)
})

onUnmounted(() => {
  stopped = true
  void stopQr()
  clearInterval(clock)
})
</script>

<style scoped>
.account-page {
  height: 100%;
  overflow: auto;
  padding: 24px;
}

.account-inner {
  max-width: 1180px;
  margin: 0 auto;
  display: flex;
  flex-direction: column;
  gap: 20px;
}

.hero-card {
  background: linear-gradient(135deg, #ffffff 0%, #f8fbff 100%);
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: var(--q-radius-lg, 16px);
  padding: 24px;
  box-shadow: var(--q-shadow-sm);
}

.hero-main {
  display: flex;
  align-items: flex-start;
  justify-content: space-between;
  gap: 20px;
  flex-wrap: wrap;
}

.hero-identity {
  display: flex;
  align-items: flex-start;
  gap: 18px;
  min-width: 0;
  flex: 1;
}

.hero-info {
  min-width: 0;
  flex: 1;
}

.hero-title-row {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 10px;
}

.hero-title-row h2 {
  margin: 0;
  font-size: 20px;
  font-weight: 700;
  color: var(--q-text, #0f172a);
  overflow-wrap: anywhere;
}

.hero-facts {
  display: flex;
  flex-wrap: wrap;
  gap: 8px 18px;
  margin-top: 10px;
  font-size: 13px;
  color: var(--q-text-secondary, #475569);
}

.fact-chip {
  display: inline-flex;
  align-items: center;
  gap: 5px;
}

.hero-desc {
  margin: 10px 0 0;
  font-size: 12px;
  color: var(--q-text-muted, #94a3b8);
  line-height: 1.6;
}

.hero-actions {
  display: flex;
  flex-wrap: wrap;
  gap: 10px;
  flex-shrink: 0;
}

.hero-actions .el-button {
  margin-left: 0;
}

.hero-storage {
  margin-top: 18px;
  padding-top: 16px;
  border-top: 1px solid var(--q-border, #e5eaf3);
}

.storage-header {
  display: flex;
  justify-content: space-between;
  font-size: 12px;
  color: var(--q-text-secondary, #475569);
  margin-bottom: 8px;
}

.storage-bar-track {
  height: 8px;
  background: #e2e8f0;
  border-radius: 999px;
  overflow: hidden;
}

.storage-bar-fill {
  height: 100%;
  background: linear-gradient(90deg, #3b82f6 0%, #2563eb 100%);
  border-radius: 999px;
  transition: width 0.3s ease;
}

.hero-alert {
  margin-top: 16px;
}

.account-grid {
  display: grid;
  grid-template-columns: minmax(0, 1.15fr) minmax(0, 1fr);
  gap: 20px;
  align-items: start;
}

.card-header {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
}

.card-title-group {
  display: flex;
  align-items: center;
  gap: 10px;
}

.card-header h3 {
  margin: 0;
  font-size: 16px;
  font-weight: 600;
  color: var(--q-text, #0f172a);
}

.section-hint {
  color: var(--q-text-muted, #94a3b8);
  font-size: 12.5px;
  line-height: 1.65;
  margin: 0 0 14px;
}

.saved-list {
  display: flex;
  flex-direction: column;
  gap: 12px;
}

.saved-account {
  border: 1px solid var(--q-border, #e5eaf3);
  border-radius: 12px;
  padding: 14px 16px;
  background: var(--q-surface, #ffffff);
  display: flex;
  flex-direction: column;
  gap: 12px;
  transition: border-color 0.16s ease, box-shadow 0.16s ease;
}

.saved-account:hover {
  border-color: var(--q-border-strong, #cbd5e1);
  box-shadow: var(--q-shadow-xs);
}

.saved-account.is-active {
  border-color: #93c5fd;
  background: linear-gradient(135deg, #f8fbff 0%, #ffffff 100%);
}

.saved-top {
  display: flex;
  align-items: flex-start;
  gap: 12px;
}

.saved-details {
  display: flex;
  flex-direction: column;
  flex: 1;
  min-width: 0;
  overflow-wrap: anywhere;
}

.identity-heading {
  display: flex;
  align-items: center;
  flex-wrap: wrap;
  gap: 8px;
}

.saved-name {
  font-size: 15px;
  font-weight: 600;
  color: var(--q-text, #0f172a);
}

.saved-meta-row {
  display: flex;
  flex-wrap: wrap;
  gap: 4px 14px;
  margin-top: 6px;
  font-size: 12.5px;
  color: var(--q-text-secondary, #475569);
}

.saved-status-line {
  margin-top: 5px;
  font-size: 12px;
  color: var(--q-text-muted, #94a3b8);
}

.row-error {
  color: var(--q-danger, #dc2626);
  font-size: 12px;
  margin-top: 6px;
}

.saved-actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: flex-end;
  gap: 8px;
  padding-top: 10px;
  border-top: 1px dashed var(--q-border, #e5eaf3);
}

.saved-actions .el-button {
  margin-left: 0;
}

.qr-stage {
  min-height: 270px;
  display: flex;
  justify-content: center;
  align-items: center;
  background: var(--q-surface-muted, #f8fafc);
  border: 1px dashed var(--q-border-strong, #d5deec);
  border-radius: 14px;
  padding: 20px;
}

.qr-frame {
  display: flex;
  flex-direction: column;
  align-items: center;
  gap: 12px;
}

.qr-image {
  width: 210px;
  height: 210px;
  max-width: 100%;
  padding: 10px;
  background: #ffffff;
  border-radius: 12px;
  box-shadow: var(--q-shadow-sm);
}

.qr-countdown {
  font-size: 12.5px;
  font-weight: 500;
  color: var(--q-primary, #2563eb);
  background: var(--q-primary-soft, #eff6ff);
  padding: 4px 12px;
  border-radius: 999px;
}

.login-actions {
  display: flex;
  flex-wrap: wrap;
  justify-content: center;
  gap: 10px;
  margin-top: 16px;
}

.login-actions .el-button {
  margin-left: 0;
}

.error {
  margin-top: 14px;
}

.scope-footer {
  margin-top: 20px;
  padding-top: 14px;
  border-top: 1px solid var(--q-border, #e5eaf3);
  display: flex;
  flex-direction: column;
  align-items: flex-start;
  gap: 10px;
}

.scope-note {
  margin: 0;
  color: var(--q-text-muted, #94a3b8);
  font-size: 12px;
  line-height: 1.65;
}

.dialog-target-name {
  font-weight: 600;
  font-size: 14px;
  margin: 0 0 6px;
}

@media (max-width: 960px) {
  .account-grid {
    grid-template-columns: 1fr;
  }
}

@media (max-width: 640px) {
  .account-page {
    padding: 12px;
  }

  .hero-card {
    padding: 16px;
  }

  .hero-identity {
    gap: 12px;
  }

  .saved-actions {
    justify-content: flex-start;
  }

  .qr-image {
    width: 184px;
    height: 184px;
  }
}
</style>
