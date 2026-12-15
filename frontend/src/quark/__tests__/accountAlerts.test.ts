import { afterEach, describe, expect, it, vi } from 'vitest'
const get = vi.hoisted(() => vi.fn())
vi.mock('@/quark/http', () => ({ quarkClient: { get }, quarkSilentClient: { get }, getWebAuthAccessToken: () => null, QUARK_API_BASE: '/api/v1/quark' }))
import { fetchAccountAlerts, takeNewAlerts, watchAccountAlerts, type AccountAlert } from '../accountAlerts'

const alert = (id: string, since = 100, active = false): AccountAlert => ({ id, nickname: `用户${id}`, active, since })
const memory = (): Storage => {
  const data = new Map<string, string>()
  return { get length() { return data.size }, clear: () => data.clear(), key: () => null,
    getItem: k => data.get(k) ?? null, setItem: (k, v) => void data.set(k, v), removeItem: k => void data.delete(k) }
}
afterEach(() => { vi.useRealTimers(); get.mockReset() })

describe('account expiry alerts', () => {
  it('uses the silent client on the alert endpoint', async () => {
    get.mockResolvedValue({ alerts: [], checked_at: null })
    await fetchAccountAlerts()
    expect(get).toHaveBeenCalledWith('/quark-account-alerts')
  })
  it('reports each expiry once and again only after a new expiry episode', () => {
    const storage = memory()
    expect(takeNewAlerts([alert('a'), alert('b')], storage).map(a => a.id)).toEqual(['a', 'b'])
    expect(takeNewAlerts([alert('a'), alert('b')], storage)).toEqual([])
    // b recovered, then expired again later with a new first-seen time.
    expect(takeNewAlerts([alert('a')], storage)).toEqual([])
    expect(takeNewAlerts([alert('a'), alert('b', 200)], storage).map(a => a.id)).toEqual(['b'])
  })
  it('polls immediately and on the interval, skipping hidden pages and fetch errors', async () => {
    vi.useFakeTimers()
    const storage = memory()
    const fetch = vi.fn()
      .mockResolvedValueOnce({ alerts: [], checked_at: null })
      .mockRejectedValueOnce(new Error('offline'))
      .mockResolvedValue({ alerts: [alert('a', 100, true)], checked_at: 1 })
    const onNew = vi.fn()
    const stop = watchAccountAlerts(onNew, { intervalMs: 1000, fetch, storage })
    await vi.advanceTimersByTimeAsync(0)
    expect(fetch).toHaveBeenCalledTimes(1); expect(onNew).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1000)
    expect(onNew).not.toHaveBeenCalled()
    await vi.advanceTimersByTimeAsync(1000)
    expect(onNew).toHaveBeenCalledTimes(1); expect(onNew.mock.calls[0][0][0].id).toBe('a')
    await vi.advanceTimersByTimeAsync(1000)
    expect(onNew).toHaveBeenCalledTimes(1)
    const hidden = vi.spyOn(document, 'visibilityState', 'get').mockReturnValue('hidden')
    const calls = fetch.mock.calls.length
    await vi.advanceTimersByTimeAsync(3000)
    expect(fetch).toHaveBeenCalledTimes(calls)
    hidden.mockRestore()
    stop()
    await vi.advanceTimersByTimeAsync(3000)
    expect(fetch).toHaveBeenCalledTimes(calls)
  })
})
