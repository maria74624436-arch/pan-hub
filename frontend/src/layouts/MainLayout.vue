<template>
  <el-container class="main-layout" :class="{ 'is-mobile': isMobile }">
    <!-- PC端侧边栏 -->
    <el-aside v-if="!isMobile" :width="isCollapse ? '68px' : '244px'" class="sidebar" :class="{ 'is-collapsed': isCollapse }">
      <router-link to="/files" class="sidebar-brand" aria-label="PanHub 首页">
        <div class="brand-mark" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="22" height="22" fill="none">
            <rect x="2" y="2" width="28" height="28" rx="9" fill="url(#panhubBrandGrad)" />
            <path
              d="M9.8 19.6c0-2.1 1.6-3.7 3.7-3.8.7-2.2 2.7-3.8 5.1-3.8 3 0 5.4 2.4 5.4 5.4 0 .2 0 .4-.1.6 1.2.5 2 1.6 2 3 0 1.8-1.4 3.2-3.2 3.2H12.9c-1.8 0-3.1-1.3-3.1-3.1v-1.5Z"
              fill="#fff"
              fill-opacity=".95"
            />
            <defs>
              <linearGradient id="panhubBrandGrad" x1="2" y1="2" x2="30" y2="30" gradientUnits="userSpaceOnUse">
                <stop stop-color="#3b82f6" />
                <stop offset="1" stop-color="#1d4ed8" />
              </linearGradient>
            </defs>
          </svg>
        </div>
        <transition name="fade">
          <div v-if="!isCollapse" class="brand-text">
            <span class="brand-title">PanHub</span>
            <span class="brand-sub">百度网盘 · 工作台</span>
          </div>
        </transition>
      </router-link>

      <!-- 网盘切换器 -->
      <div class="provider-switcher" :class="{ compact: isCollapse }">
        <template v-if="!isCollapse">
          <button type="button" class="provider-tab is-active" aria-current="page">
            <span class="provider-dot provider-dot--baidu" />
            <span>百度网盘</span>
          </button>
          <button type="button" class="provider-tab" @click="router.push('/quark/files')">
            <span class="provider-dot provider-dot--quark" />
            <span>夸克网盘</span>
          </button>
        </template>
        <el-tooltip v-else content="切换到夸克网盘" placement="right">
          <button type="button" class="provider-compact-btn" @click="router.push('/quark/files')">
            <el-icon :size="16"><Switch /></el-icon>
          </button>
        </el-tooltip>
      </div>

      <div class="sidebar-scroll">
        <el-menu
            :default-active="activeMenu"
            :collapse="isCollapse"
            :collapse-transition="false"
            class="sidebar-menu"
            router
        >
          <el-menu-item-group title="文件空间">
            <el-menu-item index="/files">
              <el-icon><FolderOpened /></el-icon>
              <template #title>网盘管理</template>
            </el-menu-item>

            <el-menu-item index="/local">
              <el-icon><Folder /></el-icon>
              <template #title>本地文件</template>
            </el-menu-item>
          </el-menu-item-group>

          <el-menu-item-group title="传输任务">
            <el-menu-item index="/downloads">
              <el-icon><Download /></el-icon>
              <span v-if="isCollapse && downloadIndicator" class="menu-icon-badge" :class="{ 'has-failed': downloadIndicator.failed > 0 }">
                {{ formatBadge(downloadIndicator.remaining) }}
              </span>
              <template #title>
                <span class="menu-item-label">下载管理</span>
                <MenuTransferProgress v-if="!isCollapse" :indicator="downloadIndicator" mode="sidebar" />
              </template>
            </el-menu-item>

            <el-menu-item index="/uploads">
              <el-icon><Upload /></el-icon>
              <span v-if="isCollapse && uploadIndicator" class="menu-icon-badge" :class="{ 'has-failed': uploadIndicator.failed > 0 }">
                {{ formatBadge(uploadIndicator.remaining) }}
              </span>
              <template #title>
                <span class="menu-item-label">上传管理</span>
                <MenuTransferProgress v-if="!isCollapse" :indicator="uploadIndicator" mode="sidebar" />
              </template>
            </el-menu-item>

            <el-menu-item index="/transfers">
              <el-icon><Switch /></el-icon>
              <template #title>转存管理</template>
            </el-menu-item>

            <el-menu-item index="/cloud-dl">
              <el-icon><Link /></el-icon>
              <template #title>离线下载</template>
            </el-menu-item>
          </el-menu-item-group>

          <el-menu-item-group title="自动化与分享">
            <el-menu-item index="/autobackup">
              <el-icon><Refresh /></el-icon>
              <template #title>自动备份</template>
            </el-menu-item>

            <el-menu-item index="/share-sync">
              <el-icon><Connection /></el-icon>
              <template #title>分享同步</template>
            </el-menu-item>

            <el-menu-item index="/shares">
              <el-icon><Share /></el-icon>
              <template #title>分享管理</template>
            </el-menu-item>
          </el-menu-item-group>

          <el-menu-item-group title="偏好与配置">
            <el-menu-item index="/settings">
              <el-icon><Setting /></el-icon>
              <template #title>系统设置</template>
            </el-menu-item>
          </el-menu-item-group>
        </el-menu>
      </div>

      <div class="sidebar-footer">
        <button
            type="button"
            class="collapse-btn"
            :title="isCollapse ? '展开侧边栏' : '收起侧边栏'"
            @click="toggleCollapse"
        >
          <el-icon :size="16">
            <Expand v-if="isCollapse" />
            <Fold v-else />
          </el-icon>
          <span v-if="!isCollapse">收起导航</span>
        </button>
      </div>
    </el-aside>

    <!-- 移动端抽屉导航 -->
    <el-drawer
        v-model="drawerVisible"
        :with-header="false"
        direction="ltr"
        size="264px"
        class="mobile-drawer"
        :z-index="2000"
    >
      <div class="drawer-content">
        <div class="drawer-brand">
          <div class="brand-mark" aria-hidden="true">
            <svg viewBox="0 0 32 32" width="22" height="22" fill="none">
              <rect x="2" y="2" width="28" height="28" rx="9" fill="url(#panhubDrawerGrad)" />
              <path
                d="M9.8 19.6c0-2.1 1.6-3.7 3.7-3.8.7-2.2 2.7-3.8 5.1-3.8 3 0 5.4 2.4 5.4 5.4 0 .2 0 .4-.1.6 1.2.5 2 1.6 2 3 0 1.8-1.4 3.2-3.2 3.2H12.9c-1.8 0-3.1-1.3-3.1-3.1v-1.5Z"
                fill="#fff"
                fill-opacity=".95"
              />
              <defs>
                <linearGradient id="panhubDrawerGrad" x1="2" y1="2" x2="30" y2="30" gradientUnits="userSpaceOnUse">
                  <stop stop-color="#3b82f6" />
                  <stop offset="1" stop-color="#1d4ed8" />
                </linearGradient>
              </defs>
            </svg>
          </div>
          <div class="brand-text">
            <span class="brand-title">PanHub</span>
            <span class="brand-sub">百度网盘 · 工作台</span>
          </div>
        </div>

        <div class="provider-switcher">
          <button type="button" class="provider-tab is-active">
            <span class="provider-dot provider-dot--baidu" />
            <span>百度网盘</span>
          </button>
          <button type="button" class="provider-tab" @click="drawerVisible = false; router.push('/quark/files')">
            <span class="provider-dot provider-dot--quark" />
            <span>夸克网盘</span>
          </button>
        </div>

        <div class="drawer-scroll">
          <el-menu
              :default-active="activeMenu"
              :collapse-transition="false"
              class="drawer-menu"
              router
              @select="handleMenuSelect"
          >
            <el-menu-item-group title="文件空间">
              <el-menu-item index="/files">
                <el-icon><FolderOpened /></el-icon>
                <span>网盘管理</span>
              </el-menu-item>

              <el-menu-item index="/local">
                <el-icon><Folder /></el-icon>
                <span>本地文件</span>
              </el-menu-item>
            </el-menu-item-group>

            <el-menu-item-group title="传输任务">
              <el-menu-item index="/downloads">
                <el-icon><Download /></el-icon>
                <span>下载管理</span>
                <MenuTransferProgress :indicator="downloadIndicator" mode="drawer" />
              </el-menu-item>

              <el-menu-item index="/uploads">
                <el-icon><Upload /></el-icon>
                <span>上传管理</span>
                <MenuTransferProgress :indicator="uploadIndicator" mode="drawer" />
              </el-menu-item>

              <el-menu-item index="/transfers">
                <el-icon><Switch /></el-icon>
                <span>转存管理</span>
              </el-menu-item>

              <el-menu-item index="/cloud-dl">
                <el-icon><Link /></el-icon>
                <span>离线下载</span>
              </el-menu-item>
            </el-menu-item-group>

            <el-menu-item-group title="自动化与分享">
              <el-menu-item index="/autobackup">
                <el-icon><Refresh /></el-icon>
                <span>自动备份</span>
              </el-menu-item>

              <el-menu-item index="/share-sync">
                <el-icon><Connection /></el-icon>
                <span>分享同步</span>
              </el-menu-item>

              <el-menu-item index="/shares">
                <el-icon><Share /></el-icon>
                <span>分享管理</span>
              </el-menu-item>
            </el-menu-item-group>

            <el-menu-item-group title="偏好与配置">
              <el-menu-item index="/settings">
                <el-icon><Setting /></el-icon>
                <span>系统设置</span>
              </el-menu-item>
            </el-menu-item-group>
          </el-menu>
        </div>

        <!-- 抽屉底部用户信息 -->
        <div class="drawer-footer">
          <div class="drawer-user" @click="handleUserClick">
            <VipAvatar
                :size="36"
                :src="userAvatar"
                :vip-type="authStore.activeAccount?.vip_type"
                :vip-level="authStore.activeAccount?.vip_level"
            />
            <div class="drawer-user-meta">
              <span class="drawer-username">{{ username }}</span>
              <span class="drawer-user-hint">点击查看账号详情</span>
            </div>
          </div>
          <div class="drawer-logout-buttons">
            <el-button type="danger" plain size="small" @click="handleDrawerLogout">
              <el-icon><SwitchButton /></el-icon>
              退出百度
            </el-button>
            <el-button v-if="webAuthStore.isAuthEnabled" type="warning" plain size="small" @click="handleDrawerWebLogout">
              <el-icon><Lock /></el-icon>
              退出Web
            </el-button>
          </div>
        </div>
      </div>
    </el-drawer>

    <!-- 主内容区 -->
    <el-container class="main-container">
      <!-- 顶部栏 -->
      <el-header height="64px" class="top-header">
        <div class="header-left">
          <!-- 移动端菜单按钮 -->
          <el-button
              v-if="isMobile"
              :icon="Menu"
              circle
              class="mobile-menu-btn"
              @click="drawerVisible = true"
          />
          <div class="header-title-group">
            <h1>{{ pageTitle }}</h1>
            <span v-if="!isMobile && pageSubtitle" class="header-subtitle">{{ pageSubtitle }}</span>
          </div>
        </div>

        <div class="header-right">
          <!-- 多账号横向快捷切换条（系统设置 → 界面偏好 开启；移动端空间不足不显示） -->
          <AccountQuickBar v-if="showAccountQuickBar" class="account-quick-bar-slot" />
          <!--
            多账号切换器。
            单一 dropdown 同时承担：账号切换 / 添加账号 / 账号管理 + 个人信息 / 退出百度账号 / 退出 Web 认证。
            避免两个相同头像+名称的 dropdown 并列起来在视觉上重复。
          -->
          <AccountSwitcher
              class="account-switcher-slot"
              :show-web-logout="webAuthStore.isAuthEnabled"
              @profile="profileDialogVisible = true"
              @logout="handleLogout"
              @web-logout="handleWebLogout"
          />
        </div>
      </el-header>

      <!-- 内容区 -->
      <el-main class="main-content" :class="{ 'has-tabbar': isMobile }">
        <router-view v-slot="{ Component }">
          <transition name="fade-slide" mode="out-in" @after-enter="handleViewEntered">
            <component :is="Component" />
          </transition>
        </router-view>
      </el-main>
    </el-container>

    <!-- 移动端底部导航栏 -->
    <div v-if="isMobile" class="mobile-tabbar">
      <div
          v-for="item in tabbarItems"
          :key="item.path"
          class="tabbar-item"
          :class="{ active: activeMenu === item.path }"
          @click="navigateTo(item.path)"
      >
        <span class="tabbar-icon">
          <el-icon :size="20">
            <component :is="item.icon" />
          </el-icon>
          <span
              v-if="tabbarIndicator(item.path)"
              class="tabbar-badge tabular-nums"
              :class="{ 'has-failed': tabbarIndicator(item.path)!.failed > 0 }"
          >
            {{ formatBadge(tabbarIndicator(item.path)!.remaining) }}
          </span>
        </span>
        <span class="tabbar-label">{{ item.label }}</span>
      </div>
    </div>

    <!-- 个人信息弹窗 -->
    <UserProfileDialog v-model="profileDialogVisible" />
  </el-container>
