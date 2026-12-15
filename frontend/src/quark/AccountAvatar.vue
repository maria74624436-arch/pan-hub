<template>
  <component
    :is="interactive === false ? 'span' : 'button'"
    :type="interactive === false ? undefined : 'button'"
    class="account-avatar"
    :class="[`ring-${ring}`, { 'is-static': interactive === false }]"
    :style="avatarStyle"
    :title="description"
    :aria-label="description + (interactive === false ? '' : '，打开账号管理')"
    @click="interactive === false || emit('click')"
  >
    <span class="avatar-surface">
      <img
        v-if="profile?.avatar_url && !imageFailed"
        :src="profile.avatar_url"
        alt="用户头像"
        referrerpolicy="no-referrer"
        @error="imageFailed = true"
      />
      <el-icon v-else :size="Math.round(size * 0.5)"><UserFilled /></el-icon>
    </span>
  </component>
</template>

<script setup lang="ts">
import { computed, onMounted, onUnmounted, ref, watch } from 'vue'
import { UserFilled } from '@element-plus/icons-vue'
import { ElIcon } from 'element-plus'
import {
  accountStateText,
  memberExpired,
  membershipLabel,
  type AccountProfile,
  type QuarkAccount,
} from './account'

const props = withDefaults(
  defineProps<{
    profile?: AccountProfile | null
    state?: QuarkAccount['state']
    interactive?: boolean
    size?: number
  }>(),
  { interactive: true, size: 42 },
)

const emit = defineEmits<{ click: [] }>()
const imageFailed = ref(false)
const now = ref(Date.now())
let clock: ReturnType<typeof setInterval> | undefined

onMounted(() => {
  clock = setInterval(() => {
    now.value = Date.now()
  }, 60000)
})
onUnmounted(() => clearInterval(clock))

watch(
  () => props.profile?.avatar_url,
  () => {
    imageFailed.value = false
  },
)

const ring = computed(() => {
  if (props.state !== 'logged_in' || memberExpired(props.profile, now.value)) return 'normal'
  const type = props.profile?.membership?.member_type
  if (type === 'Z_VIP') return 'plus'
  if (type === 'SUPER_VIP' || type === 'EXP_SVIP') return 'super'
  if (type === 'VIP' || type === 'EXP_VIP' || type === 'MINI_VIP') return 'vip'
  return 'normal'
})

const avatarStyle = computed(() => ({
  width: `${props.size}px`,
  height: `${props.size}px`,
}))

const description = computed(
  () =>
    `${props.profile?.nickname || '夸克账号'} · ${membershipLabel(props.profile, now.value)} · ${accountStateText(props.state)}`,
)
</script>

<style scoped>
.account-avatar {
  --ring-color: #cbd5e1;
  --ring-glow: rgba(148, 163, 184, 0.2);
  display: inline-flex;
  align-items: center;
  justify-content: center;
  flex-shrink: 0;
  padding: 2px;
  border: 2.5px solid var(--ring-color);
  border-radius: 50%;
  background: #ffffff;
  box-shadow: 0 0 0 2px var(--ring-glow);
  cursor: pointer;
  transition: transform 0.16s ease, box-shadow 0.16s ease;
}

.ring-vip {
  --ring-color: #2563eb;
  --ring-glow: rgba(37, 99, 235, 0.16);
}

.ring-super {
  --ring-color: #f59e0b;
  --ring-glow: rgba(245, 158, 11, 0.22);
}

.ring-plus {
  --ring-color: #7c3aed;
  --ring-glow: rgba(124, 58, 237, 0.22);
}

.avatar-surface {
  width: 100%;
  height: 100%;
  border-radius: 50%;
  overflow: hidden;
  background: linear-gradient(135deg, #eef2ff 0%, #e2e8f0 100%);
  display: flex;
  align-items: center;
  justify-content: center;
  color: #64748b;
}

img {
  width: 100%;
  height: 100%;
  object-fit: cover;
}

.account-avatar:focus-visible {
  outline: 2px solid var(--q-primary, #2563eb);
  outline-offset: 3px;
}

.account-avatar:hover {
  transform: scale(1.04);
}

.account-avatar.is-static {
  cursor: default;
  box-sizing: border-box;
}

.account-avatar.is-static:hover {
  transform: none;
}
</style>
