import { mount, flushPromises } from '@vue/test-utils'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
import { h } from 'vue'
import ElementPlus from 'element-plus'

const backend = vi.hoisted(() => ({ status: vi.fn(), push: vi.fn() }))
vi.mock('../api', () => ({ getQuarkStatus: backend.status }))
vi.mock('vue-router', () => ({ useRouter: () => ({ push: backend.push }) }))
// 布局挂载时会请求账号、下载列表并建立 WS；这里用占位组件确认它何时被挂载
vi.mock('../QuarkLayout.vue', () => ({ default: { render: () => h('div', { class: 'layout-stub' }) } }))

import QuarkGate from '../QuarkGate.vue'

const render = () => mount(QuarkGate, { global: { plugins: [ElementPlus] } })

beforeEach(() => { vi.useFakeTimers(); vi.resetAllMocks() })
afterEach(() => { vi.useRealTimers() })

it('mounts the layout only after the backend reports ready, polling while initializing', async () => {
  backend.status
    .mockResolvedValueOnce({ state: 'initializing', reason: null })
    .mockResolvedValueOnce({ state: 'ready', reason: null })
  const w = render()
  await flushPromises()
  expect(w.find('.layout-stub').exists()).toBe(false)
  expect(w.text()).toContain('夸克模块正在启动')
  await vi.advanceTimersByTimeAsync(3000)
  await flushPromises()
  expect(backend.status).toHaveBeenCalledTimes(2)
  expect(w.find('.layout-stub').exists()).toBe(true)
  expect(w.classes()).toContain('quark-app')
})

it('shows the failure reason without mounting the layout or polling', async () => {
  backend.status.mockResolvedValue({ state: 'failed', reason: '夸克账号索引缺失' })
  const w = render()
  await flushPromises()
  expect(w.find('.layout-stub').exists()).toBe(false)
  expect(w.text()).toContain('夸克模块启动失败')
  expect(w.text()).toContain('夸克账号索引缺失')
  await vi.advanceTimersByTimeAsync(10000)
  expect(backend.status).toHaveBeenCalledTimes(1)
})

it('reports network errors separately and retries only on request', async () => {
  backend.status.mockRejectedValueOnce(new Error('network')).mockResolvedValueOnce({ state: 'ready', reason: null })
  const w = render()
  await flushPromises()
  expect(w.text()).toContain('无法获取夸克模块状态')
  await vi.advanceTimersByTimeAsync(10000)
  expect(backend.status).toHaveBeenCalledTimes(1)
  await w.findAll('button').find(b => b.text() === '重新检查')!.trigger('click')
  await flushPromises()
  expect(w.find('.layout-stub').exists()).toBe(true)
})

it('stops polling after leaving the page', async () => {
  backend.status.mockResolvedValue({ state: 'initializing', reason: null })
  const w = render()
  await flushPromises()
  w.unmount()
  await vi.advanceTimersByTimeAsync(10000)
  expect(backend.status).toHaveBeenCalledTimes(1)
})

it('links back to the Baidu pages', async () => {
  backend.status.mockResolvedValue({ state: 'disabled', reason: '未配置夸克' })
  const w = render()
  await flushPromises()
  expect(w.text()).toContain('夸克模块未启用')
  await w.findAll('button').find(b => b.text() === '返回百度网盘')!.trigger('click')
  expect(backend.push).toHaveBeenCalledWith('/files')
})
