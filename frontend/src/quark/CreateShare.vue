<template>
  <el-dialog
    class="quark-overlay"
    v-model="visible"
    title="创建分享链接"
    top="5vh"
    width="min(580px, 95vw)"
    :close-on-click-modal="!busy"
    :close-on-press-escape="!busy"
    :show-close="!busy"
    @closed="reset"
  >
    <template v-if="!operation">
      <div class="selection-summary">
        <span class="summary-badge tabular-nums">{{ files.length }} 项</span>
        <span class="summary-names">
          {{ files.slice(0, 3).map(f => f.file_name).join('、') }}{{ files.length > 3 ? '…' : '' }}
        </span>
      </div>

      <el-form label-position="top" @submit.prevent="submit">
        <el-form-item label="分享标题">
          <el-input v-model="title" maxlength="128" :disabled="busy || submitted" placeholder="输入分享名称" />
        </el-form-item>

        <el-form-item label="有效期">
          <el-select v-model="expiredType" :disabled="busy || submitted">
            <el-option v-for="option in expiries" :key="option.value" :value="option.value" :label="option.label" />
          </el-select>
        </el-form-item>

        <el-form-item label="访问方式">
          <el-radio-group v-model="protection" :disabled="busy || submitted">
            <el-radio value="random">随机提取码</el-radio>
            <el-radio value="custom">自定义提取码</el-radio>
            <el-radio value="public">公开链接</el-radio>
          </el-radio-group>
        </el-form-item>

        <el-form-item v-if="protection === 'custom'" label="提取码">
          <el-input
            v-model="passcode"
            maxlength="4"
            :disabled="busy || submitted"
            placeholder="4位字母或数字，区分大小写"
          />
        </el-form-item>
      </el-form>

      <p class="hint">提取码用于控制分享访问，不会修改原文件。公开链接无需提取码即可访问。</p>
    </template>

    <template v-else>
      <el-alert
        v-if="operation.state === 'pending'"
        title="夸克正在创建分享，请等待结果"
        type="info"
        :closable="false"
        show-icon
      />
      <el-alert
        v-if="operation.message"
        :title="operation.message"
        :type="operation.state === 'revoked' ? 'success' : 'warning'"
        :closable="false"
        show-icon
      />

      <div v-if="operation.result && operation.state === 'completed'" class="share-result">
        <div class="result-meta-card">
          <div class="result-title">{{ operation.result.title }}</div>
          <div class="result-pills">
            <el-tag size="small" type="info" effect="plain">
              有效期：{{ expiryLabel(operation.result.expired_type) }}<template v-if="operation.result.expired_type !== 1 && operation.result.expires_at"> · {{ new Date(operation.result.expires_at * 1000).toLocaleDateString('zh-CN') }} 到期</template>
            </el-tag>
            <el-tag size="small" :type="operation.result.passcode ? 'warning' : 'success'" effect="light">
              {{ operation.result.passcode ? `提取码：${operation.result.passcode}` : '公开链接 · 无需提取码' }}
            </el-tag>
          </div>
        </div>

        <el-input
          :model-value="operation.result.text"
          type="textarea"
          :rows="6"
          readonly
          aria-label="分享内容"
          class="share-textarea"
        />

        <div class="result-copy-row">
          <el-button type="primary" :disabled="busy" @click="copyShareContent">
            <el-icon><CopyDocument /></el-icon>
            <span>复制分享内容</span>
          </el-button>
          <span class="hint">后续也可在夸克 App 的分享记录中管理。</span>
        </div>
      </div>
    </template>

    <el-alert v-if="error" :title="error" type="error" :closable="false" class="error" />

    <template #footer>
      <el-button :disabled="busy" @click="visible = false">关闭</el-button>
      <el-button v-if="operation?.can_revoke" type="danger" plain :loading="revoking" :disabled="busy" @click="revoke">
        取消本次分享
      </el-button>
      <el-button
        v-if="operation?.state === 'pending' || operation?.state === 'command_failed'"
        type="primary"
        :loading="creating"
        :disabled="busy"
        @click="poll"
      >
        {{ operation?.state === 'command_failed' ? '重试生成口令' : '继续查询结果' }}
      </el-button>
      <el-button v-if="!operation" type="primary" :loading="creating" :disabled="busy || !files.length" @click="submit">
        {{ submitted ? '查询本次创建' : '创建分享' }}
      </el-button>
    </template>
  </el-dialog>
</template>

<script setup lang="ts">
import { computed, onUnmounted, ref, watch } from 'vue'
import { ElMessage, ElMessageBox } from 'element-plus'
import { CopyDocument } from '@element-plus/icons-vue'
import { copyText } from '@/utils/clipboard'
import {
  createShareLink,
  shareLinkStatus,
  revokeShareLink,
  type FileEntry,
  type ShareLinkRequest,
  type ShareLinkView,
} from './api'

const props = defineProps<{ files: FileEntry[] }>()
const visible = defineModel<boolean>({ required: true })

const title = ref('')
const expiredType = ref(4)
const protection = ref<ShareLinkRequest['protection']>('random')
const passcode = ref('')
const operation = ref<ShareLinkView | null>(null)
const creating = ref(false)
const revoking = ref(false)
const busy = computed(() => creating.value || revoking.value)
const error = ref('')
const submitted = ref(false)

let request: ShareLinkRequest | undefined
let disposed = false
let timer: ReturnType<typeof setTimeout> | undefined
let wake: (() => void) | undefined

const expiries = [
  { value: 2, label: '1天' },
  { value: 3, label: '7天' },
  { value: 4, label: '30天' },
  { value: 1, label: '永久有效' },
]

