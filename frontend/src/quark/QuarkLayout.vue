<template>
  <div class="quark-shell">
    <!-- Desktop Sidebar -->
    <aside class="quark-sidebar">
      <router-link to="/quark/files" class="brand" aria-label="夸克网盘首页">
        <div class="brand-icon" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="22" height="22" fill="none">
            <rect x="2" y="2" width="28" height="28" rx="9" fill="url(#quarkBrandGrad)" />
            <path
              d="M10.5 19.8c0-2.1 1.6-3.7 3.7-3.8.7-2.2 2.7-3.8 5.1-3.8 3 0 5.4 2.4 5.4 5.4 0 .2 0 .4-.1.6 1.2.5 2 1.6 2 3 0 1.8-1.4 3.2-3.2 3.2H13.6c-1.8 0-3.1-1.3-3.1-3.1v-1.5Z"
              fill="#fff"
              fill-opacity=".95"
            />
            <defs>
              <linearGradient id="quarkBrandGrad" x1="2" y1="2" x2="30" y2="30" gradientUnits="userSpaceOnUse">
                <stop stop-color="#3b82f6" />
                <stop offset="1" stop-color="#1d4ed8" />
              </linearGradient>
            </defs>
          </svg>
        </div>
        <div class="brand-text">
          <span class="brand-title">PanHub</span>
          <span class="brand-sub">夸克网盘 · 高速工作台</span>
        </div>
      </router-link>

      <!-- 网盘切换器（与百度端完全一致的对称体验） -->
      <div class="provider-switcher">
        <button type="button" class="provider-tab" @click="router.push('/files')">
          <span class="provider-dot provider-dot--baidu" />
          <span>百度网盘</span>
        </button>
        <button type="button" class="provider-tab is-active" aria-current="page">
          <span class="provider-dot provider-dot--quark" />
          <span>夸克网盘</span>
        </button>
      </div>

      <div class="nav-group-label">工作空间</div>
      <nav class="nav-list" aria-label="主导航">
        <router-link
          v-for="item in navItems"
          :key="item.path"
          :to="item.path"
          class="nav-item"
          :class="{ active: route.path === item.path }"
        >
          <el-icon class="nav-icon" :size="18"><component :is="item.icon" /></el-icon>
          <span class="nav-label">{{ item.label }}</span>
          <span
            v-if="item.path === '/quark/downloads' && liveActiveCount > 0"
            class="nav-badge nav-badge-active tabular-nums"
          >
            {{ liveActiveCount }}
          </span>
          <span
            v-else-if="item.path === '/quark/downloads' && liveFailedCount > 0"
            class="nav-badge nav-badge-danger tabular-nums"
          >
            {{ liveFailedCount }}
          </span>
        </router-link>
      </nav>

      <!-- Sidebar Account & Storage Card -->
      <div class="sidebar-footer">
        <div class="account-summary-card">
          <div class="summary-top" @click="router.push('/quark/account')">
            <AccountAvatar :profile="profile" :state="account.account?.state" :interactive="false" :size="38" />
            <div class="summary-info">
              <div class="summary-name">{{ profile?.nickname || '未登录账号' }}</div>
              <div class="summary-meta">
                <span class="state-dot" :class="stateDotClass" />
                <span>{{ account.account?.state === 'logged_in' ? membershipLabel(profile) : accountStateText(account.account?.state) }}</span>
              </div>
            </div>
          </div>

          <div v-if="storageTotal > 0" class="storage-meter">
            <div class="storage-labels tabular-nums">
              <span>云盘空间</span>
              <span>{{ storagePercent }}%</span>
            </div>
            <div class="storage-track">
              <div class="storage-fill" :style="{ width: `${storagePercent}%` }" />
            </div>
            <div class="storage-bytes tabular-nums">
              {{ formatFileSize(storageUsed) }} / {{ formatFileSize(storageTotal) }}
            </div>
          </div>

          <div v-if="otherAccounts.length > 0" class="quick-switch">
            <el-dropdown trigger="click" placement="top-start" @command="quickSwitch">
              <el-button size="small" text class="switch-trigger" :loading="switching">
                <el-icon><Switch /></el-icon>
                <span>快速切换账号（{{ savedCount }}）</span>
              </el-button>
              <template #dropdown>
                <el-dropdown-menu>
                  <el-dropdown-item
                    v-for="item in savedAccounts"
                    :key="item.id"
                    :command="item.id"
                    :disabled="item.active"
                  >
                    <span class="dropdown-account-item">
                      <span>{{ item.profile?.nickname || '未登录账号' }}</span>
                      <el-tag v-if="item.active" size="small" type="success">当前</el-tag>
                    </span>
                  </el-dropdown-item>
                </el-dropdown-menu>
              </template>
            </el-dropdown>
          </div>
        </div>
      </div>
    </aside>

    <!-- Main Area -->
    <div class="quark-main-column">
      <header class="quark-header">
        <div class="header-title-group">
          <h1 class="page-title">{{ route.meta.title || '夸克网盘' }}</h1>
          <span class="page-subtitle">{{ pageSubtitle }}</span>
        </div>
        <div class="header-right">
          <button
            v-if="liveActiveCount > 0"
            type="button"
            class="live-speed-pill tabular-nums"
            @click="router.push('/quark/downloads')"
          >
            <span class="pulse-dot" />
            <span>{{ liveActiveCount }} 个进行中</span>
            <span v-if="liveTotalSpeed > 0" class="speed-sep">·</span>
            <span v-if="liveTotalSpeed > 0">{{ formatSpeed(liveTotalSpeed) }}</span>
          </button>

          <div class="header-account" @click="router.push('/quark/account')">
            <div class="header-account-text">
              <span class="header-nickname">{{ profile?.nickname || '未登录' }}</span>
              <span class="header-tier">{{ accountStateText(account.account?.state) }}</span>
            </div>
            <AccountAvatar :profile="profile" :state="account.account?.state" @click.stop="router.push('/quark/account')" />
          </div>
        </div>
      </header>

      <main class="quark-content">
        <router-view :key="accountContextVersion" />
      </main>
    </div>

    <!-- Mobile Bottom Tab Bar -->
    <nav class="mobile-bottom-nav safe-area-bottom" aria-label="移动端导航">
      <router-link
        v-for="item in navItems"
        :key="item.path"
        :to="item.path"
        class="mobile-nav-item"
        :class="{ active: route.path === item.path }"
      >
        <div class="mobile-nav-icon-wrap">
          <el-icon :size="20"><component :is="item.icon" /></el-icon>
          <span
            v-if="item.path === '/quark/downloads' && liveActiveCount > 0"
            class="mobile-badge tabular-nums"
          >
            {{ liveActiveCount }}
          </span>
        </div>
        <span>{{ item.shortLabel }}</span>
      </router-link>
      <router-link to="/files" class="mobile-nav-item">
        <div class="mobile-nav-icon-wrap">
          <el-icon :size="20"><Switch /></el-icon>
        </div>
        <span>百度</span>
      </router-link>
    </nav>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { useRoute, useRouter } from 'vue-router'