</template>

<script setup lang="ts">
import { ref, computed, watch, markRaw, onMounted, onUnmounted } from 'vue'
import { storeToRefs } from 'pinia'
import { useRoute, useRouter } from 'vue-router'
import { ElMessageBox, ElMessage } from 'element-plus'
import { useAuthStore } from '@/stores/auth'
import { useWebAuthStore } from '@/stores/webAuth'
import { useIsMobile } from '@/utils/responsive'
import UserProfileDialog from '@/components/UserProfileDialog.vue'
import AccountSwitcher from '@/components/AccountSwitcher.vue'
import AccountQuickBar from '@/components/AccountQuickBar.vue'
import MenuTransferProgress from '@/components/MenuTransferProgress.vue'
import VipAvatar from '@/components/VipAvatar.vue'
import { useTaskSummaryStore, type TransferIndicator } from '@/stores/taskSummary'
import { useUiPrefsStore } from '@/stores/uiPrefs'
import {
  FolderOpened,
  Folder,
  Files,
  Download,
  Upload,
  Setting,
  SwitchButton,
  Expand,
  Fold,
  Share,
  Menu,
  Refresh,
  Lock,
  Link,
  Connection,
  Switch,
} from '@element-plus/icons-vue'

const route = useRoute()
const router = useRouter()
const authStore = useAuthStore()
const webAuthStore = useWebAuthStore()
const taskSummaryStore = useTaskSummaryStore()
const { downloadIndicator, uploadIndicator } = storeToRefs(taskSummaryStore)

