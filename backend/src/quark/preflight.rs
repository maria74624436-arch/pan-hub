//! Read-only checks run before opening an existing Quark deployment inside the main process.
//!
//! The merged service only takes over data that a previous Quark deployment already created.
//! Opening the pool would otherwise create an empty session, an account index or a workspace
//! when a mount is missing, so every expected file and directory is checked here first.
//! Nothing in this module creates, locks, renames or writes anything.
use sha2::{Digest, Sha256};
use std::{
    fs,
    os::unix::ffi::OsStrExt,
    path::{Path, PathBuf},
};

use super::{
    accounts::{Index, LEGACY as LEGACY_ID},
    api::QuarkApi,
    storage::Store,
};

/// Paths taken from the operator's environment.
#[derive(Debug, Clone)]
pub struct PreflightConfig {
    pub session: PathBuf,
    pub account_key: String,
    pub download_root: PathBuf,
    pub accounts_root: PathBuf,
    pub locations_root: Option<PathBuf>,
    pub work_root: Option<PathBuf>,
}

/// A failed check. `reason()` is a fixed, user-facing description without paths or secrets;
/// `detail` carries the path for the server log only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightError {
    pub kind: PreflightErrorKind,
    pub detail: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreflightErrorKind {
    SessionMissing,
    AccountsRootMissing,
    AccountIndexMissing,
    AccountIndexInvalid,
    DownloadRootMissing,
    LocationsRootMissing,
    WorkRootMissing,
    WorkRootWithoutLocations,
    AccountDirectoryMissing,
    AccountSessionMissing,
    AccountDownloadRootMissing,
    WorkspaceMissing,
    WorkspaceConflict,
    BindingInvalid,
    Unreadable,
}

impl PreflightError {
    fn new(kind: PreflightErrorKind, path: &Path) -> Self {
        Self {
            kind,
            detail: path.display().to_string(),
        }
    }

    pub fn reason(&self) -> &'static str {
        use PreflightErrorKind::*;
        match self.kind {
            SessionMissing => "夸克会话文件缺失",
            AccountsRootMissing => "夸克账号目录缺失",
            AccountIndexMissing => "夸克账号索引缺失",
            AccountIndexInvalid => "夸克账号索引格式无效",
            DownloadRootMissing => "夸克原下载目录缺失",
            LocationsRootMissing => "夸克可选下载根目录缺失",
            WorkRootMissing => "夸克外置工作目录缺失",
            WorkRootWithoutLocations => "设置了外置工作目录但未设置可选下载根目录",
            AccountDirectoryMissing => "夸克账号私有目录缺失",
            AccountSessionMissing => "夸克账号会话文件缺失",
            AccountDownloadRootMissing => "夸克账号下载目录缺失",
            WorkspaceMissing => "夸克任务账本目录缺失",
            BindingInvalid => "夸克账号绑定缺失或与索引不符",
            WorkspaceConflict => "夸克下载目录同时存在内置和外置两套账本",
            Unreadable => "夸克数据不可读",
        }
    }
}

impl std::fmt::Display for PreflightError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} ({})", self.reason(), self.detail)
    }
}

/// Result of a successful preflight, for the startup log.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PreflightReport {
    pub accounts: usize,
    pub active_id: String,
    /// Slots whose workspace does not exist yet and that Quark itself creates on open
    /// (only the built-in slot after it was removed in the UI).
    pub empty_slots: Vec<String>,
}

