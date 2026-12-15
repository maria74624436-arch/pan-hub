//! Official web sign-out for a saved account, followed by an independent check that the old
//! credential no longer authenticates. The check always replays the original Cookie, so a logout
//! response that merely tells the client to forget its cookies is not mistaken for success.
use super::*;

/// Initial attempt plus three retries.
pub(crate) const LOGOUT_ATTEMPTS: u8 = 4;
#[cfg(not(test))]
const RETRY_STEP: Duration = Duration::from_secs(1);
#[cfg(test)]
const RETRY_STEP: Duration = Duration::from_millis(10);
/// Bounds the whole remote phase, which runs while account switching is blocked.
const REMOTE_BUDGET: Duration = Duration::from_secs(45);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteLogout {
    /// The old credential was replayed after sign-out and Quark reported it as signed out.
    Confirmed,
    /// Every attempt left the old credential working, or Quark could not be reached.
    Unconfirmed,
    /// This service held no credential for the account, so there was nothing to revoke.
    NotNeeded,
}
#[derive(Clone, Copy, Debug, Serialize)]
pub struct RemoteLogoutResult {
    pub outcome: RemoteLogout,
    pub attempts: u8,
}

impl LoginTransport {
    /// The same request the official web client makes from its account menu.
    async fn sign_out(&self) -> Result<()> {
        let response = self
            .client
            .get(format!(
                "{}/account/logout",
                self.urls.pan.trim_end_matches('/')
            ))
            .query(&[("callback", "https://pan.quark.cn/")])
            .header("user-agent", &self.user_agent)
            .header("referer", "https://pan.quark.cn/")
            .send()
            .await
            .map_err(|_| Error::Network)?;
        let status = response.status();
        if status.is_success() || status.is_redirection() {
            Ok(())
        } else {
            Err(Error::Http(status.as_u16()))
        }
    }
    /// Ok(true) only when Quark still accepts the credential; network faults stay errors.
    async fn still_signed_in(&self) -> Result<bool> {
        match self.get(&self.urls.pan, "/account/info", &[]).await {
            Ok(info) => Ok(info.get("success").and_then(Value::as_bool) == Some(true)
                && info.get("code").and_then(Value::as_str) == Some("OK")),
            Err(Error::Http(401 | 403)) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

impl QuarkApi {
    pub(super) async fn current_cookie(&self) -> String {
        let state = self.session.lock().await;
        if !state.config.cookie.is_empty() {
            return state.config.cookie.clone();
        }
        state
            .config
            .headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case("cookie"))
            .map(|(_, v)| v.clone())
            .unwrap_or_default()
    }
    pub(crate) async fn remote_logout(&self) -> RemoteLogoutResult {
        let cookie = self.current_cookie().await;
        if cookie.is_empty() {
            return RemoteLogoutResult {
                outcome: RemoteLogout::NotNeeded,
                attempts: 0,
            };
        }
        let mut attempts = 0;
        let run = async {
            for attempt in 1..=LOGOUT_ATTEMPTS {
                attempts = attempt;
                if attempt > 1 {
                    tokio::time::sleep(RETRY_STEP * u32::from(attempt - 1)).await;
                }
                // Fresh jars each time: neither request can inherit the other's cookie changes.
                let Ok(sender) = LoginTransport::new(self.login_endpoints.clone(), Some(&cookie))
                else {
                    return RemoteLogout::Unconfirmed;
                };
                let sent = sender.sign_out().await;
                let Ok(checker) = LoginTransport::new(self.login_endpoints.clone(), Some(&cookie))
                else {
                    return RemoteLogout::Unconfirmed;
                };
                match checker.still_signed_in().await {
                    Ok(false) => return RemoteLogout::Confirmed,
                    still => tracing::warn!(
                        attempt,
                        sign_out_sent = sent.is_ok(),
                        still_signed_in = still.as_ref().ok().copied(),
                        "quark remote sign-out not yet confirmed"
                    ),
                }
            }
            RemoteLogout::Unconfirmed
        };
        let outcome = tokio::time::timeout(REMOTE_BUDGET, run)
            .await
            .unwrap_or(RemoteLogout::Unconfirmed);
        RemoteLogoutResult { outcome, attempts }
    }
    /// Removes both the Cookie and the saved identity, unlike a local sign-out which keeps the
    /// identity so the same account can later resume its tasks.
    pub(crate) async fn wipe_account(&self) -> Result<()> {
        let mut state = self.session.lock().await;
        let _export = crate::quark::credential_export::revoke(state.config.account_profile.as_ref())?;
        self.save_session(&mut state, String::new(), None)
    }
}