const uiPrefsStore = useUiPrefsStore()

// 菜单上的上传/下载进度：布局挂载期间持续轮询
onMounted(() => taskSummaryStore.start())
// 界面偏好（快捷切换条、网盘目录记忆等）依赖后端配置
onMounted(() => uiPrefsStore.ensureLoaded())
onUnmounted(() => taskSummaryStore.stop())

function tabbarIndicator(path: string): TransferIndicator | null {
  if (path === '/downloads') return downloadIndicator.value
  if (path === '/uploads') return uploadIndicator.value
  return null
}

function formatBadge(n: number): string {
  return n > 99 ? '99+' : String(n)
}

// 响应式检测
const isMobile = useIsMobile()

const showAccountQuickBar = computed(
    () => uiPrefsStore.accountQuickBar && !isMobile.value && authStore.hasMultipleAccounts,
)

// 状态
const isCollapse = ref(false)
const drawerVisible = ref(false)
const profileDialogVisible = ref(false)

// 底部导航栏配置
const tabbarItems = [
  { path: '/files', label: '文件', icon: markRaw(Files) },
  { path: '/downloads', label: '下载', icon: markRaw(Download) },
  { path: '/uploads', label: '上传', icon: markRaw(Upload) },
  { path: '/autobackup', label: '备份', icon: markRaw(Refresh) },
  { path: '/settings', label: '设置', icon: markRaw(Setting) },
]

