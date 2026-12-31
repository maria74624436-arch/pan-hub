//! One manager per saved account. The read lease spans each HTTP operation; switching takes
//! the write lease and joins the previous account's workers before committing the active ID.
use super::{
    account::{sms::SmsView, AccountProfile, AccountView, LoginView, VerifiedSession},
    manager::Manager,
    model::valid_hash,
    storage, Error, Result,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    fs::File,
    path::{Path, PathBuf},
    sync::Arc,
};
use tokio::sync::{
    watch, Mutex, OwnedRwLockReadGuard, OwnedRwLockWriteGuard, RwLock, RwLockWriteGuard,
};

pub(super) const LEGACY: &str = "default";
#[path = "download_location.rs"]
mod location;
pub use location::DownloadLocation;
#[path = "account_removal.rs"]
mod removal;
pub use removal::RemovedAccountView;
#[path = "account_health.rs"]
pub mod health;
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Saved {
    pub(super) id: String,
    pub(super) profile: Option<AccountProfile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) download_root: Option<PathBuf>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Index {
    version: u32,
    pub(super) active_id: String,
    pub(super) accounts: Vec<Saved>,
}
impl Index {
    pub(super) fn validate(&self) -> Result<()> {
        let mut ids = std::collections::BTreeSet::new();
        if self.version != 1 || self.accounts.len() > 32 || self.accounts.is_empty() {
            return Err(Error::Integrity("unsupported account index".into()));
        }
        for saved in &self.accounts {
            if !ids.insert(&saved.id) || (saved.id != LEGACY && !valid_hash(&saved.id, 64)) {
                return Err(Error::Integrity("invalid saved account ID".into()));
            }
            if let Some(profile) = &saved.profile {
                profile.validate()?;
                if saved.id != LEGACY && profile.fingerprint != saved.id {
                    return Err(Error::Integrity("account index identity mismatch".into()));
                }
            } else if saved.id != LEGACY {
                return Err(Error::Integrity("missing saved account identity".into()));
            }
        }
        if !ids.contains(&self.active_id) || !ids.contains(&LEGACY.to_string()) {
            return Err(Error::Integrity("missing active or legacy account".into()));
        }
        Ok(())
    }
}
pub(super) struct PoolState {
    index: Index,
    managers: BTreeMap<String, Arc<Manager>>,
}
pub struct AccountPool {
    pub(super) state: Arc<RwLock<PoolState>>,
    switch_gate: Mutex<()>,
    root: PathBuf,
    legacy: Arc<Manager>,
    location_root: Option<PathBuf>,
    /// Keeps task ledgers outside `location_root`, which lets accounts share it.
    work_root: Option<PathBuf>,
    _lock: File,
    pub(super) changed: watch::Sender<u64>,
    /// Periodic check results (id → expired) for accounts not loaded into a manager.
    health: std::sync::Mutex<BTreeMap<String, bool>>,
    /// First time each currently-expired account was observed (unix seconds).
    alert_since: std::sync::Mutex<BTreeMap<String, i64>>,
    /// End of the last periodic check round (unix seconds).
    checked_at: std::sync::Mutex<Option<i64>>,
    #[cfg(test)]
    pub(super) test_root: Option<tempfile::TempDir>,
}
#[derive(Serialize)]
pub struct SavedAccountView {
    id: String,
    profile: Option<AccountProfile>,
    active: bool,
    state: &'static str,
}
#[derive(Serialize)]
pub struct AccountsView {
    active_id: String,
    accounts: Vec<SavedAccountView>,
}
pub struct ActiveAccount {
    id: String,
    _lease: OwnedRwLockReadGuard<()>,
    manager: Arc<Manager>,
}
impl std::ops::Deref for ActiveAccount {
    type Target = Manager;
    fn deref(&self) -> &Manager {
        &self.manager
    }
}
impl ActiveAccount {
    pub(super) fn id(&self) -> &str {
        &self.id
    }
    pub(super) fn manager(&self) -> Arc<Manager> {
        self.manager.clone()
    }
}
pub(super) struct PoolWriteGuard<'a> {
    _switch: tokio::sync::MutexGuard<'a, ()>,
    _in_flight: OwnedRwLockWriteGuard<()>,
    state: RwLockWriteGuard<'a, PoolState>,
}
impl std::ops::Deref for PoolWriteGuard<'_> {
    type Target = PoolState;
    fn deref(&self) -> &PoolState {
        &self.state
    }
}
impl std::ops::DerefMut for PoolWriteGuard<'_> {
    fn deref_mut(&mut self) -> &mut PoolState {
        &mut self.state
    }
}
fn check_expected(index: &Index, expected: Option<&str>) -> Result<()> {
    if expected.is_some_and(|id| id != index.active_id) {
        return Err(Error::Conflict("当前账号已切换，请刷新页面后重试".into()));
    }
    Ok(())
}
impl AccountPool {
    pub async fn open(legacy: Arc<Manager>, root: &Path) -> Result<Arc<Self>> {
        Self::open_with_locations(legacy, root, None, None).await
    }
    pub async fn open_with_locations(
        legacy: Arc<Manager>,
        root: &Path,
        location_root: Option<&Path>,
        work_root: Option<&Path>,
    ) -> Result<Arc<Self>> {
        let mut pool = Self::initialize(legacy, root)?;
        let inner = Arc::get_mut(&mut pool).ok_or(Error::Storage)?;
        inner.location_root = location_root.map(|path| path.canonicalize()).transpose()?;
        inner.work_root = work_root.map(Path::to_path_buf);
        pool.validate_locations(&pool.state.read().await.index)?;
        {
            let mut state = pool.state.write().await;
            pool.adopt_shared_root(&mut state).await?;
            if state
                .index
                .accounts
                .iter()
                .any(|a| a.id == LEGACY && a.download_root.is_some())
            {
                state.managers.remove(LEGACY);
            }
            let id = state.index.active_id.clone();
            pool.load(&mut state, &id).await?;
        }
        Ok(pool)
    }
    fn initialize(legacy: Arc<Manager>, root: &Path) -> Result<Arc<Self>> {
        storage::private_dir(root)?;
        let root = root.canonicalize()?;
        if root.starts_with(&legacy.store.root) || legacy.store.root.starts_with(&root) {
            return Err(Error::Invalid(
                "account storage must be separate from the legacy download directory".into(),
            ));
        }
        let lock = storage::exclusive_lock(&root.join("accounts.lock"))?;
        let path = root.join("accounts.json");
        let binding = legacy.store.account_binding()?;
        let legacy_profile = legacy
            .api
            .account_snapshot()
            .profile
            .filter(|profile| {
                binding
                    .as_ref()
                    .map_or(true, |(_, id)| id == &profile.fingerprint)
            })
            .or_else(|| {
                binding.as_ref().map(|(_, fingerprint)| AccountProfile {
                    fingerprint: fingerprint.clone(),
                    nickname: "原账号".into(),
                    verified_at: 0,
                    membership: None,
                    phone: None,
                    avatar_url: None,
                })
            });
        let mut index: Index = if storage::regular(&path)? {
            serde_json::from_slice(&storage::read_private(&path)?)
                .map_err(|_| Error::Integrity("invalid account index".into()))?
        } else {
            let index = Index {
                version: 1,
                active_id: LEGACY.into(),
                accounts: vec![Saved {
                    id: LEGACY.into(),
                    profile: legacy_profile.clone(),
                    download_root: None,
                }],
            };
            storage::create_json(&path, &index)?;
            index
        };
        index.validate()?;
        let default = index
            .accounts
            .iter_mut()
            .find(|a| a.id == LEGACY)
            .ok_or(Error::Storage)?;
        if default.profile.is_none() && legacy_profile.is_some() {
            default.profile = legacy_profile;
            storage::atomic_json(&path, &index)?;
        }
        if index
            .accounts
            .iter()
            .find(|a| a.id == LEGACY)
            .and_then(|a| a.profile.as_ref())
            .is_some_and(|p| binding.as_ref().is_some_and(|(_, id)| id != &p.fingerprint))
        {
            return Err(Error::Integrity(
                "legacy account index does not match its task binding".into(),
            ));
        }
        if let Some(profile) = index
            .accounts
            .iter()
            .find(|a| a.id == LEGACY)
            .and_then(|a| a.profile.as_ref())
        {
            if legacy
                .pinned_account
                .get()
                .is_some_and(|id| id != &profile.fingerprint)
            {
                return Err(Error::Integrity("legacy account identity mismatch".into()));
            }
            let _ = legacy.pinned_account.set(profile.fingerprint.clone());
        }
        let (changed, _) = watch::channel(0);
        Ok(Arc::new(Self {
            root: root.clone(),
            legacy: legacy.clone(),
            location_root: None,
            work_root: None,
            _lock: lock,
            changed,
            health: Default::default(),
            alert_since: Default::default(),
            checked_at: Default::default(),
            switch_gate: Mutex::new(()),
            state: Arc::new(RwLock::new(PoolState {
                index,
                managers: [(LEGACY.into(), legacy)].into(),
            })),
            #[cfg(test)]
            test_root: None,
        }))
    }
    pub(super) async fn write_exclusive(
        &self,
        expected: Option<&str>,
    ) -> Result<PoolWriteGuard<'_>> {
        let switch = self.switch_gate.lock().await;
        let old_manager = {
            let state = self.state.read().await;
            check_expected(&state.index, expected)?;
            state
                .managers
                .get(&state.index.active_id)
                .ok_or(Error::Storage)?
                .clone()
        };
        // Wait for active HTTP handlers on the outgoing manager without blocking PoolState readers.
        let in_flight = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            old_manager.in_flight.clone().write_owned(),
        )
        .await
        .map_err(|_| Error::Conflict("账号仍有请求正在处理，请稍后切换".into()))?;
        let state = self.state.write().await;
        check_expected(&state.index, expected)?;
        Ok(PoolWriteGuard {
            _switch: switch,
            _in_flight: in_flight,
            state,
        })
    }
    pub async fn active(&self, expected: Option<&str>) -> Result<ActiveAccount> {
        loop {
            let (id, manager) = {
                let state = self.state.read().await;
                check_expected(&state.index, expected)?;
                let id = state.index.active_id.clone();
                let manager = state.managers.get(&id).ok_or(Error::Storage)?.clone();
                (id, manager)
            };
            let lease = manager.in_flight.clone().read_owned().await;
            let state = self.state.read().await;
            if state.index.active_id == id
                && state
                    .managers
                    .get(&id)
                    .is_some_and(|current| Arc::ptr_eq(current, &manager))
            {
                check_expected(&state.index, expected)?;
                return Ok(ActiveAccount {
                    id,
                    _lease: lease,
                    manager,
                });
            }
            check_expected(&state.index, expected)?;
        }
    }
    pub async fn list(&self) -> AccountsView {
        let state = self.state.read().await;
        AccountsView {
            active_id: state.index.active_id.clone(),
            accounts: state
                .index
                .accounts
                .iter()
                .filter(|saved| {
                    saved.id != LEGACY || !self.legacy_is_placeholder(saved.profile.is_none())
                })
                .map(|saved| {
                    let meta = state
                        .managers
                        .get(&saved.id)
                        .map(|m| m.api.account_snapshot())
                        .or_else(|| {
                            let path = if saved.id == LEGACY {
                                self.legacy.api.session_path.clone()
                            } else {
                                Some(self.root.join(&saved.id).join("session.json"))
                            };
                            path.and_then(|path| {
                                super::api::QuarkApi::stored_account_meta(&path).ok()
                            })
                            .map(|mut meta| {
                                meta.expired = self.unloaded_expired(&saved.id);
                                meta
                            })
                        });
                    SavedAccountView {
                        id: saved.id.clone(),
                        active: saved.id == state.index.active_id,
                        profile: meta
                            .as_ref()
                            .and_then(|m| m.profile.clone())
                            .filter(|p| {
                                saved
                                    .profile
                                    .as_ref()
                                    .map_or(true, |saved| saved.fingerprint == p.fingerprint)
                            })
                            .or_else(|| saved.profile.clone()),
                        state: match meta {
                            Some(ref m)
                                if m.profile.as_ref().is_some_and(|p| {
                                    saved
                                        .profile
                                        .as_ref()
                                        .is_some_and(|s| s.fingerprint != p.fingerprint)
                                }) =>
                            {
                                "mismatch"
                            }
                            Some(m) if !m.has_session => "logged_out",
                            Some(m) if m.expired => "expired",
                            _ => "saved",
                        },
                    }
                })
                .collect(),
        }
    }
    async fn load(&self, state: &mut PoolState, id: &str) -> Result<Arc<Manager>> {
        if let Some(m) = state.managers.get(id) {
            return Ok(m.clone());
        }
        if !state.index.accounts.iter().any(|a| a.id == id) {
            return Err(Error::NotFound);
        }
        let saved = state
            .index
            .accounts
            .iter()
            .find(|a| a.id == id)
            .ok_or(Error::NotFound)?;
        let m = self
            .open_manager(id, saved.download_root.as_deref())
            .await?;
        if m.store.account_binding()?.as_ref().map(|(_, id)| id)
            != saved.profile.as_ref().map(|p| &p.fingerprint)
        {
            return Err(Error::Integrity(
                "saved task identity does not match account index".into(),
            ));
        }
        state.managers.insert(id.into(), m.clone());
        Ok(m)
    }
    async fn open_manager(&self, id: &str, download_root: Option<&Path>) -> Result<Arc<Manager>> {
        if id != LEGACY && !valid_hash(id, 64) {
            return Err(Error::Invalid("invalid account ID".into()));
        }
        let directory = self.root.join(id);
        let (api, credential_ref) = if id == LEGACY {
            (self.legacy.api.clone(), self.legacy.credential_ref.clone())
        } else {
            storage::private_dir(&directory)?;
            (
                self.legacy
                    .api
                    .fork_account(directory.join("session.json"))
                    .await?,
                format!("quark:{id}"),
            )
        };
        let default_root = directory.join("downloads");
        let store = self.open_output(download_root.unwrap_or(&default_root), &credential_ref)?;
        let mut m = Manager::open_store(
            store,
            api,
            credential_ref,
            self.legacy.runtime().configured_file_workers,
            self.legacy.runtime().range_workers,
        )
        .await?;
        let inner = Arc::get_mut(&mut m).ok_or(Error::Storage)?;
        if id != LEGACY {
            inner.pinned_account = std::sync::OnceLock::from(id.to_string());
        } else if let Some(identity) = self.legacy.pinned_account.get() {
            inner.pinned_account = std::sync::OnceLock::from(identity.clone());
        }
        inner.sms_rate = self.legacy.sms_rate.clone();
        inner.captcha_solver = self.legacy.captcha_solver.clone();
        Ok(m)
    }
    async fn activate(&self, state: &mut PoolState, mut index: Index, id: &str) -> Result<()> {
        let previous = state
            .managers
            .get(&state.index.active_id)
            .ok_or(Error::Storage)?
            .clone();
        // Request leases exclude scans, prepares and new resumes while these workers are joined.
        previous.pause_all().await?;
        previous.previews.lock().await.clear();
        index.active_id = id.into();
        storage::atomic_json(&self.root.join("accounts.json"), &index)?;
        state.index = index;
        self.changed.send_modify(|version| *version += 1);
        Ok(())
    }
    async fn install(
        &self,
        state: &mut PoolState,
        candidate: VerifiedSession,
    ) -> Result<AccountProfile> {
        let old = state
            .managers
            .get(&state.index.active_id)
            .ok_or(Error::Storage)?
            .clone();
        old.pin_legacy_account().await?;
        let fingerprint = candidate.profile.fingerprint.clone();
        let id = state
            .index
            .accounts
            .iter()
            .find(|a| {
                a.profile
                    .clone()
                    .or_else(|| {
                        state
                            .managers
                            .get(&a.id)
                            .and_then(|m| m.api.account_snapshot().profile)
                    })
                    .is_some_and(|p| p.fingerprint == fingerprint)
            })
            .map(|a| a.id.clone())
            .unwrap_or_else(|| {
                // A removed default slot stays pinned to its old identity until restart.
                if state.index.accounts.len() == 1
                    && self.legacy.api.account_snapshot().profile.is_none()
                    && self.legacy.pinned_account.get().is_none()
                {
                    LEGACY.into()
                } else {
                    fingerprint
                }
            });
        if !state.index.accounts.iter().any(|a| a.id == id) && state.index.accounts.len() >= 32 {
            return Err(Error::Conflict("已保存32个账号，暂不能继续添加".into()));
        }
        old.pause_all().await?;
        let target = if let Some(m) = state.managers.get(&id) {
            m.clone()
        } else if state.index.accounts.iter().any(|a| a.id == id) {
            self.load(state, &id).await?
        } else {
            self.open_manager(&id, self.new_account_root().as_deref())
                .await?
        };
        // A successful candidate cannot adopt another account's existing checkpoint root.
        if target
            .store
            .account_binding()?
            .is_some_and(|(_, identity)| identity != candidate.profile.fingerprint)
        {
            return Err(Error::Integrity(
                "saved download account identity mismatch".into(),
            ));
        }
        if target
            .pinned_account
            .get()
            .is_some_and(|id| id != &candidate.profile.fingerprint)
        {
            return Err(Error::Integrity("saved account identity mismatch".into()));
        }
        let profile = target.api.install_account(candidate).await?;
        let _ = target.pinned_account.set(profile.fingerprint.clone());
        target
            .store
            .bind_account(&target.credential_ref, &profile.fingerprint)?;
        if id == LEGACY && !Arc::ptr_eq(&target, &self.legacy) {
            // The original workspace is opened first on every start and must name the same account.
            self.legacy
                .store
                .bind_account(&self.legacy.credential_ref, &profile.fingerprint)?;
        }
        *target.account_cache.lock().await = None;
        let mut index = state.index.clone();
        for saved in &mut index.accounts {
            if let Some(meta) = state
                .managers
                .get(&saved.id)
                .and_then(|m| m.api.account_snapshot().profile)
            {
                if saved
                    .profile
                    .as_ref()
                    .map_or(true, |previous| previous.fingerprint == meta.fingerprint)
                {
                    saved.profile = Some(meta);
                }
            }
        }
        if let Some(saved) = index.accounts.iter_mut().find(|a| a.id == id) {
            saved.profile = Some(profile.clone());
        } else {
            index.accounts.push(Saved {
                id: id.clone(),
                profile: Some(profile.clone()),
                download_root: self.new_account_root(),
            });
        }
        // Keep ownership of private locks even if the later index fsync fails; retry can reuse it.
        state.managers.insert(id.clone(), target.clone());
        self.health
            .lock()
            .expect("account health poisoned")
            .remove(&id);
        self.activate(state, index, &id).await?;
        if std::env::var_os("QUARK_CREDENTIAL_EXPORT_DIR").is_some() {
            if let Err(error) = target.api.refresh_account_profile().await {
                tracing::warn!(%error, "new account credential export deferred");
            }
        }
        Ok(profile)
    }
    async fn metadata_api(&self, state: &PoolState, id: &str) -> Result<Arc<super::api::QuarkApi>> {
        if !state.index.accounts.iter().any(|a| a.id == id) {
            return Err(Error::NotFound);
        }
        if let Some(manager) = state.managers.get(id) {
            return Ok(manager.api.clone());
        }
        if id == LEGACY {
            return Ok(self.legacy.api.clone());
        }
        let path = self.root.join(id).join("session.json");
        if !storage::regular(&path)? {
            return Err(Error::NotFound);
        }
        self.legacy.api.fork_account(path).await
    }
    pub async fn refresh_metadata(&self, id: &str, expected: Option<&str>) -> Result<AccountView> {
        let (api, saved_profile) = {
            let state = self.state.read().await;
            check_expected(&state.index, expected)?;
            let api = self.metadata_api(&state, id).await?;
            let saved = state
                .index
                .accounts
                .iter()
                .find(|a| a.id == id)
                .ok_or(Error::NotFound)?;
            (api, saved.profile.clone())
        };
        let result = api.refresh_account_profile().await;
        let meta = api.account_snapshot();
        let matches = saved_profile.as_ref().map_or(true, |saved| {
            meta.profile
                .as_ref()
                .is_some_and(|p| p.fingerprint == saved.fingerprint)
        });
        let manager = {
            let state = self.state.read().await;
            state.managers.get(id).cloned()
        };
        if let Some(manager) = manager {
            *manager.account_cache.lock().await = None;
        }
        Ok(AccountView {
            state: if !matches {
                "mismatch"
            } else if !meta.has_session {
                "logged_out"
            } else if meta.expired {
                "expired"
            } else if result.is_err() {
                "unknown"
            } else {
                "logged_in"
            },
            profile: if matches { meta.profile } else { saved_profile },
            message: if !matches {
                Some("账号身份与已保存信息不一致，请重新登录原账号".into())
            } else {
                result.err().map(|e| e.to_string())
            },
        })
    }
    pub async fn set_phone_note(
        &self,
        id: &str,
        phone: &str,
        expected: Option<&str>,
    ) -> Result<AccountProfile> {
        let (api, saved_profile) = {
            let state = self.state.read().await;
            check_expected(&state.index, expected)?;
            let saved = state
                .index
                .accounts
                .iter()
                .find(|a| a.id == id)
                .ok_or(Error::NotFound)?;
            let api = self.metadata_api(&state, id).await?;
            (api, saved.profile.clone())
        };
        let metadata = api.account_snapshot();
        let fingerprint = saved_profile
            .as_ref()
            .or(metadata.profile.as_ref())
            .ok_or(Error::AccountRequired)?
            .fingerprint
            .clone();
        let profile = api.set_phone_note(&fingerprint, phone).await?;
        let manager = {
            let state = self.state.read().await;
            state.managers.get(id).cloned()
        };
        if let Some(manager) = manager {
            *manager.account_cache.lock().await = None;
        }
        Ok(profile)
    }
    pub async fn switch(&self, id: &str, expected: Option<&str>) -> Result<AccountsView> {
        let mut state = self.write_exclusive(expected).await?;
        self.load(&mut state, id).await?;
        if state.index.active_id != id {
            let index = state.index.clone();
            self.activate(&mut state, index, id).await?;
            for m in state.managers.values() {
                m.login.lock().await.take();
                m.sms.lock().await.take();
            }
        }
        drop(state);
        Ok(self.list().await)
    }
    pub async fn apply_qr(
        &self,
        id: &str,
        owner: &str,
        expected: Option<&str>,
    ) -> Result<LoginView> {
        let mut state = self.write_exclusive(expected).await?;
        let old = state
            .managers
            .get(&state.index.active_id)
            .ok_or(Error::Storage)?
            .clone();
        let candidate = old.qr_candidate(id, owner).await?;
        let profile = self.install(&mut state, candidate).await?;
        old.finish_pool_qr(id, profile).await
    }
    pub async fn apply_sms(
        &self,
        id: &str,
        owner: &str,
        expected: Option<&str>,
    ) -> Result<SmsView> {
        let mut state = self.write_exclusive(expected).await?;
        let old = state
            .managers
            .get(&state.index.active_id)
            .ok_or(Error::Storage)?
            .clone();
        let candidate = old.sms_candidate(id, owner).await?;
        let profile = self.install(&mut state, candidate).await?;
        old.finish_pool_sms(id, profile).await
    }
    pub async fn shutdown(&self) -> Result<()> {
        let _switch = self.switch_gate.lock().await;
        let state = self.state.write().await;
        let mut result = Ok(());
        for m in state.managers.values() {
            // Always stop the remaining writers if one manager fails.
            result = result.and(m.shutdown().await);
        }
        result
    }
}