/// Run every check. Stops at the first failure.
pub fn run(cfg: &PreflightConfig) -> Result<PreflightReport, PreflightError> {
    use PreflightErrorKind::*;

    regular_file(&cfg.session, SessionMissing)?;
    directory(&cfg.accounts_root, AccountsRootMissing)?;
    let index_path = cfg.accounts_root.join("accounts.json");
    regular_file(&index_path, AccountIndexMissing)?;
    directory(&cfg.download_root, DownloadRootMissing)?;
    if let Some(locations) = &cfg.locations_root {
        directory(locations, LocationsRootMissing)?;
    }
    if let Some(work) = &cfg.work_root {
        if cfg.locations_root.is_none() {
            return Err(PreflightError::new(WorkRootWithoutLocations, work));
        }
        directory(work, WorkRootMissing)?;
    }

    let bytes = super::storage::read_private(&index_path)
        .map_err(|_| PreflightError::new(Unreadable, &index_path))?;
    let index: Index = serde_json::from_slice(&bytes)
        .map_err(|_| PreflightError::new(AccountIndexInvalid, &index_path))?;
    index
        .validate()
        .map_err(|_| PreflightError::new(AccountIndexInvalid, &index_path))?;

    let original = QuarkApi::stored_account_meta(&cfg.session)
        .map_err(|_| PreflightError::new(Unreadable, &cfg.session))?;
    let mut empty_slots = Vec::new();
    for saved in &index.accounts {
        let placeholder = saved.id == LEGACY_ID
            && saved.profile.is_none()
            && !original.has_session
            && original.profile.is_none();
        let fingerprint = saved.profile.as_ref().map(|p| p.fingerprint.as_str());
        // The original manager is always opened first, even after a location change.
        if saved.id == LEGACY_ID && saved.download_root.is_some() {
            check_workspace(
                &cfg.download_root,
                cfg,
                &cfg.account_key,
                fingerprint,
                placeholder,
            )?;
        }
        let root = if saved.id == LEGACY_ID {
            saved
                .download_root
                .clone()
                .unwrap_or_else(|| cfg.download_root.clone())
        } else {
            let directory_path = cfg.accounts_root.join(&saved.id);
            directory(&directory_path, AccountDirectoryMissing)?;
            let session = directory_path.join("session.json");
            regular_file(&session, AccountSessionMissing)?;
            QuarkApi::stored_account_meta(&session)
                .map_err(|_| PreflightError::new(Unreadable, &session))?;
            saved
                .download_root
                .clone()
                .unwrap_or_else(|| directory_path.join("downloads"))
        };
        directory(&root, AccountDownloadRootMissing)?;
        let key = if saved.id == LEGACY_ID {
            cfg.account_key.clone()
        } else {
            format!("quark:{}", saved.id)
        };
        if !check_workspace(&root, cfg, &key, fingerprint, placeholder)? {
            empty_slots.push(saved.id.clone());
        }
    }
    Ok(PreflightReport {
        accounts: index.accounts.len(),
        active_id: index.active_id,
        empty_slots,
    })
}

/// Mirrors `storage_layout::configured_base` and `storage_layout::workspace` without creating
/// anything: an output root under the locations root keeps its ledger in
/// `QUARK_WORK_ROOT/<sha256(canonical root)>`, every other root in `<root>/.quark-work`.
fn check_workspace(
    root: &Path,
    cfg: &PreflightConfig,
    key: &str,
    fingerprint: Option<&str>,
    placeholder: bool,
) -> Result<bool, PreflightError> {
    use PreflightErrorKind::*;
    let canonical = root
        .canonicalize()
        .map_err(|_| PreflightError::new(PreflightErrorKind::Unreadable, root))?;
    let legacy = workspace_dir(root.join(".quark-work"))?;
    let external = match (&cfg.work_root, &cfg.locations_root) {
        (Some(work), Some(locations)) => {
            let locations = locations
                .canonicalize()
                .map_err(|_| PreflightError::new(PreflightErrorKind::Unreadable, locations))?;
            if canonical.starts_with(&locations) {
                let work = work
                    .canonicalize()
                    .map_err(|_| PreflightError::new(PreflightErrorKind::Unreadable, work))?;
                let path = work.join(hex::encode(Sha256::digest(
                    canonical.as_os_str().as_bytes(),
                )));
                workspace_dir(path)?
            } else {
                None
            }
        }
        _ => None,
    };
    let work = match (legacy, external) {
        (Some(_), Some(_)) => return Err(PreflightError::new(WorkspaceConflict, root)),
        (None, None) if placeholder => return Ok(false),
        (None, None) => return Err(PreflightError::new(WorkspaceMissing, root)),
        (Some(path), None) | (None, Some(path)) => path,
    };
    let invalid = || PreflightError::new(BindingInvalid, &work.join("account.json"));
    match Store::read_account_binding(&work).map_err(|_| invalid())? {
        Some((owner, id)) if owner == key && fingerprint == Some(id.as_str()) => Ok(true),
        None if placeholder => Ok(true),
        _ => Err(invalid()),
    }
}

fn workspace_dir(path: PathBuf) -> Result<Option<PathBuf>, PreflightError> {
    match fs::symlink_metadata(&path) {
        Ok(meta) if meta.is_dir() => {
            directory(&path, PreflightErrorKind::WorkspaceMissing)?;
            Ok(Some(path))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        _ => Err(PreflightError::new(PreflightErrorKind::Unreadable, &path)),
    }
}

fn regular_file(path: &Path, missing: PreflightErrorKind) -> Result<(), PreflightError> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => fs::File::open(path)
            .map(|_| ())
            .map_err(|_| PreflightError::new(PreflightErrorKind::Unreadable, path)),
        Ok(_) => Err(PreflightError::new(missing, path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(PreflightError::new(missing, path))
        }
        Err(_) => Err(PreflightError::new(PreflightErrorKind::Unreadable, path)),
    }
}