// 计算属性
const activeMenu = computed(() => route.path)
const username = computed(() => authStore.username || '未登录')
const userAvatar = computed(() => authStore.avatar)

const pageTitle = computed(() => {
  const titles: Record<string, string> = {
    '/files': '网盘管理',
    '/local': '本地文件',
    '/downloads': '下载管理',
    '/uploads': '上传管理',
    '/transfers': '转存管理',
    '/share-sync': '分享同步',
    '/autobackup': '自动备份',
    '/cloud-dl': '离线下载',
    '/shares': '分享管理',
    '/settings': '系统设置',
  }
  return titles[route.path] || '百度网盘'
})

const pageSubtitle = computed(() => {
  const subtitles: Record<string, string> = {
    '/files': '浏览云端目录、极速上传下载与跨账号调度',
    '/local': '管理本地下载目录与已同步文件',
    '/downloads': '多线程分片高速下载、断点续传与实时进度监控',
    '/uploads': '支持秒传校验、端到端加密与批量上传调度',
    '/transfers': '解析外部资源分享链接并快速转存或直下',
    '/share-sync': '定时追踪分享链接更新并自动同步至目标目录',
    '/autobackup': '本地与云端双向守护、文件监听与定时增量备份',
    '/cloud-dl': '提交磁力/种子/直链任务至云端高速离线拉取',
    '/shares': '查看已创建的云端分享链接、提取码与访问统计',
    '/settings': '多账号配额、传输引擎、安全认证与界面偏好配置',
  }
  return subtitles[route.path] || ''
})

