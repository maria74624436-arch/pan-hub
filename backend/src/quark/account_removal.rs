//! Removing a saved account mirrors the official client's sign-out: Quark is asked to end the
//! session (verified by replaying the old credential, with retries), then this service forgets the
//! account. Completed output files are never touched; checkpoints, partial data, the task binding
//! and the private session are deleted. The built-in "default" slot cannot leave the index, so it
//! becomes an empty hidden placeholder instead.
use super::{AccountPool, AccountsView, LEGACY};
use crate::quark::{
    account::logout::{RemoteLogout, LOGOUT_ATTEMPTS},
    manager::Manager,
    storage, Error, Result,
};
use serde::Serialize;
use std::sync::Arc;

#[derive(Serialize)]
pub struct RemovedAccountView {
    pub accounts: AccountsView,
    pub remote: RemoteLogout,
    pub attempts: u8,
    pub cleanup_complete: bool,
    pub message: String,
}

impl Manager {
    /// Deletes every task record and partial file of this account; final outputs stay in place.
    async fn discard_account_data(&self) -> Result<()> {
        for plan in self.store.groups() {
            self.remove_group(&plan.id).await?;
        }
        let standalone: Vec<String> = self
            .list()
            .await
            .into_iter()
            .filter(|task| task.group.is_none())
            .map(|task| task.id)
            .collect();
        for id in standalone {
            self.remove(&id).await?;
        }
        self.store.unbind_account()?;
        self.previews.lock().await.clear();
        self.login.lock().await.take();
        self.sms.lock().await.take();
        *self.account_cache.lock().await = None;
        Ok(())
    }
}

fn message(remote: RemoteLogout, cleanup_complete: bool) -> String {
    let mut text = match remote {
        RemoteLogout::Confirmed => "已在夸克服务端退出该账号，并从本服务移除".to_string(),
        RemoteLogout::NotNeeded => "本服务没有该账号的登录凭据，已直接移除".to_string(),
        RemoteLogout::Unconfirmed => format!(
            "已从本服务移除并删除登录凭据，但重试{}次后仍未确认夸克服务端已退出该登录",
            LOGOUT_ATTEMPTS - 1
        ),
    };
    if !cleanup_complete {
        text.push_str("；部分任务记录未能清理，已完成的文件不受影响");
    }
    text
}

impl AccountPool {
    /// The built-in slot after its account was removed (or before any sign-in): nothing to show.
    pub(super) fn legacy_is_placeholder(&self, saved_profile_missing: bool) -> bool {
        let meta = self.legacy.api.account_snapshot();
        saved_profile_missing && !meta.has_session && meta.profile.is_none()
    }

    pub async fn remove_account(
        &self,
        id: &str,
        expected: Option<&str>,
    ) -> Result<RemovedAccountView> {
        let mut state = self.write_exclusive(expected).await?;
        let saved = state
            .index
            .accounts
            .iter()
            .find(|a| a.id == id)
            .cloned()
            .ok_or(Error::NotFound)?;
        if id == LEGACY && self.legacy_is_placeholder(saved.profile.is_none()) {
            return Err(Error::NotFound);
        }
        let manager = self.load(&mut state, id).await?;
        // Choose and open the next active account before anything irreversible happens.
        let next = if state.index.active_id == id {
            let next = state
                .index
                .accounts
                .iter()
                .filter(|a| a.id != id)
                .find(|a| a.id != LEGACY || a.profile.is_some())
                .map(|a| a.id.clone())
                .unwrap_or_else(|| LEGACY.into());
            if next != id {
                self.load(&mut state, &next).await?;
            }
            Some(next)
        } else {
            None
        };
        let _op = manager.account_ops.lock().await;
        // The tasks are being deleted anyway; pausing first lets their writers exit cleanly.
        manager.pause_all().await?;
        let _scan = manager
            .scans
            .try_lock()
            .map_err(|_| Error::Conflict("目录扫描正在运行，请稍后再移除账号".into()))?;

        let remote = manager.api.remote_logout().await;
        // Whatever Quark answered, this service no longer holds a usable credential.
        manager.api.wipe_account().await?;

        let mut index = state.index.clone();
        if id == LEGACY {
            if let Some(slot) = index.accounts.iter_mut().find(|a| a.id == LEGACY) {
                slot.profile = None;
            }
        } else {
            index.accounts.retain(|a| a.id != id);
        }
        if let Some(next) = &next {
            index.active_id = next.clone();
        }
        storage::atomic_json(&self.root.join("accounts.json"), &index)?;
        state.index = index;
        if id != LEGACY {
            state.managers.remove(id);
        }
        if next.is_some() {
            for m in state.managers.values() {
                m.login.lock().await.take();
                m.sms.lock().await.take();
            }
        }
        self.changed.send_modify(|version| *version += 1);

        let mut cleanup_complete = manager.discard_account_data().await.is_ok();
        if id == LEGACY && !Arc::ptr_eq(&manager, &self.legacy) {
            // After a location change the original workspace still names the removed account.
            cleanup_complete &= self.legacy.store.unbind_account().is_ok();
        }
        drop(_scan);
        drop(_op);
        if id != LEGACY {
            cleanup_complete &= manager.shutdown().await.is_ok();
            drop(manager);
            let session = self.root.join(id).join("session.json");
            cleanup_complete &= match std::fs::remove_file(&session) {
                Ok(()) => true,
                Err(error) => error.kind() == std::io::ErrorKind::NotFound,
            };
        }
        drop(state);
        Ok(RemovedAccountView {
            accounts: self.list().await,
            remote: remote.outcome,
            attempts: remote.attempts,
            cleanup_complete,
            message: message(remote.outcome, cleanup_complete),
        })
    }
}