/// Directories may be bind mounts or links created by the operator (README: accounts/ and
/// downloads/ are links onto the storage disk), so symlinks to directories are accepted.
fn directory(path: &Path, missing: PreflightErrorKind) -> Result<(), PreflightError> {
    match fs::metadata(path) {
        Ok(meta) if meta.is_dir() => fs::read_dir(path)
            .map(|_| ())
            .map_err(|_| PreflightError::new(PreflightErrorKind::Unreadable, path)),
        Ok(_) => Err(PreflightError::new(missing, path)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            Err(PreflightError::new(missing, path))
        }
        Err(_) => Err(PreflightError::new(PreflightErrorKind::Unreadable, path)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use PreflightErrorKind::*;

    use crate::quark::storage::atomic_json;
    use serde_json::json;

    fn profile(id: &str) -> serde_json::Value {
        json!({"nickname":"x","verified_at":0,"fingerprint":id})
    }

    fn bind(work: &Path, key: &str, id: &str) {
        atomic_json(
            &work.join("account.json"),
            &json!({"version":1,"credential_ref":key,"fingerprint":id}),
        )
        .unwrap();
    }

    fn index(cfg: &PreflightConfig, active: &str, accounts: serde_json::Value) {
        atomic_json(
            &cfg.accounts_root.join("accounts.json"),
            &json!({"version":1,"active_id":active,"accounts":accounts}),
        )
        .unwrap();
    }

    struct Fixture {
        _dir: tempfile::TempDir,
        cfg: PreflightConfig,
    }

    /// A deployment with the built-in account only, using the legacy in-root workspace.
    fn deployment() -> Fixture {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        let session = base.join("private/web-session.json");
        fs::create_dir_all(session.parent().unwrap()).unwrap();
        atomic_json(&session, &json!({})).unwrap();
        let download_root = base.join("downloads");
        fs::create_dir_all(download_root.join(".quark-work")).unwrap();
        let accounts_root = base.join("accounts");
        fs::create_dir_all(&accounts_root).unwrap();
        let cfg = PreflightConfig {
            session,
            download_root,
            accounts_root,
            account_key: "quark:test".into(),
            locations_root: None,
            work_root: None,
        };
        let id = "aa".repeat(32);
        bind(
            &cfg.download_root.join(".quark-work"),
            &cfg.account_key,
            &id,
        );
        index(
            &cfg,
            "default",
            json!([{"id":"default","profile":profile(&id)}]),
        );
        Fixture { cfg, _dir: dir }
    }

    #[test]
    fn original_workspace_is_checked_even_after_relocation() {
        let f = deployment();
        let moved = f._dir.path().join("moved");
        let id = "aa".repeat(32);
        fs::create_dir_all(moved.join(".quark-work")).unwrap();
        bind(&moved.join(".quark-work"), &f.cfg.account_key, &id);
        index(
            &f.cfg,
            "default",
            json!([{"id":"default","profile":profile(&id),"download_root":moved}]),
        );
        run(&f.cfg).unwrap();
        fs::remove_dir_all(f.cfg.download_root.join(".quark-work")).unwrap();
        let before = snapshot(f._dir.path());
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkspaceMissing);
        assert_eq!(snapshot(f._dir.path()), before);
    }

    #[test]
    fn invalid_workspace_type_or_binding_is_rejected() {
        let f = deployment();
        let work = f.cfg.download_root.join(".quark-work");
        bind(&work, "wrong", &"aa".repeat(32));
        assert_eq!(run(&f.cfg).unwrap_err().kind, BindingInvalid);
        bind(&work, &f.cfg.account_key, &"bb".repeat(32));
        assert_eq!(run(&f.cfg).unwrap_err().kind, BindingInvalid);
        fs::remove_dir_all(&work).unwrap();
        fs::write(&work, "").unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, Unreadable);
    }

    fn snapshot(root: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            for entry in fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path.clone());
                }
                out.push(path);
            }
        }
        out.sort();
        out
    }

    #[test]
    fn accepts_existing_deployment_without_writing() {
        let f = deployment();
        let before = snapshot(f._dir.path());
        let report = run(&f.cfg).unwrap();
        assert_eq!(report.accounts, 1);
        assert_eq!(report.active_id, "default");
        assert_eq!(snapshot(f._dir.path()), before);
    }

    #[test]
    fn missing_session_or_index_fails_and_creates_nothing() {
        let f = deployment();
        fs::remove_file(&f.cfg.session).unwrap();
        let before = snapshot(f._dir.path());
        assert_eq!(run(&f.cfg).unwrap_err().kind, SessionMissing);
        assert_eq!(snapshot(f._dir.path()), before);

        let f = deployment();
        fs::remove_file(f.cfg.accounts_root.join("accounts.json")).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, AccountIndexMissing);
        assert!(!f.cfg.accounts_root.join("accounts.json").exists());
    }

    #[test]
    fn empty_mount_is_rejected() {
        let f = deployment();
        fs::remove_dir_all(&f.cfg.download_root).unwrap();
        fs::create_dir_all(&f.cfg.download_root).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkspaceMissing);
    }

    #[test]
    fn invalid_index_is_rejected() {
        let f = deployment();
        let index = f.cfg.accounts_root.join("accounts.json");
        for body in [
            "not json",
            r#"{"version":2,"active_id":"default","accounts":[{"id":"default"}]}"#,
            r#"{"version":1,"active_id":"other","accounts":[{"id":"default"}]}"#,
            r#"{"version":1,"active_id":"default","accounts":[{"id":"default"},{"id":"../x"}]}"#,
        ] {
            fs::write(&index, body).unwrap();
            assert_eq!(run(&f.cfg).unwrap_err().kind, AccountIndexInvalid, "{body}");
        }
    }

    #[test]
    fn saved_account_needs_its_directory_session_and_workspace() {
        let f = deployment();
        let id = "ab".repeat(32);
        index(
            &f.cfg,
            "default",
            json!([{"id":"default","profile":profile(&"aa".repeat(32))},{"id":id,"profile":profile(&id)}]),
        );
        assert_eq!(run(&f.cfg).unwrap_err().kind, AccountDirectoryMissing);
        let account = f.cfg.accounts_root.join(&id);
        fs::create_dir_all(account.join("downloads")).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, AccountSessionMissing);
        atomic_json(&account.join("session.json"), &json!({})).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkspaceMissing);
        fs::create_dir_all(account.join("downloads/.quark-work")).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, BindingInvalid);
        bind(
            &account.join("downloads/.quark-work"),
            &format!("quark:{id}"),
            &id,
        );
        assert!(run(&f.cfg).is_ok());
    }

    #[test]
    fn removed_builtin_slot_may_have_no_workspace() {
        let f = deployment();
        let id = "cd".repeat(32);
        let account = f.cfg.accounts_root.join(&id);
        fs::create_dir_all(account.join("downloads/.quark-work")).unwrap();
        atomic_json(&account.join("session.json"), &json!({})).unwrap();
        fs::remove_dir_all(f.cfg.download_root.join(".quark-work")).unwrap();
        bind(
            &account.join("downloads/.quark-work"),
            &format!("quark:{id}"),
            &id,
        );
        index(
            &f.cfg,
            &id,
            json!([{"id":"default","profile":null},{"id":id,"profile":profile(&id)}]),
        );
        assert_eq!(
            run(&f.cfg).unwrap().empty_slots,
            vec!["default".to_string()]
        );
        atomic_json(&f.cfg.session, &json!({"cookie":"test"})).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkspaceMissing);
    }

    #[test]
    fn external_workspace_is_found_and_conflicts_are_rejected() {
        let mut f = deployment();
        let base = f._dir.path().to_path_buf();
        let locations = base.join("storage/downloads");
        let work = base.join("storage/.quark-native");
        let output = locations.join("movies");
        fs::create_dir_all(&output).unwrap();
        fs::create_dir_all(&work).unwrap();
        f.cfg.locations_root = Some(locations);
        f.cfg.work_root = Some(work.clone());
        let id = "ef".repeat(32);
        let account = f.cfg.accounts_root.join(&id);
        fs::create_dir_all(&account).unwrap();
        atomic_json(&account.join("session.json"), &json!({})).unwrap();
        index(
            &f.cfg,
            &id,
            json!([{"id":"default","profile":profile(&"aa".repeat(32))},{"id":id,"profile":profile(&id),"download_root":output}]),
        );
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkspaceMissing);
        let canonical = output.canonicalize().unwrap();
        let external = work
            .canonicalize()
            .unwrap()
            .join(hex::encode(Sha256::digest(
                canonical.as_os_str().as_bytes(),
            )));
        fs::create_dir_all(&external).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, BindingInvalid);
        bind(&external, &format!("quark:{id}"), &id);
        assert!(run(&f.cfg).is_ok());
        fs::create_dir_all(output.join(".quark-work")).unwrap();
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkspaceConflict);
    }

    #[test]
    fn work_root_requires_locations_root() {
        let mut f = deployment();
        f.cfg.work_root = Some(f._dir.path().join("work"));
        assert_eq!(run(&f.cfg).unwrap_err().kind, WorkRootWithoutLocations);
    }
}