import { ElMessage, ElNotification } from 'element-plus'
import { watchAccountAlerts, type AccountAlert } from './accountAlerts'
import { Download, FolderOpened, Switch, User } from '@element-plus/icons-vue'
import AccountAvatar from './AccountAvatar.vue'
import { accountContextVersion } from './context'
import { accountStateText, membershipLabel, useQuarkAccountStore } from './account'
import { listDownloads } from './api'
import { formatFileSize, formatSpeed } from '@/api/utils'
import { formatStoragePercent } from '@/utils/filePresentation'
import { liveActiveCount, liveFailedCount, liveTotalSpeed, publishDownloadSummary } from './liveSummary'

const route = useRoute()
const router = useRouter()
const account = useQuarkAccountStore()
const switching = ref(false)

const navItems = [
  { path: '/quark/files', label: '网盘管理', shortLabel: '网盘', icon: FolderOpened },
  { path: '/quark/downloads', label: '下载管理', shortLabel: '下载', icon: Download },
  { path: '/quark/account', label: '账号管理', shortLabel: '账号', icon: User },
]

const pageSubtitle = computed(() => {
  if (route.path === '/quark/files') return '浏览个人文件、一键目录下载与免转存分享下载'
  if (route.path === '/quark/downloads') return '断点续传、CRC64/SHA256 完整校验与多路并行调度'
  if (route.path === '/quark/account') return '管理服务端多账号会话、会员配额与身份切换'
  return ''
})