const expiryLabel = (value: number) => expiries.find(e => e.value === value)?.label || '未知'

function requestId() {
  const bytes = crypto.getRandomValues(new Uint8Array(16))
  bytes[6] = (bytes[6] & 15) | 64
  bytes[8] = (bytes[8] & 63) | 128
  const h = Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('')
  return `${h.slice(0, 8)}-${h.slice(8, 12)}-${h.slice(12, 16)}-${h.slice(16, 20)}-${h.slice(20)}`
}

function reset() {
  operation.value = null
  request = undefined
  submitted.value = false
  error.value = ''
  passcode.value = ''
  expiredType.value = 4
  protection.value = 'random'
}

watch(visible, value => {
  if (value) {
    reset()
    title.value = Array.from(
      (props.files[0]?.file_name || '') + (props.files.length > 1 ? `等${props.files.length}项` : ''),
    )
      .slice(0, 128)
      .join('')
  }
})

async function delay() {
  await new Promise<void>(resolve => {
    wake = resolve
    timer = setTimeout(resolve, 700)
  })
  wake = undefined
}

async function checkResult() {
  const end = Date.now() + 60000
  while (!disposed && operation.value?.state === 'pending' && Date.now() < end) {
    await delay()
    if (disposed) return
    operation.value = await shareLinkStatus(operation.value.id)
  }
  if (!disposed && operation.value?.state === 'pending') {
    error.value = '创建仍在处理中，可继续查询结果；请勿重复创建。'
  }
}

async function submit() {
  if (busy.value || !props.files.length) return
  if (!title.value.trim()) {
    error.value = '请输入分享标题'
    return
  }
  if (protection.value === 'custom' && !/^[A-Za-z0-9]{4}$/.test(passcode.value)) {
    error.value = '自定义提取码必须是4位字母或数字'
    return
  }
  creating.value = true
  error.value = ''
  try {
    // Reuse the exact request after an interrupted acknowledgement; never silently create twice.
    request ||= {
      request_id: requestId(),
      fids: props.files.map(f => f.remote_id),
      title: title.value.trim(),
      expired_type: expiredType.value,
      protection: protection.value,
      passcode: protection.value === 'custom' ? passcode.value : undefined,
    }
    submitted.value = true
    operation.value = await createShareLink(request)
    if (!disposed) await checkResult()
  } catch (e) {
    if (!disposed) {
      error.value = `${(e as Error).message}。创建结果未确认时请勿更换设置重新提交；可使用同一请求再次查询。`
    }
  } finally {
    creating.value = false
  }
}

async function poll() {
  if (busy.value) return
  creating.value = true
  error.value = ''
  try {
    if (operation.value?.state === 'command_failed') operation.value = await shareLinkStatus(operation.value.id)
    if (!disposed) await checkResult()
  } catch (e) {
    if (!disposed) error.value = (e as Error).message
  } finally {
    creating.value = false
  }
}

async function revoke() {
  if (busy.value || !operation.value?.can_revoke) return
  try {
    await ElMessageBox.confirm('取消本次分享后，其他人将无法通过该链接访问。原文件会保留。', '取消分享', {
      type: 'warning',
    })
  } catch {
    return
  }
  revoking.value = true
  error.value = ''
  try {
    operation.value = await revokeShareLink(operation.value.id)
  } catch (e) {
    if (!disposed) error.value = (e as Error).message
  } finally {
    revoking.value = false
  }
}

async function copyShareContent() {
  const text = operation.value?.result?.text
  if (!text || operation.value?.state !== 'completed') return
  // 线上为纯 HTTP，navigator.clipboard 不可用；copyText 会降级到 execCommand
  if (await copyText(text)) ElMessage.success('已复制')
  else ElMessage.warning('自动复制不可用，请手动复制分享内容')
}

onUnmounted(() => {
  disposed = true
  clearTimeout(timer)
  wake?.()
})
</script>

<style scoped>
.selection-summary {
  display: flex;
  align-items: center;
  gap: 10px;
  padding: 10px 14px;
  border-radius: 10px;
  background: var(--q-surface-muted, #f8fafc);
  border: 1px solid var(--q-border, #e5eaf3);
  margin: 0 0 18px;
  font-size: 13px;
  color: var(--q-text-secondary, #475569);
}

.summary-badge {
  flex-shrink: 0;
  padding: 2px 8px;
  border-radius: 999px;
  background: var(--q-primary-soft, #eff6ff);
  color: var(--q-primary, #2563eb);
  font-weight: 600;
  font-size: 12px;
}

.summary-names {
  overflow-wrap: anywhere;
}

.hint {
  color: var(--q-text-muted, #94a3b8);
  font-size: 12px;
  line-height: 1.65;
  margin: 0;
}

.error {
  margin-top: 12px;
}

.result-meta-card {
  padding: 14px 16px;
  border-radius: 12px;
  background: var(--q-surface-muted, #f8fafc);
  border: 1px solid var(--q-border, #e5eaf3);
  margin-bottom: 14px;
}

.result-title {
  font-size: 15px;
  font-weight: 600;
  color: var(--q-text, #0f172a);
  overflow-wrap: anywhere;
  margin-bottom: 8px;
}

.result-pills {
  display: flex;
  flex-wrap: wrap;
  gap: 8px;
}

.share-textarea {
  margin-bottom: 14px;
}

.result-copy-row {
  display: flex;
  align-items: center;
  gap: 12px;
  flex-wrap: wrap;
}

.el-select {
  width: 100%;
}
</style>
