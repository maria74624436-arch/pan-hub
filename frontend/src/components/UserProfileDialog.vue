<template>
  <el-dialog
      v-model="visible"
      title="个人信息"
      width="400px"
      :close-on-click-modal="true"
      @close="handleClose"
  >
    <div v-loading="loading" class="profile-content">
      <el-alert
          v-if="loadError"
          :title="loadError"
          type="warning"
          :closable="false"
          show-icon
          class="profile-alert"
      />

      <!-- 头像和基本信息 -->
      <div class="profile-header">
        <VipAvatar
            :size="80"
            :src="profile?.avatar_url"
            :vip-type="profile?.vip_type"
            :vip-level="vipLevel"
        >
          <el-icon :size="40"><User /></el-icon>
        </VipAvatar>
        <div class="profile-name">
          <h3>{{ profile?.nickname || profile?.username || '未知用户' }}</h3>
          <el-tag v-if="vipLabel" :type="vipTagType" size="small">
            {{ vipLabel }}
          </el-tag>
        </div>
      </div>

      <!-- 详细信息 -->
      <el-descriptions :column="1" border class="profile-details">
        <el-descriptions-item label="用户名">
          {{ profile?.username || '-' }}
        </el-descriptions-item>
        <el-descriptions-item label="UID">
          {{ profile?.uid || '-' }}
        </el-descriptions-item>
        <el-descriptions-item label="手机号">
          {{ profile?.phone || '-' }}
        </el-descriptions-item>
        <el-descriptions-item label="登录时间">
          {{ loginTimeFormatted }}
        </el-descriptions-item>
      </el-descriptions>

      <!-- 存储空间 -->
      <div v-if="profile?.total_space" class="storage-section">
        <div class="storage-header">
          <span>存储空间</span>
          <span class="storage-text">{{ usedSpaceFormatted }} / {{ totalSpaceFormatted }}</span>
        </div>
        <el-progress
            :percentage="storagePercentage"
            :color="storageColor"
            :stroke-width="10"
        />
      </div>
    </div>

    <template #footer>
      <el-button @click="handleClose">关闭</el-button>
    </template>
  </el-dialog>
</template>

<script setup lang="ts">
import { computed, ref, watch } from 'vue'
import { useAuthStore } from '@/stores/auth'
import VipAvatar from '@/components/VipAvatar.vue'
import { User } from '@element-plus/icons-vue'
import type { UserAuth } from '@/api/auth'

const props = defineProps<{
  modelValue: boolean
}>()

const emit = defineEmits<{
  'update:modelValue': [value: boolean]
}>()

const visible = computed({
  get: () => props.modelValue,
  set: (val) => emit('update:modelValue', val)
})

const authStore = useAuthStore()
const loading = ref(false)
const loadError = ref('')

/**
 * 展示的账号信息。
 *
 * `authStore.user` 是多账号之前的兼容字段：只在本次会话登录时赋值，刷新页面后为 null，
 * 切换账号后也不会更新。因此每次打开弹窗都向后端 /auth/user 拉取当前活跃账号，
 * 且只有 uid 与 activeUid 一致时才使用它；请求返回前（或失败时）用账号列表里的摘要兜底。
 */
const profile = computed<Partial<UserAuth> | null>(() => {
  const fetched = authStore.user
  if (fetched && fetched.uid === authStore.activeUid) return fetched
  const summary = authStore.activeAccount
  if (!summary) return null
  return {
    uid: summary.uid,
    username: summary.username,
    nickname: summary.nickname ?? undefined,
    avatar_url: summary.avatar_url ?? undefined,
    vip_type: summary.vip_type ?? undefined,
    vip_level: summary.vip_level ?? undefined,
  }
})

async function refreshProfile() {
  loading.value = true
  loadError.value = ''
  try {
    await authStore.fetchUserInfo()
  } catch (error) {
    const message = error instanceof Error ? error.message : ''
    loadError.value = /expired|not logged in/i.test(message)
      ? '当前账号登录已失效，请重新登录该账号'
      : '获取最新账号信息失败，以下为账号列表中的缓存信息'
  } finally {
    loading.value = false
  }
}

watch(
  () => props.modelValue,
  (open) => {
    if (open) refreshProfile()
  },
  { immediate: true },
)

// 会员成长等级：/auth/user 已返回；旧后端不带时从账号摘要取
const vipLevel = computed(() =>
  profile.value?.vip_level
    ?? authStore.accounts.find((a) => a.uid === profile.value?.uid)?.vip_level
    ?? null
)

// VIP 标签
const vipLabel = computed(() => {
  switch (profile.value?.vip_type) {
    case 2: return '超级会员'
    case 1: return '普通会员'
    default: return ''
  }
})

const vipTagType = computed(() => {
  switch (profile.value?.vip_type) {
    case 2: return 'warning'
    case 1: return 'success'
    default: return 'info'
  }
})

// 登录时间格式化
const loginTimeFormatted = computed(() => {
  if (!profile.value?.login_time) return '-'
  const date = new Date(profile.value.login_time * 1000)
  return date.toLocaleString('zh-CN')
})

// 存储空间格式化
function formatBytes(bytes: number): string {
  if (bytes === 0) return '0 B'
  const k = 1024
  const sizes = ['B', 'KB', 'MB', 'GB', 'TB']
  const i = Math.floor(Math.log(bytes) / Math.log(k))
  return parseFloat((bytes / Math.pow(k, i)).toFixed(2)) + ' ' + sizes[i]
}

const usedSpaceFormatted = computed(() => {
  return formatBytes(profile.value?.used_space || 0)
})

const totalSpaceFormatted = computed(() => {
  return formatBytes(profile.value?.total_space || 0)
})

const storagePercentage = computed(() => {
  if (!profile.value?.total_space) return 0
  return Math.min(100, Math.max(0, Math.round((profile.value.used_space || 0) / profile.value.total_space * 100)))
})

const storageColor = computed(() => {
  const p = storagePercentage.value
  if (p >= 90) return '#ef4444'
  if (p >= 70) return '#f59e0b'
  return '#2563eb'
})

function handleClose() {
  visible.value = false
}
</script>

<style scoped lang="scss">
.profile-alert {
  margin-bottom: 16px;
}

.profile-content {
  padding: 0 4px;
}

.profile-header {
  display: flex;
  flex-direction: column;
  align-items: center;
  margin-bottom: 20px;

  .profile-name {
    margin-top: 12px;
    text-align: center;

    h3 {
      margin: 0 0 8px 0;
      font-size: 18px;
      font-weight: 700;
      color: var(--app-text);
    }
  }
}

.profile-details {
  margin-bottom: 18px;
}

.storage-section {
  background: var(--app-surface-muted);
  border: 1px solid var(--app-border-light);
  padding: 14px 16px;
  border-radius: 12px;

  .storage-header {
    display: flex;
    justify-content: space-between;
    margin-bottom: 10px;
    font-size: 13px;
    font-weight: 500;
    color: var(--app-text-secondary);

    .storage-text {
      color: var(--app-text-muted);
      font-variant-numeric: tabular-nums;
    }
  }
}
</style>
