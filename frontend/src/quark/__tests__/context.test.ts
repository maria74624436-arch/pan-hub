import { AxiosHeaders } from 'axios'
import { afterEach, beforeEach, expect, it, vi } from 'vitest'
const backend = vi.hoisted(() => ({ get: vi.fn(), use: vi.fn() }))
const client = { get: backend.get, interceptors: { request: { use: backend.use } } }
vi.mock('@/quark/http', () => ({ getWebAuthAccessToken: () => null, quarkClient: { get: backend.get, interceptors: { request: { use: backend.use } } }, QUARK_API_BASE: '/api/v1/quark' }))
beforeEach(() => { vi.resetModules(); vi.resetAllMocks() })
afterEach(() => { vi.unstubAllGlobals() })
it('shares initial account discovery and attaches its ID to concurrent requests', async () => {
  const context = await import('../context'); context.installAccountContextInterceptor(client as never)
  let resolve!: (value: unknown) => void
  backend.get.mockReturnValueOnce(new Promise(r => { resolve = r }))
  const intercept = backend.use.mock.calls[0][0]
  const one = intercept({ url: '/downloads', headers: new AxiosHeaders() })
  const two = intercept({ url: '/files', headers: new AxiosHeaders() })
  expect(backend.get).toHaveBeenCalledTimes(1)
  resolve({ active_id: 'default', accounts: [] })
  expect((await one).headers.get('X-Quark-Account')).toBe('default')
  expect((await two).headers.get('X-Quark-Account')).toBe('default')
})
it('preserves the original request account on a token retry after another account is selected', async () => {
  const context = await import('../context'); context.setAccountContext('default'); context.installAccountContextInterceptor(client as never)
  const request = { url: '/downloads', headers: new AxiosHeaders({ 'X-Quark-Account': 'default' }) }
  context.setAccountContext('another-account')
  const result = await backend.use.mock.calls[0][0](request)
  expect(result.headers.get('X-Quark-Account')).toBe('default')
  expect(context.accountContextVersion.value).toBe(1)
})
it('does not bootstrap account selection for authentication or account discovery routes', async () => {
  const context = await import('../context'); context.installAccountContextInterceptor(client as never)
  const intercept = backend.use.mock.calls[0][0]
  await intercept({ url: '/web-auth/status', headers: new AxiosHeaders() })
  await intercept({ url: '/quark-accounts', headers: new AxiosHeaders() })
  expect(backend.get).not.toHaveBeenCalled()
})
it('does not overwrite a completed switch with delayed initial account discovery', async () => {
  const context = await import('../context')
  let resolve!: (value: unknown) => void
  backend.get.mockReturnValueOnce(new Promise(r => { resolve = r }))
  const pending = context.ensureAccountContext()
  context.setAccountContext('default'); context.setAccountContext('new-account')
  resolve({ active_id: 'default', accounts: [] })
  expect(await pending).toBe('new-account'); expect(context.getAccountContext()).toBe('new-account')
})

it('waits for account discovery before opening a websocket and always pins its account', async () => {
  const opened: URL[] = []
  vi.stubGlobal('WebSocket', class { constructor(url: URL) { opened.push(url) }; close() {} })
  let resolve!: (value: unknown) => void
  backend.get.mockReturnValueOnce(new Promise(r => { resolve = r }))
  const { watchDownloads } = await import('../api')
  const stop = watchDownloads(() => {}, () => {})
  expect(opened).toHaveLength(0)
  resolve({ active_id: 'default', accounts: [] })
  await vi.waitFor(() => expect(opened).toHaveLength(1))
  expect(opened[0].searchParams.get('account_id')).toBe('default')
  stop()
})
it('does not open a late websocket after the page has been left during account discovery', async () => {
  const opened = vi.fn(); vi.stubGlobal('WebSocket', class { constructor() { opened() }; close() {} })
  let resolve!: (value: unknown) => void
  backend.get.mockReturnValueOnce(new Promise(r => { resolve = r }))
  const { watchDownloads } = await import('../api'); const context = await import('../context')
  const stop = watchDownloads(() => {}, () => {}); stop()
  resolve({ active_id: 'default', accounts: [] }); await context.ensureAccountContext()
  await Promise.resolve(); expect(opened).not.toHaveBeenCalled()
})

it('does not attach the account header to the status probe or the account list itself', async () => {
  const context = await import('../context'); context.installAccountContextInterceptor(client as never)
  const intercept = backend.use.mock.calls[0][0]
  for (const url of ['/status', '/quark-accounts']) {
    const request = await intercept({ url, headers: new AxiosHeaders() })
    expect(request.headers.has('X-Quark-Account')).toBe(false)
  }
  expect(backend.get).not.toHaveBeenCalled()
})
