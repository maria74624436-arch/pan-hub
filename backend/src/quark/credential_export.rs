//! Optional, private credential snapshots for local consumers. No task policy lives here.
use super::{account::AccountProfile, storage, Error, Result};
use serde::Serialize;
use serde_json::Value;
use std::{
    fs::File,
    path::{Path, PathBuf},
};

pub(super) struct ExportLease {
    _file: File,
}
fn directory() -> Option<PathBuf> {
    std::env::var_os("QUARK_CREDENTIAL_EXPORT_DIR").map(PathBuf::from)
}
fn lock(root: &Path, profile: &AccountProfile) -> Result<File> {
    profile.validate()?;
    storage::private_dir(root)?;
    storage::exclusive_lock(&root.join(format!("{}.lock", profile.fingerprint)))
}
// The caller retains this lease until the local session is cleared. A consumer holding a
// shared lease makes logout fail promptly, rather than acknowledging logout before its POST.
pub(super) fn revoke(profile: Option<&AccountProfile>) -> Result<Option<ExportLease>> {
    let Some((root, profile)) = directory().zip(profile) else {
        return Ok(None);
    };
    revoke_at(&root, profile).map(Some)
}
fn revoke_at(root: &Path, profile: &AccountProfile) -> Result<ExportLease> {
    let file = lock(root, profile).map_err(|error| match error {
        Error::Conflict(_) => Error::Conflict("账号正被外部任务使用，请稍后再退出或移除".into()),
        error => error,
    })?;
    let path = root.join(format!("{}.json", profile.fingerprint));
    match std::fs::remove_file(path) {
        Ok(()) => storage::sync_dir(root)?,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    Ok(ExportLease { _file: file })
}
#[derive(Serialize)]
struct Credential<'a> {
    version: u8,
    fingerprint: &'a str,
    nickname: &'a str,
    verified_at: i64,
    mobile_kps: &'a str,
}
pub(super) fn publish(profile: &AccountProfile, info: &Value) {
    let Some(root) = directory() else { return };
    if let Err(error) = publish_at(&root, profile, info) {
        // Export failures never invalidate a valid login or prevent the download service starting.
        tracing::warn!(%error, "local credential export unavailable");
    }
}
fn publish_at(root: &Path, profile: &AccountProfile, info: &Value) -> Result<()> {
    let _lease = match lock(root, profile) {
        Ok(file) => file,
        Err(Error::Conflict(_)) => return Ok(()), // Consumer is using the current snapshot.
        Err(error) => return Err(error),
    };
    let kps = info
        .pointer("/data/mobilekps")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty() && s.len() <= 2048)
        .ok_or_else(|| {
            Error::Protocol("account response has no exportable mobile credential".into())
        })?;
    storage::atomic_json(
        &root.join(format!("{}.json", profile.fingerprint)),
        &Credential {
            version: 1,
            fingerprint: &profile.fingerprint,
            nickname: &profile.nickname,
            verified_at: profile.verified_at,
            mobile_kps: kps,
        },
    )
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_export_excludes_cookies_and_revocation_coordinates_with_consumers() {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::PermissionsExt;
        let root = tempfile::tempdir().unwrap();
        let p = AccountProfile {
            fingerprint: "a".repeat(64),
            nickname: "Alice".into(),
            verified_at: 1,
            membership: None,
            phone: None,
            avatar_url: None,
        };
        let info = serde_json::json!({"data":{"mobilekps":"encrypted-mobile-credential"},"cookie":"must-not-export"});
        publish_at(root.path(), &p, &info).unwrap();
        let path = root.path().join(format!("{}.json", p.fingerprint));
        let value = std::fs::read_to_string(&path).unwrap();
        assert!(!value.contains("must-not-export"));
        assert!(!value.contains("cookie"));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let reader = File::open(root.path().join(format!("{}.lock", p.fingerprint))).unwrap();
        assert_eq!(
            unsafe { libc::flock(reader.as_raw_fd(), libc::LOCK_SH | libc::LOCK_NB) },
            0
        );
        assert!(matches!(
            revoke_at(root.path(), &p),
            Err(Error::Conflict(_))
        ));
        assert!(path.exists());
        drop(reader);
        let _lease = revoke_at(root.path(), &p).unwrap();
        assert!(!path.exists());
    }
}