const profile = computed(() =>
  account.account?.state === 'mismatch'
    ? account.savedAccounts?.accounts.find(a => a.active)?.profile
    : account.account?.profile || account.savedAccounts?.accounts.find(a => a.active)?.profile,
)

const savedAccounts = computed(() => account.savedAccounts?.accounts || [])
const savedCount = computed(() => savedAccounts.value.length)
const otherAccounts = computed(() => savedAccounts.value.filter(a => !a.active))

const storageUsed = computed(() => profile.value?.membership?.used_bytes ?? 0)
const storageTotal = computed(() => profile.value?.membership?.total_bytes ?? 0)
const storagePercent = computed(() => formatStoragePercent(storageUsed.value, storageTotal.value))

const stateDotClass = computed(() => {
  const s = account.account?.state
  if (s === 'logged_in') return 'dot-online'
  if (s === 'expired' || s === 'mismatch') return 'dot-warn'
  return 'dot-offline'
})

async function syncDownloadSummary() {
  try {
    const tasks = await listDownloads()
    publishDownloadSummary(tasks)
  } catch {
    // Silent fallback when account is not logged in or backend temporarily unreachable.
  }
}

async function quickSwitch(id: string) {
  if (switching.value) return
  switching.value = true
  try {
    await account.switchAccount(id)
    ElMessage.success('已切换账号，原账号任务已暂停')
  } catch (e) {
    ElMessage.error((e as Error).message)
  } finally {
    switching.value = false
  }
}

watch(accountContextVersion, () => {
  void syncDownloadSummary()
})

function notifyExpired(alerts: AccountAlert[]) {
  const open = () => { if (route.path !== '/quark/account') void router.push('/quark/account') }
  const describe = (a: AccountAlert) => `「${a.nickname}」${a.active ? '（当前账号）' : ''}`
  // Several at once are merged so the corner is not flooded; each stays until closed.
  const groups = alerts.length > 3 ? [alerts] : alerts.map(a => [a])
  for (const group of groups) {
    ElNotification({
      type: 'warning',
      title: '夸克账号登录已失效',
      message: `${group.map(describe).join('、')}的登录已失效，请到账号管理重新登录。`,
      duration: 0,
      onClick: open,
    })
  }
  void account.loadAccounts().catch(() => {})
  if (alerts.some(a => a.active)) void account.load(true).catch(() => {})
}

let stopAlerts: (() => void) | undefined

onMounted(() => {
  void account.load().catch(() => {})
  void account.loadAccounts().catch(() => {})
  void syncDownloadSummary()
  stopAlerts = watchAccountAlerts(notifyExpired)
})

onUnmounted(() => stopAlerts?.())
</script>

<style scoped>
.quark-shell {
  display: flex;
  height: 100vh;
  width: 100%;
  background: var(--q-bg);
  overflow: hidden;
}

.quark-sidebar {
  width: 244px;
  flex-shrink: 0;
  background: var(--q-surface);
  border-right: 1px solid var(--q-border);
  display: flex;
  flex-direction: column;
  padding: 14px 12px 14px;
}

.brand {
  display: flex;
  align-items: center;
  gap: 11px;
  padding: 4px 8px 14px;
  cursor: pointer;
  user-select: none;
  color: inherit;
  text-decoration: none;
  border-radius: 10px;
  outline: none;
}

.brand:focus-visible {
  box-shadow: 0 0 0 3px var(--q-primary-ring);
}

