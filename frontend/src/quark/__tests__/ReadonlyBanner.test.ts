import { mount } from '@vue/test-utils'
import { expect, it, vi } from 'vitest'
import { reactive, nextTick } from 'vue'
import App from '@/App.vue'

const route = reactive({ meta: { provider: 'baidu' } })
vi.mock('vue-router', () => ({ useRoute: () => route }))
vi.mock('@/stores/auth', () => ({ useAuthStore: () => ({ readonlyMode: true }) }))
vi.mock('@/utils/websocket', () => ({
  getWebSocketClient: () => ({
    subscribe: vi.fn(),
    onAccountEvent: vi.fn(),
    onSnapshot: vi.fn(),
    onConnectionStateChange: vi.fn(),
  }),
}))

it('hides the Baidu read-only warning while visiting Quark', async () => {
  const app = mount(App, { global: { stubs: { RouterView: true, ElIcon: true } } })
  expect(app.text()).toContain('百度网盘处于只读模式')
  route.meta.provider = 'quark'
  await nextTick()
  expect(app.find('.readonly-banner').exists()).toBe(false)
  app.unmount()
})
