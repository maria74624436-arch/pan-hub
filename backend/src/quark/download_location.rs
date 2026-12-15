//! Location changes replace an empty manager under the account write lease.
//! Existing files are never moved, adopted or removed.
use super::{AccountPool, Index, LEGACY};
use crate::quark::{
    manager::Manager,
    storage::{self, Store},
    Error, Result,
};
use serde::Serialize;
use std::{
    fs,
    path::{Component, Path, PathBuf},
    sync::Arc,
};

#[derive(Serialize)]
pub struct DownloadLocation {
    pub path: PathBuf,
    pub allowed_root: Option<PathBuf>,
    pub can_change: bool,
}

fn overlaps(a: &Path, b: &Path) -> bool {
    a.starts_with(b) || b.starts_with(a)
}

impl AccountPool {
    fn default_download_root(&self, id: &str) -> PathBuf {
        if id == LEGACY {
            self.legacy.store.root.clone()
        } else {
            self.root.join(id).join("downloads")
        }
    }

    fn validate_location(&self, path: &Path) -> Result<()> {
        let allowed = self
            .location_root
            .as_deref()
            .ok_or_else(|| Error::Invalid("管理员尚未配置可选下载目录".into()))?;
        if !path.is_absolute()
            || !path.starts_with(allowed)
            || path.as_os_str().len() > 4096
            || path.components().any(|part| match part {
                Component::RootDir => false,
                Component::Normal(name) => name == ".quark-work",
                _ => true,
            })
        {
            return Err(Error::Invalid("下载位置必须位于允许的挂载目录内".into()));
        }
        // Check every existing component, including ancestors: canonicalization alone
        // would accept links back into the mount and leave a mutable alias in the index.
        let mut current = PathBuf::new();
        for part in path.components() {
            current.push(part.as_os_str());
            match fs::symlink_metadata(&current) {
                Ok(meta) if !meta.is_dir() => {
                    return Err(Error::Invalid("下载位置不能包含符号链接或普通文件".into()));
                }
                Ok(_) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    }

    pub(super) fn validate_locations(&self, index: &Index) -> Result<()> {
        if let Some(root) = &self.location_root {
            if !root.is_dir()
                || overlaps(root, &self.root)
                || overlaps(root, &self.legacy.store.root)
            {
                return Err(Error::Invalid(
                    "可选下载目录必须与账号存储及原下载目录分离".into(),
                ));
            }
        }
        for account in &index.accounts {
            let Some(path) = &account.download_root else {
                continue;
            };
            self.validate_location(path)?;
            for other in &index.accounts {
                if account.id != other.id
                    && overlaps(
                        path,
                        other
                            .download_root
                            .as_deref()
                            .unwrap_or(&self.default_download_root(&other.id)),
                    )
                {
                    return Err(Error::Conflict("下载位置与其他账号的目录重叠".into()));
                }
            }
        }
        Ok(())
    }

    pub async fn download_location(&self, expected: Option<&str>) -> Result<DownloadLocation> {
        let active = self.active(expected).await?;
        Ok(DownloadLocation {
            path: active.store.root.clone(),
            allowed_root: self.location_root.clone(),
            can_change: self.location_root.is_some()
                && active.entries.lock().await.is_empty()
                && active.store.groups().is_empty(),
        })
    }

    pub async fn set_download_location(
        &self,
        path: PathBuf,
        expected: Option<&str>,
    ) -> Result<DownloadLocation> {
        let mut state = self.write_exclusive(expected).await?;
        self.validate_location(&path)?;
        let id = state.index.active_id.clone();
        let old = state.managers.get(&id).ok_or(Error::Storage)?.clone();
        if path != old.store.root {
            if !old.entries.lock().await.is_empty() || !old.store.groups().is_empty() {
                return Err(Error::Conflict(
                    "请先清空当前账号的下载任务，再修改默认目录；已下载文件会保留".into(),
                ));
            }
            let mut index = state.index.clone();
            index
                .accounts
                .iter_mut()
                .find(|a| a.id == id)
                .ok_or(Error::Storage)?
                .download_root = Some(path.clone());
            self.validate_locations(&index)?;
            // Verify binding and emptiness before Manager::open can recover checkpoints.
            let store = Store::open(&path)?;
            let binding = old.store.account_binding()?;
            let destination_binding = store.account_binding()?;
            if destination_binding.is_some() && destination_binding != binding {
                return Err(Error::Conflict("该目录已绑定其他账号".into()));
            }
            if !store.load_all(&old.credential_ref)?.is_empty() || !store.groups().is_empty() {
                return Err(Error::Conflict(
                    "目标目录含有下载任务，请选择其他目录".into(),
                ));
            }
            if let Some((key, fingerprint)) = binding {
                store.bind_account(&key, &fingerprint)?;
            }
            drop(store);
            let mut manager = Manager::open_with_workers(
                &path,
                old.api.clone(),
                old.credential_ref.clone(),
                old.runtime().configured_file_workers,
                old.runtime().range_workers,
            )
            .await?;
            let inner = Arc::get_mut(&mut manager).ok_or(Error::Storage)?;
            if let Some(fingerprint) = old.pinned_account.get() {
                let _ = inner.pinned_account.set(fingerprint.clone());
            }
            inner.sms_rate = old.sms_rate.clone();
            inner.share_links = old.share_links.clone();
            inner.captcha_solver = old.captcha_solver.clone();
            storage::atomic_json(&self.root.join("accounts.json"), &index)?;
            state.index = index;
            state.managers.insert(id, manager);
            // Closes old WebSockets and prevents retained handles from starting work.
            old.shutdown().await?;
            self.changed.send_modify(|version| *version += 1);
        }
        drop(state);
        self.download_location(expected).await
    }
}