// 切换侧边栏折叠状态
function toggleCollapse() {
  isCollapse.value = !isCollapse.value
}

// 底部导航栏点击
function navigateTo(path: string) {
  router.push(path)
}

// 抽屉菜单选择（关闭抽屉）
function handleMenuSelect() {
  drawerVisible.value = false
}

// 抽屉用户点击
function handleUserClick() {
  profileDialogVisible.value = true
}

// 抽屉退出百度账号
async function handleDrawerLogout() {
  drawerVisible.value = false
  await handleLogout()
}

// 抽屉退出 Web 认证
async function handleDrawerWebLogout() {
  drawerVisible.value = false
  await handleWebLogout()
}

// 抽屉退出登录
async function handleLogout() {
  try {
    await ElMessageBox.confirm('确定要退出当前账号吗？', '退出确认', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      type: 'warning',
    })
    drawerVisible.value = false
    await authStore.logout()
    ElMessage.success('已退出当前账号')
    router.push('/login')
  } catch (error) {
    if (error !== 'cancel') {
      console.error('退出登录失败:', error)
    }
  }
}

// Web 认证登出
async function handleWebLogout() {
  try {
    await ElMessageBox.confirm('确定要退出 Web 认证吗？退出后需要重新登录才能访问。', '退出确认', {
      confirmButtonText: '确定',
      cancelButtonText: '取消',
      type: 'warning',
    })
    await webAuthStore.logout()
    ElMessage.success('已退出 Web 认证')
    router.push('/web-login')
  } catch (error) {
    if (error !== 'cancel') {
      console.error('退出 Web 认证失败:', error)
    }
  }
}

// 路由切换进入动画结束后，触发一次 resize，让 el-table 等基于尺寸的组件重新布局。
// 视图在 <transition> 进行中挂载会量到中间态尺寸，导致表格留白；动画收尾补一次重算修正。
function handleViewEntered() {
  window.dispatchEvent(new Event('resize'))
}

// 监听路由变化，移动端自动关闭抽屉
watch(
    () => route.path,
    () => {
      if (isMobile.value) {
        drawerVisible.value = false
      }
    }
)
</script>

<style scoped lang="scss">
.main-layout {
  width: 100%;
  height: 100vh;
  // 移动浏览器地址栏/工具栏会占用部分 100vh，支持时改用动态视口高度
  height: 100dvh;
  display: flex;
  flex-direction: row;
  background: var(--app-bg);

  &.is-mobile {
    flex-direction: column;
  }
}

.main-container {
  flex: 1;
  display: flex;
  flex-direction: column;
  min-width: 0;
  // 纵向 flex 子项默认 min-height:auto，会被内容撑高；置 0 才能被约束在视口内
  min-height: 0;
  background: var(--app-bg);
}

// =====================
// 现代浅色侧边栏
// =====================
.sidebar {
  display: flex;
  flex-direction: column;
  background: var(--app-surface);
  border-right: 1px solid var(--app-border);
  transition: width 0.24s cubic-bezier(0.22, 1, 0.36, 1);
  overflow: hidden;
  flex-shrink: 0;
  padding: 14px 12px 12px;

  &.is-collapsed {
    padding: 14px 8px 12px;

    .sidebar-brand {
      justify-content: center;
      padding: 4px 0 12px;
    }
  }
}

.sidebar-brand,
.drawer-brand {
  display: flex;
  align-items: center;
  gap: 11px;
  padding: 4px 8px 14px;
  cursor: pointer;
  user-select: none;
  flex-shrink: 0;
}

