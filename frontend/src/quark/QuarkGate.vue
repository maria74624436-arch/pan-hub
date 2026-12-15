<template>
  <div class="quark-app">
    <!-- 只有后端夸克模块就绪后才挂载布局：布局挂载时会拉账号、下载列表并建立 WS -->
    <QuarkLayout v-if="status?.state === 'ready'" />
    <div v-else class="quark-gate">
      <el-card class="quark-gate-card" shadow="never">
        <div class="gate-title">{{ title }}</div>
        <p class="gate-text">{{ description }}</p>
        <p v-if="status?.reason" class="gate-reason">原因：{{ status.reason }}</p>
        <div class="gate-actions">
          <el-button v-if="showRetry" type="primary" :loading="checking" @click="check">重新检查</el-button>
          <el-button @click="router.push('/files')">返回百度网盘</el-button>
        </div>
      </el-card>
    </div>
  </div>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref } from 'vue'
import { useRouter } from 'vue-router'
import QuarkLayout from './QuarkLayout.vue'
import { getQuarkStatus, type QuarkModuleStatus } from './api'

/** 初始化中的重查间隔 */
const POLL_INTERVAL_MS = 3000

const router = useRouter()
const status = ref<QuarkModuleStatus | null>(null)
const networkError = ref(false)
const checking = ref(false)
let timer: ReturnType<typeof setTimeout> | undefined
let disposed = false

const title = computed(() => {
  if (networkError.value) return '无法获取夸克模块状态'
  switch (status.value?.state) {
    case 'initializing': return '夸克模块正在启动'
    case 'disabled': return '夸克模块未启用'
    case 'failed': return '夸克模块启动失败'
    default: return '正在检查夸克模块状态'
  }
})

const description = computed(() => {
  if (networkError.value) return '请求后端失败，请检查网络或服务状态后重试。'
  switch (status.value?.state) {
    case 'initializing': return '正在核对并加载夸克账号和任务账本，完成后自动进入。'
    case 'disabled': return '服务端没有配置夸克网盘。百度网盘功能不受影响。'
    case 'failed': return '夸克数据未能加载，百度网盘功能不受影响。请管理员根据原因和服务日志处理后重启服务。'
    default: return ''
  }
})

const showRetry = computed(() => networkError.value || status.value?.state === 'disabled' || status.value?.state === 'failed')

async function check() {
  clearTimeout(timer)
  checking.value = true
  try {
    const next = await getQuarkStatus()
    if (disposed) return
    status.value = next
    networkError.value = false
    if (next.state === 'initializing') timer = setTimeout(check, POLL_INTERVAL_MS)
  } catch {
    if (disposed) return
    // 网络错误单独提示，不自动重试，避免后端不可用时刷请求
    networkError.value = true
  } finally {
    checking.value = false
  }
}

onMounted(check)
onUnmounted(() => {
  disposed = true
  clearTimeout(timer)
})
</script>

<style scoped>
.quark-gate {
  min-height: 100vh;
  display: flex;
  align-items: center;
  justify-content: center;
  padding: 24px;
  box-sizing: border-box;
}

.quark-gate-card {
  width: min(480px, 100%);
}

.gate-title {
  font-size: 18px;
  font-weight: 600;
  color: var(--q-text);
  margin-bottom: 8px;
}

.gate-text {
  color: var(--q-text-secondary);
  line-height: 1.6;
  margin: 0 0 8px;
}

.gate-reason {
  color: var(--q-danger);
  margin: 0 0 8px;
}

.gate-actions {
  display: flex;
  gap: 8px;
  flex-wrap: wrap;
  margin-top: 16px;
}
</style>