.provider-switcher {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 4px;
  padding: 4px;
  margin-bottom: 12px;
  border-radius: 10px;
  background: var(--app-surface-subtle, #f1f5f9);
  border: 1px solid var(--app-border-light, #edf1f7);
  flex-shrink: 0;
}

.provider-tab {
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 6px;
  height: 30px;
  padding: 0 8px;
  border: none;
  border-radius: 7px;
  background: transparent;
  color: var(--q-text-secondary);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: background-color 0.15s ease, color 0.15s ease, box-shadow 0.15s ease;
  white-space: nowrap;
}

.provider-tab:hover:not(.is-active) {
  color: var(--q-text);
  background: rgba(255, 255, 255, 0.55);
}

.provider-tab.is-active {
  background: var(--q-surface);
  color: var(--q-primary);
  font-weight: 600;
  box-shadow: 0 1px 3px rgba(15, 23, 42, 0.08);
}

.provider-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  flex-shrink: 0;
}

.provider-dot--baidu {
  background: #2563eb;
}

.provider-dot--quark {
  background: #7c3aed;
}

.nav-group-label {
  padding: 2px 12px 6px;
  font-size: 11px;
  font-weight: 600;
  letter-spacing: 0.04em;
  color: var(--q-text-muted);
  user-select: none;
}

.brand-icon {
  width: 36px;
  height: 36px;
  border-radius: 10px;
  background: var(--q-primary-soft);
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
}

.brand-text {
  display: flex;
  flex-direction: column;
  min-width: 0;
}

.brand-title {
  font-size: 16px;
  font-weight: 700;
  color: var(--q-text);
  letter-spacing: -0.01em;
  line-height: 1.25;
}

.brand-sub {
  font-size: 11px;
  color: var(--q-text-muted);
  margin-top: 1px;
}

.nav-list {
  display: flex;
  flex-direction: column;
  gap: 4px;
  flex: 1;
}

.nav-item {
  display: flex;
  align-items: center;
  gap: 11px;
  padding: 11px 14px;
  border-radius: 10px;
  color: var(--q-text-secondary);
  text-decoration: none;
  font-size: 14px;
  font-weight: 500;
  transition: background-color 0.15s ease, color 0.15s ease;
}

.nav-item:hover {
  background: var(--q-surface-muted);
  color: var(--q-text);
}

.nav-item.active {
  background: var(--q-primary-soft);
  color: var(--q-primary);
  font-weight: 600;
}

.nav-icon {
  flex-shrink: 0;
}

.nav-label {
  flex: 1;
}

.nav-badge {
  min-width: 20px;
  height: 20px;
  padding: 0 6px;
  border-radius: 999px;
  font-size: 11px;
  font-weight: 600;
  display: inline-flex;
  align-items: center;
  justify-content: center;
}

.nav-badge-active {
  background: var(--q-primary);
  color: #ffffff;
}

.nav-badge-danger {
  background: var(--q-danger);
  color: #ffffff;
}

.sidebar-footer {
  margin-top: 12px;
  padding-top: 12px;
  border-top: 1px solid var(--q-border);
}

.account-summary-card {
  background: var(--q-surface-muted);
  border: 1px solid var(--q-border);
  border-radius: 12px;
  padding: 12px;
}

.summary-top {
  display: flex;
  align-items: center;
  gap: 10px;
  cursor: pointer;
}

.summary-info {
  min-width: 0;
  flex: 1;
}

.summary-name {
  font-size: 13px;
  font-weight: 600;
  color: var(--q-text);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.summary-meta {
  display: flex;
  align-items: center;
  gap: 5px;
  font-size: 11px;
  color: var(--q-text-secondary);
  margin-top: 2px;
}

.state-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  flex-shrink: 0;
}

.dot-online {
  background: var(--q-success);
}

.dot-warn {
  background: var(--q-warning);
}

.dot-offline {
  background: var(--q-text-muted);
}

.storage-meter {
  margin-top: 11px;
  padding-top: 10px;
  border-top: 1px dashed var(--q-border-strong);
}

.storage-labels {
  display: flex;
  justify-content: space-between;
  font-size: 11px;
  color: var(--q-text-secondary);
  margin-bottom: 5px;
}

.storage-track {
  height: 6px;
  background: #e2e8f0;
  border-radius: 999px;
  overflow: hidden;
}

.storage-fill {
  height: 100%;
  background: linear-gradient(90deg, #3b82f6 0%, #2563eb 100%);
  border-radius: 999px;
  transition: width 0.3s ease;
}

.storage-bytes {
  margin-top: 4px;
  font-size: 11px;
  color: var(--q-text-muted);
}

.quick-switch {
  margin-top: 8px;
  padding-top: 8px;
  border-top: 1px solid var(--q-border);
}

.switch-trigger {
  width: 100%;
  justify-content: flex-start;
  padding: 4px 6px;
  color: var(--q-primary);
  font-size: 12px;
}

.dropdown-account-item {
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 12px;
  min-width: 140px;
}

.quark-main-column {
  flex: 1;
  min-width: 0;
  display: flex;
  flex-direction: column;
  height: 100%;
}

.quark-header {
  height: 64px;
  flex-shrink: 0;
  background: rgba(255, 255, 255, 0.92);
  backdrop-filter: blur(8px);
  border-bottom: 1px solid var(--q-border);
  padding: 0 24px;
  display: flex;
  align-items: center;
  justify-content: space-between;
  gap: 16px;
}

.header-title-group {
  display: flex;
  align-items: baseline;
  gap: 12px;
  min-width: 0;
}

.page-title {
  font-size: 18px;
  font-weight: 700;
  color: var(--q-text);
  margin: 0;
  white-space: nowrap;
}

.page-subtitle {
  font-size: 12px;
  color: var(--q-text-muted);
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.header-right {
  display: flex;
  align-items: center;
  gap: 14px;
  flex-shrink: 0;
}

.live-speed-pill {
  display: inline-flex;
  align-items: center;
  gap: 7px;
  height: 32px;
  padding: 0 12px;
  border-radius: 999px;
  border: 1px solid #bfdbfe;
  background: var(--q-primary-soft);
  color: var(--q-primary);
  font-size: 12px;
  font-weight: 600;
  cursor: pointer;
  transition: background-color 0.15s ease;
}

.live-speed-pill:hover {
  background: #dbeafe;
}

.pulse-dot {
  width: 7px;
  height: 7px;
  border-radius: 50%;
  background: var(--q-primary);
  animation: pulse 1.6s infinite;
}

@keyframes pulse {
  0%, 100% { opacity: 1; transform: scale(1); }
  50% { opacity: 0.45; transform: scale(0.85); }
}

.speed-sep {
  opacity: 0.5;
}

.header-account {
  display: flex;
  align-items: center;
  gap: 10px;
  cursor: pointer;
}

.header-account-text {
  display: flex;
  flex-direction: column;
  align-items: flex-end;
  line-height: 1.25;
}

.header-nickname {
  font-size: 13px;
  font-weight: 600;
  color: var(--q-text);
  max-width: 140px;
  white-space: nowrap;
  overflow: hidden;
  text-overflow: ellipsis;
}

.header-tier {
  font-size: 11px;
  color: var(--q-text-muted);
}

.quark-content {
  flex: 1;
  min-height: 0;
  overflow: hidden;
  display: flex;
  flex-direction: column;
}

.mobile-bottom-nav {
  display: none;
}

@media (max-width: 960px) {
  .page-subtitle {
    display: none;
  }
}

@media (max-width: 768px) {
  .quark-sidebar {
    display: none;
  }

  .quark-header {
    height: 56px;
    padding: 0 14px;
  }

  .header-account-text {
    display: none;
  }

  .quark-content {
    padding-bottom: 60px;
  }

  .mobile-bottom-nav {
    position: fixed;
    left: 0;
    right: 0;
    bottom: 0;
    z-index: 40;
    display: flex;
    background: rgba(255, 255, 255, 0.96);
    backdrop-filter: blur(10px);
    border-top: 1px solid var(--q-border);
    height: 58px;
  }

  .mobile-nav-item {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 2px;
    text-decoration: none;
    color: var(--q-text-secondary);
    font-size: 11px;
    font-weight: 500;
  }

  .mobile-nav-item.active {
    color: var(--q-primary);
    font-weight: 600;
  }

  .mobile-nav-icon-wrap {
    position: relative;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }

  .mobile-badge {
    position: absolute;
    top: -4px;
    right: -10px;
    min-width: 16px;
    height: 16px;
    padding: 0 4px;
    border-radius: 999px;
    background: var(--q-primary);
    color: #fff;
    font-size: 10px;
    font-weight: 700;
    display: inline-flex;
    align-items: center;
    justify-content: center;
  }
}
</style>