.sidebar-brand {
  color: inherit;
  text-decoration: none;
  border-radius: 10px;
  outline: none;

  &:focus-visible {
    box-shadow: 0 0 0 3px var(--app-primary-ring);
  }
}

.brand-mark {
  width: 36px;
  height: 36px;
  border-radius: 10px;
  background: var(--app-primary-soft);
  display: flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  box-shadow: 0 2px 6px rgba(37, 99, 235, 0.14);
}

.brand-text {
  display: flex;
  flex-direction: column;
  min-width: 0;
}

.brand-title {
  font-size: 16px;
  font-weight: 700;
  color: var(--app-text);
  letter-spacing: -0.02em;
  line-height: 1.2;
}

.brand-sub {
  font-size: 11px;
  color: var(--app-text-muted);
  margin-top: 2px;
  white-space: nowrap;
}

// 网盘切换器（百度 / 夸克）
.provider-switcher {
  display: grid;
  grid-template-columns: 1fr 1fr;
  gap: 4px;
  padding: 4px;
  margin-bottom: 12px;
  border-radius: 10px;
  background: var(--app-surface-subtle);
  border: 1px solid var(--app-border-light);
  flex-shrink: 0;

  &.compact {
    display: flex;
    justify-content: center;
    padding: 4px;
  }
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
  color: var(--app-text-secondary);
  font-size: 12.5px;
  font-weight: 500;
  cursor: pointer;
  transition: background-color 0.15s ease, color 0.15s ease, box-shadow 0.15s ease;
  white-space: nowrap;

  &:hover:not(.is-active) {
    color: var(--app-text);
    background: rgba(255, 255, 255, 0.55);
  }

  &.is-active {
    background: var(--app-surface);
    color: var(--app-primary);
    font-weight: 600;
    box-shadow: 0 1px 3px rgba(15, 23, 42, 0.08);
  }
}

.provider-dot {
  width: 6px;
  height: 6px;
  border-radius: 50%;
  flex-shrink: 0;

  &--baidu {
    background: #2563eb;
  }

  &--quark {
    background: #7c3aed;
  }
}

.provider-compact-btn {
  width: 38px;
  height: 30px;
  border: none;
  border-radius: 7px;
  background: var(--app-surface);
  color: var(--app-primary);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  cursor: pointer;
  box-shadow: 0 1px 2px rgba(15, 23, 42, 0.06);
  transition: background-color 0.15s ease, transform 0.15s ease;

  &:hover {
    background: var(--app-primary-soft);
  }
}

.sidebar-scroll,
.drawer-scroll {
  flex: 1;
  min-height: 0;
  overflow-y: auto;
  overflow-x: hidden;
  padding-right: 2px;
}

.sidebar-menu,
.drawer-menu {
  border-right: none !important;
  background: transparent !important;

  // 分组标题：Element Plus 用高权重选择器按层级计算 padding-left，这里需要 !important 覆盖
  :deep(.el-menu-item-group__title) {
    padding: 12px 12px 5px !important;
    font-size: 11px;
    font-weight: 600;
    line-height: normal;
    letter-spacing: 0.04em;
    color: var(--app-text-muted);
    user-select: none;
  }

  :deep(.el-menu-item-group:first-child .el-menu-item-group__title) {
    padding-top: 2px !important;
  }

  :deep(.el-menu-item) {
    position: relative;
    height: 40px;
    line-height: 40px;
    margin-bottom: 2px;
    padding: 0 12px !important;
    border-radius: 9px;
    color: var(--app-text-secondary);
    font-size: 13.5px;
    font-weight: 500;
    transition: background-color 0.15s ease, color 0.15s ease;

    .el-icon {
      font-size: 17px;
      margin-right: 10px;
      color: var(--app-text-muted);
      transition: color 0.15s ease;
    }

    &:hover {
      background-color: var(--app-surface-muted) !important;
      color: var(--app-text);

      .el-icon {
        color: var(--app-text-secondary);
      }
    }

    &.is-active {
      background-color: var(--app-primary-soft) !important;
      color: var(--app-primary) !important;
      font-weight: 600;

      .el-icon {
        color: var(--app-primary);
      }

      &::before {
        content: '';
        position: absolute;
        left: 0;
        top: 9px;
        bottom: 9px;
        width: 3px;
        border-radius: 0 3px 3px 0;
        background: var(--app-primary);
      }
    }
  }
}

