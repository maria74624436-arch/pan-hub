//! Periodic background validation of every saved account's Quark Cookie.
//!
//! Each round re-verifies the session with the same `/account/info` + `/clouddrive/member`
//! probe used by the account page; a successful probe also writes back rotated `__pus/__puus`.
//! Loaded accounts keep the result in their in-memory `AccountMeta`; for accounts not loaded
//! into a manager the outcome is remembered here so `list()` can report "expired".
//! `account_alerts()` exposes the expired set to the web page, which raises in-page notices.
use super::{AccountPool, AccountView};
use serde::Serialize;
use std::{sync::Arc, time::Duration};

/// One saved account whose Quark session is currently known to be expired.
#[derive(Clone, Debug, Serialize)]
pub struct AccountAlert {
    pub id: String,
    pub nickname: String,
    pub active: bool,
    /// Unix seconds when this server first observed the expiry; a re-login resets it.
    pub since: i64,
}
#[derive(Serialize)]
pub struct AccountAlertsView {
    pub alerts: Vec<AccountAlert>,
    /// Unix seconds of the last completed periodic round, if any.
    pub checked_at: Option<i64>,
}

/// Default interval between validation rounds.
pub const DEFAULT_INTERVAL: Duration = Duration::from_secs(3600);
/// Delay before the first round after startup.
const FIRST_ROUND_DELAY: Duration = Duration::from_secs(60);
/// Spacing between two accounts inside one round, to avoid bursts against the provider.
const ACCOUNT_SPACING: Duration = if cfg!(test) {
    Duration::ZERO
} else {
    Duration::from_secs(3)
};

/// Parses `QUARK_ACCOUNT_CHECK_INTERVAL_SECS`: unset → 1h, `0` → disabled, otherwise ≥ 60s.
pub fn parse_interval(value: Option<&str>) -> Result<Option<Duration>, String> {
    let Some(value) = value else {
        return Ok(Some(DEFAULT_INTERVAL));
    };
    match value.trim().parse::<u64>() {
        Ok(0) => Ok(None),
        Ok(secs) if secs >= 60 => Ok(Some(Duration::from_secs(secs))),
        _ => {
            Err("QUARK_ACCOUNT_CHECK_INTERVAL_SECS must be 0 (disabled) or an integer >= 60".into())
        }
    }
}

impl AccountPool {
    /// Starts the periodic validation loop. Abort the returned handle before `shutdown()`.
    pub fn spawn_health_check(self: &Arc<Self>, every: Duration) -> tokio::task::JoinHandle<()> {
        let pool = Arc::downgrade(self);
        tokio::spawn(async move {
            let start = tokio::time::Instant::now() + FIRST_ROUND_DELAY.min(every);
            let mut ticker = tokio::time::interval_at(start, every);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                ticker.tick().await;
                let Some(pool) = pool.upgrade() else { break };
                pool.check_all_accounts().await;
            }
        })
    }

    /// Validates every saved account once, sequentially.
    pub async fn check_all_accounts(&self) {
        let ids: Vec<String> = {
            let state = self.state.read().await;
            state.index.accounts.iter().map(|a| a.id.clone()).collect()
        };
        self.health
            .lock()
            .expect("account health poisoned")
            .retain(|id, _| ids.contains(id));
        let (mut ok, mut expired, mut other) = (0usize, 0usize, 0usize);
        for (n, id) in ids.iter().enumerate() {
            if n > 0 {
                tokio::time::sleep(ACCOUNT_SPACING).await;
            }
            match self.check_account(id).await {
                Ok(view) => {
                    match view.state {
                        "logged_in" => ok += 1,
                        "expired" => expired += 1,
                        _ => other += 1,
                    }
                    if view.state == "logged_in" || view.state == "logged_out" {
                        tracing::debug!(account = %short(id), state = view.state, "account check");
                    } else {
                        tracing::warn!(
                            account = %short(id),
                            state = view.state,
                            message = view.message.as_deref().unwrap_or(""),
                            "account check: session needs attention"
                        );
                    }
                }
                Err(error) => {
                    other += 1;
                    tracing::warn!(account = %short(id), %error, "account check failed");
                }
            }
        }
        *self.checked_at.lock().expect("account health poisoned") =
            Some(chrono::Utc::now().timestamp());
        // Stamp first-seen times at check time rather than at the next page poll.
        self.account_alerts().await;
        tracing::info!(
            total = ids.len(),
            ok,
            expired,
            other,
            "periodic account check finished"
        );
    }

    async fn check_account(&self, id: &str) -> super::Result<AccountView> {
        // Serialize with switch/install/remove: an unloaded account is probed through a
        // temporary forked session that briefly holds the session file's exclusive lock.
        let _switch = self.switch_gate.lock().await;
        let loaded = self.state.read().await.managers.contains_key(id);
        let view = self.refresh_metadata(id, None).await?;
        let mut health = self.health.lock().expect("account health poisoned");
        if loaded {
            // The manager's own AccountMeta is authoritative for loaded accounts.
            health.remove(id);
        } else {
            health.insert(id.to_string(), view.state == "expired");
        }
        Ok(view)
    }

    /// Accounts currently shown as expired, from the same projection as `list()`. This covers
    /// periodic results as well as expiry noticed by page checks or download refreshes.
    pub async fn account_alerts(&self) -> AccountAlertsView {
        let view = self.list().await;
        let now = chrono::Utc::now().timestamp();
        let mut since = self.alert_since.lock().expect("account health poisoned");
        since.retain(|id, _| {
            view.accounts
                .iter()
                .any(|a| &a.id == id && a.state == "expired")
        });
        let alerts = view
            .accounts
            .iter()
            .filter(|a| a.state == "expired")
            .map(|a| AccountAlert {
                id: a.id.clone(),
                nickname: a
                    .profile
                    .as_ref()
                    .map(|p| p.nickname.clone())
                    .unwrap_or_else(|| "夸克账号".into()),
                active: a.active,
                since: *since.entry(a.id.clone()).or_insert(now),
            })
            .collect();
        AccountAlertsView {
            alerts,
            checked_at: *self.checked_at.lock().expect("account health poisoned"),
        }
    }

    /// Last periodic result for an account that is not loaded into a manager.
    pub(super) fn unloaded_expired(&self, id: &str) -> bool {
        self.health
            .lock()
            .expect("account health poisoned")
            .get(id)
            .copied()
            .unwrap_or(false)
    }
}

fn short(id: &str) -> &str {
    &id[..id.len().min(12)]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interval_parsing() {
        assert_eq!(parse_interval(None), Ok(Some(DEFAULT_INTERVAL)));
        assert_eq!(parse_interval(Some("0")), Ok(None));
        assert_eq!(
            parse_interval(Some("7200")),
            Ok(Some(Duration::from_secs(7200)))
        );
        assert!(parse_interval(Some("30")).is_err());
        assert!(parse_interval(Some("abc")).is_err());
    }
}
