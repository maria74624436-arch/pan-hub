import { quarkSilentClient as silentClient } from './http'

/** A saved account whose Quark session the server currently knows to be expired. */
export interface AccountAlert { id: string; nickname: string; active: boolean; since: number }
export interface AccountAlerts { alerts: AccountAlert[]; checked_at: number | null }

// Background polling must never raise error toasts of its own.
export const fetchAccountAlerts = (): Promise<AccountAlerts> => silentClient.get('/quark-account-alerts')

const SEEN_KEY = 'quark-account-alerts-seen'
export const DEFAULT_POLL_MS = 60_000
const alertKey = (a: AccountAlert) => `${a.id}:${a.since}`

function loadSeen(storage: Storage | undefined): Set<string> {
  try { return new Set(JSON.parse(storage?.getItem(SEEN_KEY) || '[]')) } catch { return new Set() }
}

/**
 * Returns alerts not yet shown and records them as shown. Only keys for currently expired
 * accounts are kept, so an account that is re-signed-in and expires again notifies again.
 */
export function takeNewAlerts(alerts: AccountAlert[], storage: Storage | undefined = globalThis.localStorage): AccountAlert[] {
  const seen = loadSeen(storage)
  const fresh = alerts.filter(a => !seen.has(alertKey(a)))
  try { storage?.setItem(SEEN_KEY, JSON.stringify(alerts.map(alertKey))) } catch { /* private mode: notify per page load */ }
  return fresh
}

/** Polls while the page is visible and reports each newly expired account once. */
export function watchAccountAlerts(
  onNew: (alerts: AccountAlert[]) => void,
  options: { intervalMs?: number; fetch?: () => Promise<AccountAlerts>; storage?: Storage } = {},
): () => void {
  const { intervalMs = DEFAULT_POLL_MS, fetch = fetchAccountAlerts, storage = globalThis.localStorage } = options
  let stopped = false
  let running = false
  const poll = async () => {
    if (stopped || running || document.visibilityState === 'hidden') return
    running = true
    try {
      const { alerts } = await fetch()
      if (stopped) return
      const fresh = takeNewAlerts(alerts, storage)
      if (fresh.length) onNew(fresh)
    } catch { /* backend offline or restarting; the next tick retries */ } finally { running = false }
  }
  const onVisible = () => { if (document.visibilityState === 'visible') void poll() }
  const timer = setInterval(poll, intervalMs)
  document.addEventListener('visibilitychange', onVisible)
  void poll()
  return () => { stopped = true; clearInterval(timer); document.removeEventListener('visibilitychange', onVisible) }
}