// 折叠态：Element Plus 把 .el-menu--collapse 固定为 64px，而折叠侧栏内容区只有约 50px，
// 会被 overflow 裁掉右侧（图标偏移、角标被截断）。这里让菜单跟随容器宽度，
// 并把绝对定位的 tooltip 触发层的左右内边距去掉，使图标真正居中。
.sidebar.is-collapsed .sidebar-menu {
  width: 100%;

  :deep(.el-menu-item-group__title) {
    display: none;
  }

  // 折叠后没有分组标题，用细分隔线保留分组感
  :deep(.el-menu-item-group + .el-menu-item-group) {
    margin-top: 6px;
    padding-top: 6px;
    border-top: 1px solid var(--app-border-light);
  }

  :deep(.el-menu-item) {
    padding: 0 !important;
    justify-content: center;

    .el-menu-tooltip__trigger {
      padding: 0;
      justify-content: center;
    }

    .el-icon {
      margin-right: 0;
    }

    &.is-active::before {
      display: none;
    }
  }
}

.menu-item-label {
  flex: 1;
  min-width: 0;
  overflow: hidden;
  text-overflow: ellipsis;
}

.sidebar-footer {
  margin-top: 10px;
  padding-top: 10px;
  border-top: 1px solid var(--app-border-light);
  flex-shrink: 0;
}

.collapse-btn {
  width: 100%;
  height: 36px;
  border: 1px solid transparent;
  border-radius: 9px;
  background: transparent;
  color: var(--app-text-secondary);
  font-size: 13px;
  font-weight: 500;
  display: inline-flex;
  align-items: center;
  justify-content: center;
  gap: 8px;
  cursor: pointer;
  transition: background-color 0.15s ease, color 0.15s ease, border-color 0.15s ease;

  &:hover {
    background: var(--app-surface-muted);
    border-color: var(--app-border-light);
    color: var(--app-text);
  }
}

// =====================
// 毛玻璃顶栏
// =====================
.top-header {
  display: flex;
  justify-content: space-between;
  align-items: center;
  background: rgba(255, 255, 255, 0.88);
  backdrop-filter: blur(12px);
  -webkit-backdrop-filter: blur(12px);
  border-bottom: 1px solid var(--app-border);
  padding: 0 24px;
  flex-shrink: 0;
  z-index: 10;

  .header-left {
    display: flex;
    align-items: center;
    gap: 12px;
    min-width: 0;

    .mobile-menu-btn {
      flex-shrink: 0;
    }
  }

  .header-title-group {
    display: flex;
    align-items: baseline;
    gap: 12px;
    min-width: 0;

    h1 {
      margin: 0;
      font-size: 18px;
      font-weight: 700;
      color: var(--app-text);
      letter-spacing: -0.015em;
      white-space: nowrap;
    }

    .header-subtitle {
      font-size: 12.5px;
      color: var(--app-text-muted);
      white-space: nowrap;
      overflow: hidden;
      text-overflow: ellipsis;
    }
  }

  .header-right {
    display: flex;
    align-items: center;
    justify-content: flex-end;
    gap: 12px;
    min-width: 0;
    margin-left: 16px;
    flex-shrink: 0;

    .account-quick-bar-slot {
      flex: 0 1 auto;
    }

    .account-switcher-slot {
      // AccountSwitcher 自管理触发器样式；这里仅控制布局间距
      flex: 0 0 auto;
    }
  }
}

.main-content {
  padding: 0;
  background: var(--app-bg);
  overflow: hidden;
  flex: 1;
  // 同上：允许内容区收缩到可用高度，由各页面在内部滚动
  min-height: 0;

  &.has-tabbar {
    padding-bottom: 0;
  }
}

// =====================
// 移动端抽屉导航样式
// =====================
.drawer-content {
  display: flex;
  flex-direction: column;
  height: 100%;
  background: var(--app-surface);
  padding: 14px 12px 0;

  .drawer-menu {
    :deep(.el-menu-item) {
      height: 44px;
      line-height: 44px;
      font-size: 14.5px;
    }
  }

  .drawer-footer {
    margin: 10px -12px 0;
    padding: 14px 16px;
    border-top: 1px solid var(--app-border);
    background: var(--app-surface-muted);
    display: flex;
    flex-direction: column;
    gap: 12px;

    .drawer-user {
      display: flex;
      align-items: center;
      gap: 10px;
      cursor: pointer;

      .drawer-user-meta {
        display: flex;
        flex-direction: column;
        min-width: 0;
      }

      .drawer-username {
        color: var(--app-text);
        font-size: 14px;
        font-weight: 600;
        white-space: nowrap;
        overflow: hidden;
        text-overflow: ellipsis;
      }

      .drawer-user-hint {
        color: var(--app-text-muted);
        font-size: 11.5px;
      }
    }

    .drawer-logout-buttons {
      display: flex;
      gap: 8px;

      .el-button {
        flex: 1;
        margin-left: 0;
      }
    }
  }
}

:global(.mobile-drawer) {
  .el-drawer__body {
    padding: 0 !important;
  }
}

// =====================
// 移动端底部导航栏样式
// =====================
.mobile-tabbar {
  display: flex;
  justify-content: space-around;
  align-items: center;
  height: 58px;
  background: rgba(255, 255, 255, 0.94);
  backdrop-filter: blur(12px);
  -webkit-backdrop-filter: blur(12px);
  border-top: 1px solid var(--app-border);
  position: fixed;
  bottom: 0;
  left: 0;
  right: 0;
  z-index: 1000;
  // iOS 安全区域适配
  padding-bottom: env(safe-area-inset-bottom, 0px);

  .tabbar-item {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    flex: 1;
    height: 100%;
    padding: 6px 0;
    color: var(--app-text-muted);
    cursor: pointer;
    transition: color 0.16s ease;
    // 最小触摸区域 44x44
    min-width: 44px;
    min-height: 44px;

    &.active {
      color: var(--app-primary);

      .tabbar-label {
        font-weight: 600;
      }
    }

    .tabbar-label {
      font-size: 11px;
      margin-top: 3px;
    }

    .tabbar-icon {
      position: relative;
      display: inline-flex;
    }
  }
}

// 上传/下载未完成数角标
.menu-icon-badge,
.tabbar-badge {
  position: absolute;
  min-width: 16px;
  height: 16px;
  padding: 0 4px;
  border-radius: 999px;
  background: var(--app-primary);
  color: #ffffff;
  font-size: 10px;
  font-weight: 600;
  line-height: 16px;
  text-align: center;
  font-variant-numeric: tabular-nums;
  box-sizing: border-box;
  pointer-events: none;

  &.has-failed {
    background: var(--app-danger);
  }
}

.menu-icon-badge {
  // 以图标中心为基准挂在右上角，不依赖菜单项宽度
  top: 4px;
  left: calc(50% + 3px);
  box-shadow: 0 0 0 2px var(--app-surface);
}

.tabbar-badge {
  top: -5px;
  left: 14px;
  box-shadow: 0 0 0 1.5px #ffffff;
}

// 移动端内容区高度：视口 - 顶部栏 56px - fixed 底部导航栏 58px - 安全区
// 注意：env() 的回退值必须带单位（0px）。写成 env(..., 0) 时 calc(长度 - 数字) 在计算值阶段无效，
// 整条 height 声明失效退回 auto，内容区会被内容撑高、被外层 overflow:hidden 裁掉而无法滚动。
.is-mobile {
  .top-header {
    height: 56px !important;
  }

  .main-content {
    flex: none;
    height: calc(100vh - 56px - 58px - env(safe-area-inset-bottom, 0px));
    height: calc(100dvh - 56px - 58px - env(safe-area-inset-bottom, 0px));
  }
}

// =====================
// 过渡动画
// =====================
.fade-enter-active,
.fade-leave-active {
  transition: opacity 0.16s ease;
}

.fade-enter-from,
.fade-leave-to {
  opacity: 0;
}

.fade-slide-enter-active,
.fade-slide-leave-active {
  transition: opacity 0.16s ease, transform 0.16s ease;
}

.fade-slide-enter-from {
  opacity: 0;
  transform: translateY(4px);
}

.fade-slide-leave-to {
  opacity: 0;
  transform: translateY(-4px);
}

@media (max-width: 1024px) {
  .top-header .header-title-group .header-subtitle {
    display: none;
  }
}

@media (max-width: 767px) {
  .top-header {
    padding: 0 14px;

    .header-title-group h1 {
      font-size: 16px;
    }
  }
}
</style>
