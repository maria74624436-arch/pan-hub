use super::{model::Record, plan::GroupPlan, Error, Result};
use serde::Serialize;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Default)]
struct GroupRegistry {
    groups: std::collections::BTreeMap<String, GroupPlan>,
    task_to_group: std::collections::HashMap<String, String>,
    /// Plans never change after creation; their fingerprints are computed once.
    fingerprints: std::collections::HashMap<String, String>,
}

pub struct Store {
    pub root: PathBuf,
    work: PathBuf,
    external_work: bool,
    // Kept open for the lifetime of the manager, including all workers.
    _lock: File,
    groups: std::sync::RwLock<GroupRegistry>,
    #[cfg(test)]
    fail_save: std::sync::atomic::AtomicBool,
    #[cfg(test)]
    fail_group_commit: std::sync::atomic::AtomicBool,
}
/// Holds unfinished downloads inside an output root; removed whenever it is empty.
pub(super) const PARTIAL_DIR: &str = ".quark-partial";
/// Serializes creating a partial file with removing that directory once empty. Accounts can
/// share an output root, so this covers every store of the process.
static PARTIALS: std::sync::Mutex<()> = std::sync::Mutex::new(());
fn partials_lock() -> std::sync::MutexGuard<'static, ()> {
    PARTIALS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}
/// Moves partial data between directories, copying it when they are on different disks or
/// mounts. The source goes last, so an interruption repeats the move.
pub(super) fn relocate_data(from: &Path, to: &Path, cancelled: impl Fn() -> bool) -> Result<()> {
    let parent = to.parent().ok_or(Error::Storage)?;
    let tmp = to.with_extension("part.tmp");
    let guard = partials_lock();
    private_dir(parent)?;
    for stale in [&tmp, to] {
        if regular(stale)? {
            fs::remove_file(stale)?;
        }
    }
    match fs::hard_link(from, to) {
        Ok(()) => drop(guard),
        Err(error) if error.raw_os_error() == Some(libc::EXDEV) => {
            let mut target = options().write(true).create_new(true).open(&tmp)?;
            drop(guard);
            let copied = (|| -> Result<()> {
                let mut source = options().read(true).open(from)?;
                let mut buffer = vec![0; 4 * 1024 * 1024];
                loop {
                    if cancelled() {
                        return Err(Error::Cancelled);
                    }
                    let n = source.read(&mut buffer)?;
                    if n == 0 {
                        break;
                    }
                    target.write_all(&buffer[..n])?;
                }
                target.sync_all()?;
                fs::rename(&tmp, to)?;
                Ok(())
            })();
            if copied.is_err() {
                let _ = fs::remove_file(&tmp);
            }
            copied?;
        }
        Err(error) => return Err(error.into()),
    }
    sync_dir(parent)?;
    fs::remove_file(from)?;
    sync_dir(from.parent().ok_or(Error::Storage)?)
}
#[path = "storage_layout.rs"]
mod layout;
pub(super) use layout::external_workspace;
fn options() -> OpenOptions {
    let mut options = OpenOptions::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    }
    options
}
pub fn exclusive_lock(path: &Path) -> Result<File> {
    lock_with_attempts(path, 1)
}
/// The download workspace lock. Tests reopen workspaces right after closing them while other
/// tests spawn child processes, which briefly share every open descriptor (until exec closes
/// them), so a just-released lock can still look held: under test it is retried for a second.
pub(super) fn workspace_lock(path: &Path) -> Result<File> {
    lock_with_attempts(path, if cfg!(test) { 40 } else { 1 })
}
fn lock_with_attempts(path: &Path, attempts: usize) -> Result<File> {
    if fs::symlink_metadata(path).is_ok() {
        regular(path)?;
    }
    let lock = options().read(true).write(true).create(true).open(path)?;
    #[cfg(not(unix))]
    let _ = attempts;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // The fixed lock inode is never replaced or deleted; process death releases ownership.
        for attempt in 1..=attempts {
            if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
                break;
            }
            if attempt == attempts {
                return Err(Error::Conflict(
                    "resource is owned by another process".into(),
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }
    Ok(lock)
}
pub fn regular(path: &Path) -> Result<bool> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => Ok(true),
        Ok(_) => Err(Error::Conflict(
            "non-regular file in download workspace".into(),
        )),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(_) => Err(Error::Storage),
    }
}
pub fn open_data(path: &Path) -> Result<File> {
    if !regular(path)? {
        return Err(Error::Integrity("checkpoint data is missing".into()));
    }
    Ok(options().read(true).write(true).open(path)?)
}
/// Opens a published file for rereading only.
pub fn open_published(path: &Path) -> Result<File> {
    if !regular(path)? {
        return Err(Error::Integrity("completed target is missing".into()));
    }
    Ok(options().read(true).open(path)?)
}
pub fn read_private(path: &Path) -> Result<Vec<u8>> {
    if !regular(path)? {
        return Err(Error::Storage);
    }
    let mut f = options().read(true).open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if f.metadata()?.permissions().mode() & 0o077 != 0 {
            return Err(Error::Invalid("session file must have mode 0600".into()));
        }
    }
    let mut bytes = Vec::new();
    f.read_to_end(&mut bytes)?;
    Ok(bytes)
}
pub fn sync_dir(path: &Path) -> Result<()> {
    File::open(path)?.sync_all()?;
    Ok(())
}
/// fsyncs every path (files or directories) from a few threads. On the FUSE/HDD workspace one
/// fsync costs tens of milliseconds, but concurrent fsyncs share journal commits, so syncing
/// thousands of task ledgers this way takes about a second instead of minutes.
pub(super) fn sync_paths(paths: &[PathBuf]) -> Result<()> {
    const THREADS: usize = 16;
    if paths.len() < 2 {
        for path in paths {
            File::open(path)?.sync_all()?;
        }
        return Ok(());
    }
    let chunk = paths.len().div_ceil(THREADS);
    std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || -> Result<()> {
                    for path in part {
                        File::open(path)?.sync_all()?;
                    }
                    Ok(())
                })
            })
            .collect();
        workers
            .into_iter()
            .try_for_each(|w| w.join().map_err(|_| Error::Storage)?)
    })
}
/// Writes a new private JSON file without syncing it; the caller syncs it before relying on it.
fn write_new_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(value).map_err(|_| Error::Storage)?;
    options()
        .write(true)
        .create_new(true)
        .open(path)?
        .write_all(&bytes)?;
    Ok(())
}
pub fn atomic_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().ok_or(Error::Storage)?;
    let tmp = parent.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let bytes = serde_json::to_vec(value).map_err(|_| Error::Storage)?;
        let mut f = options().write(true).create_new(true).open(&tmp)?;
        f.write_all(&bytes)?;
        f.sync_all()?;
        fs::rename(&tmp, path)?;
        sync_dir(parent)
    })();
    let _ = fs::remove_file(tmp);
    result
}
pub(super) fn private_dir(path: &Path) -> Result<()> {
    if !path.try_exists()? {
        fs::create_dir(path)?;
    }
    if !fs::symlink_metadata(path)?.is_dir() {
        return Err(Error::Storage);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
        if fs::metadata(path)?.permissions().mode() & 0o077 != 0 {
            return Err(Error::Invalid(
                "download workspace requires POSIX permissions".into(),
            ));
        }
    }
    Ok(())
}
impl Store {
    pub fn open(root: &Path) -> Result<Self> {
        Self::open_workspace(root, None, None)
    }
    /// Opens an output root that several accounts may share, with this account's own workspace
    /// under `base`.
    pub(super) fn open_shared(root: &Path, base: &Path, credential_ref: &str) -> Result<Self> {
        Self::open_workspace(root, Some(base), Some(credential_ref))
    }
    #[cfg(test)]
    pub(super) fn open_layout(root: &Path, base: Option<&Path>) -> Result<Self> {
        Self::open_workspace(root, base, None)
    }
    fn open_workspace(
        root: &Path,
        base: Option<&Path>,
        credential_ref: Option<&str>,
    ) -> Result<Self> {
        #[cfg(not(unix))]
        return Err(Error::Invalid(
            "native Quark storage currently requires POSIX".into(),
        ));
        fs::create_dir_all(root)?;
        let root = root.canonicalize()?;
        let (work, lock, external_work) = layout::workspace(&root, base, credential_ref)?;
        sync_dir(&work)?;
        sync_dir(&root)?;
        Ok(Self {
            root,
            work,
            external_work,
            _lock: lock,
            groups: std::sync::RwLock::new(GroupRegistry::default()),
            #[cfg(test)]
            fail_save: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_group_commit: std::sync::atomic::AtomicBool::new(false),
        })
    }
    pub fn task_dir(&self, id: &str) -> PathBuf {
        let registry = self.groups.read().expect("groups poisoned");
        if let Some(group_id) = registry.task_to_group.get(id) {
            return self
                .work
                .join("groups")
                .join(group_id)
                .join("tasks")
                .join(id);
        }
        self.work.join(id)
    }
    pub(super) fn external_work(&self) -> bool {
        self.external_work
    }
    /// Bytes of an unfinished download. An external workspace may be on another disk, so its
    /// partial files live in a hidden directory of the output root: they need the space there,
    /// and publication links them into place.
    pub fn data_path(&self, id: &str) -> PathBuf {
        let in_ledger = self.task_dir(id).join("data.part");
        // Data from before that directory existed; `stranded_data` moves it before it is used.
        if !self.external_work || fs::symlink_metadata(&in_ledger).is_ok() {
            return in_ledger;
        }
        self.partial_path(id)
    }
    fn partial_path(&self, id: &str) -> PathBuf {
        self.root.join(PARTIAL_DIR).join(format!("{id}.part"))
    }
    /// Where a task's data is and must be moved to, if it is still in an external ledger, from
    /// which it might not be publishable (hard links cannot cross disks or mounts).
    pub(super) fn stranded_data(&self, id: &str) -> Result<Option<(PathBuf, PathBuf)>> {
        let in_ledger = self.task_dir(id).join("data.part");
        Ok((self.external_work && regular(&in_ledger)?)
            .then(|| (in_ledger, self.partial_path(id))))
    }
    /// Drops a task's download data; the published file is another link and stays. Not synced:
    /// leftovers of a completed task are removed again at the next start.
    pub fn remove_data(&self, id: &str) -> Result<()> {
        let path = self.data_path(id);
        if regular(&path)? {
            fs::remove_file(&path)?;
        }
        self.prune_partials();
        Ok(())
    }
    /// Removes the partial directory when nothing is being downloaded.
    fn prune_partials(&self) {
        if self.external_work {
            let _guard = partials_lock();
            let _ = fs::remove_dir(self.root.join(PARTIAL_DIR));
        }
    }
    fn remove_partials<'a>(&self, ids: impl Iterator<Item = &'a str>) -> Result<()> {
        if !self.external_work {
            return Ok(());
        }
        for id in ids {
            let path = self.partial_path(id);
            for path in [path.with_extension("part.tmp"), path] {
                if regular(&path)? {
                    fs::remove_file(path)?;
                }
            }
        }
        self.prune_partials();
        Ok(())
    }
    #[cfg(test)]
    pub fn fail_next_save(&self) {
        self.fail_save
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub(super) fn take_fail_save(&self) -> bool {
        #[cfg(test)]
        {
            self.fail_save
                .swap(false, std::sync::atomic::Ordering::SeqCst)
        }
        #[cfg(not(test))]
        {
            false
        }
    }
    pub fn save(&self, r: &Record) -> Result<()> {
        if self.take_fail_save() {
            return Err(Error::Storage);
        }
        atomic_json(&self.task_dir(&r.id).join("task.json"), r)
    }
    /// `save` for many records at once, with the same per-file guarantee: each new ledger is
    /// durable before it atomically replaces the old one, and every replacement is durable when
    /// this returns. Syncs run concurrently (see `sync_paths`).
    pub fn save_batch(&self, records: &[Record]) -> Result<()> {
        if records.is_empty() {
            return Ok(());
        }
        if self.take_fail_save() {
            return Err(Error::Storage);
        }
        let mut staged: Vec<(PathBuf, PathBuf)> = Vec::with_capacity(records.len());
        let result = (|| {
            for r in records {
                let dir = self.task_dir(&r.id);
                let tmp = dir.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
                staged.push((tmp.clone(), dir));
                write_new_json(&tmp, r)?;
            }
            sync_paths(&staged.iter().map(|(t, _)| t.clone()).collect::<Vec<_>>())?;
            for (tmp, dir) in &staged {
                fs::rename(tmp, dir.join("task.json"))?;
            }
            sync_paths(&staged.iter().map(|(_, d)| d.clone()).collect::<Vec<_>>())
        })();
        for (tmp, _) in &staged {
            let _ = fs::remove_file(tmp);
        }
        result
    }
    pub async fn save_async(&self, r: &Record) -> Result<()> {
        if self.take_fail_save() {
            return Err(Error::Storage);
        }
        let path = self.task_dir(&r.id).join("task.json");
        let record = r.clone();
        tokio::task::spawn_blocking(move || atomic_json(&path, &record))
            .await
            .map_err(|_| Error::Storage)?
    }
    pub fn create(&self, r: &Record) -> Result<()> {
        let dir = self.task_dir(&r.id);
        fs::create_dir(&dir)?;
        private_dir(&dir)?;
        sync_dir(&self.work)?;
        self.save(r)
    }
    pub fn load(&self, id: &str, account: &str) -> Result<Record> {
        if uuid::Uuid::parse_str(id)
            .map(|i| i.to_string() != id)
            .unwrap_or(true)
        {
            return Err(Error::NotFound);
        }
        let dir = self.task_dir(id);
        if !fs::symlink_metadata(&dir)?.is_dir() {
            return Err(Error::Storage);
        }
        let path = dir.join("task.json");
        let r: Record = serde_json::from_slice(&read_private(&path)?)
            .map_err(|_| Error::Invalid("corrupt checkpoint; left untouched".into()))?;
        r.validate(account)?;
        if let Some(group) = &r.group {
            // Borrow the plan: cloning it per child makes loading a large group quadratic.
            self.with_group(&group.id, |plan| {
                let file = plan
                    .files
                    .iter()
                    .find(|f| f.task_id == id)
                    .ok_or_else(|| Error::Invalid("unregistered group task".into()))?;
                if group != &plan.target(file) || r.source != file.source {
                    return Err(Error::Invalid("group checkpoint differs from plan".into()));
                }
                Ok(())
            })??;
        } else if self.task_dir(id) != self.work.join(id) {
            return Err(Error::Invalid(
                "group checkpoint has no group binding".into(),
            ));
        }
        if r.id != id {
            return Err(Error::Invalid("checkpoint ID mismatch".into()));
        }
        Ok(r)
    }
    pub fn load_all(&self, account: &str) -> Result<Vec<Record>> {
        self.load_groups(account)?;
        let mut tasks = Vec::new();
        for plan in self.groups() {
            let records = plan
                .files
                .iter()
                .map(|file| self.load(&file.task_id, account))
                .collect::<Result<Vec<_>>>()?;
            if self.output_deleted_after_completion(&plan, &records)? {
                // Every file was published and the user then deleted the whole output tree.
                // Drop the group like an explicit delete.
                tracing::info!(
                    group = %plan.id,
                    files = records.len(),
                    "removing completed download group whose output directory was deleted"
                );
                self.remove_group(&plan.id)?;
                continue;
            }
            tasks.extend(records);
        }
        for entry in fs::read_dir(&self.work)? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name == "account.json" {
                self.account_binding()?;
                continue;
            }
            if name == "service.lock" || name == "groups" {
                continue;
            }
            if name.strip_prefix(".deleted-").is_some_and(|id| {
                uuid::Uuid::parse_str(id)
                    .map(|i| i.to_string() == id)
                    .unwrap_or(false)
            }) {
                continue;
            }
            // Unknown files are never deleted or interpreted as empty checkpoints.
            if self.task_dir(&name) != self.work.join(&name) {
                return Err(Error::Invalid("task ID collides with a group child".into()));
            }
            tasks.push(self.load(&name, account)?);
        }
        Ok(tasks)
    }
    pub fn create_data(&self, id: &str) -> Result<File> {
        let path = self.data_path(id);
        let parent = path.parent().ok_or(Error::Storage)?;
        let _guard = partials_lock();
        if self.external_work {
            private_dir(parent)?;
        }
        let file = options()
            .read(true)
            .write(true)
            .create_new(true)
            .open(&path)?;
        file.sync_all()?;
        sync_dir(parent)?;
        if self.external_work {
            sync_dir(&self.root)?;
        }
        Ok(file)
    }
    pub fn remove(&self, id: &str) -> Result<()> {
        if self.task_dir(id) != self.work.join(id) {
            return Err(Error::Conflict(
                "remove the directory group instead of a child task".into(),
            ));
        }
        // Tombstone directory rename is the deletion commit point. The final file stays untouched.
        let dir = self.task_dir(id);
        let tombstone = self.work.join(format!(".deleted-{id}"));
        fs::rename(&dir, &tombstone)?;
        sync_dir(&self.work)?;
        // Only known files are removed; unknown files are preserved for inspection.
        let cleanup = (|| -> Result<()> {
            self.remove_partials(std::iter::once(id))?;
            for name in ["data.part", "task.json"] {
                let path = tombstone.join(name);
                if regular(&path)? {
                    fs::remove_file(path)?;
                }
            }
            fs::remove_dir(&tombstone)?;
            sync_dir(&self.work)
        })();
        // The durable tombstone already removed the task. Cleanup may be retried by the operator.
        let _ = cleanup;
        Ok(())
    }
}

impl Store {
    pub fn groups(&self) -> Vec<GroupPlan> {
        self.groups
            .read()
            .expect("groups poisoned")
            .groups
            .values()
            .cloned()
            .collect()
    }
    /// Applies `f` to every group plan without cloning the plans.
    pub fn map_groups<T>(&self, f: impl FnMut(&GroupPlan) -> T) -> Vec<T> {
        self.groups
            .read()
            .expect("groups poisoned")
            .groups
            .values()
            .map(f)
            .collect()
    }
    pub fn with_group<T>(&self, id: &str, f: impl FnOnce(&GroupPlan) -> T) -> Result<T> {
        self.groups
            .read()
            .expect("groups poisoned")
            .groups
            .get(id)
            .map(f)
            .ok_or(Error::NotFound)
    }
    pub fn group(&self, id: &str) -> Result<GroupPlan> {
        self.groups
            .read()
            .expect("groups poisoned")
            .groups
            .get(id)
            .cloned()
            .ok_or(Error::NotFound)
    }
    fn load_groups(&self, account: &str) -> Result<()> {
        let root = self.work.join("groups");
        if !root.try_exists()? {
            return Ok(());
        }
        if !fs::symlink_metadata(&root)?.is_dir() {
            return Err(Error::Storage);
        }
        let mut groups = std::collections::BTreeMap::new();
        let mut fingerprints = std::collections::HashMap::new();
        let mut ids = std::collections::HashSet::new();
        let mut names = std::collections::HashSet::new();
        for entry in fs::read_dir(&root)? {
            let entry = entry?;
            let id = entry.file_name().to_string_lossy().into_owned();
            if [".staging-", ".deleted-"]
                .iter()
                .any(|prefix| id.strip_prefix(prefix).is_some_and(super::plan::uuid))
            {
                continue;
            }
            if !super::plan::uuid(&id) || !entry.file_type()?.is_dir() {
                return Err(Error::Invalid(
                    "unknown group metadata; left untouched".into(),
                ));
            }
            let plan: GroupPlan =
                serde_json::from_slice(&read_private(&entry.path().join("group.json"))?)
                    .map_err(|_| Error::Invalid("corrupt group plan; left untouched".into()))?;
            plan.validate(account)?;
            if plan.id != id || !names.insert(super::plan::path_key(&plan.root_name)) {
                return Err(Error::Invalid("duplicate group namespace".into()));
            }
            if !fs::symlink_metadata(entry.path().join("tasks"))?.is_dir() {
                return Err(Error::Storage);
            }
            let expected: std::collections::HashSet<_> =
                plan.files.iter().map(|f| f.task_id.clone()).collect();
            let actual: std::collections::HashSet<_> = fs::read_dir(entry.path().join("tasks"))?
                .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
                .collect::<std::io::Result<_>>()?;
            if expected != actual || expected.iter().any(|id| !ids.insert(id.clone())) {
                return Err(Error::Invalid(
                    "group child records are missing or unregistered".into(),
                ));
            }
            let output = self.root.join(&plan.root_name);
            let fingerprint = plan.fingerprint();
            let proof = entry.path().join("owner.json");
            if output_missing(&output)? {
                // The finished output tree was deleted or moved away. That must not stop the
                // whole service: the group still loads, each child's startup check reports its
                // file as missing, and ownership is checked again before anything is published.
                verify_owner(&proof, &plan.id, &fingerprint)?;
                tracing::warn!(group = %plan.id, "download group output directory is missing");
            } else if self.external_work {
                // Same for something else that took the name since, which is likely in a shared
                // root: this group's files are gone. It is not adopted: every later access checks
                // ownership again, so the children fail and nothing there is touched.
                verify_owner(&proof, &plan.id, &fingerprint)?;
                let foreign = !fs::symlink_metadata(&output)?.is_dir()
                    || match self.check_group_owner(&proof, &output, &plan.id, &fingerprint) {
                        Ok(()) => false,
                        Err(Error::Conflict(_)) => true,
                        Err(error) => return Err(error),
                    };
                if foreign {
                    tracing::warn!(group = %plan.id, "download group output name was reused");
                }
            } else {
                self.check_group_owner(&proof, &output, &plan.id, &fingerprint)?;
            }
            fingerprints.insert(id.clone(), fingerprint);
            groups.insert(id, plan);
        }
        let mut task_to_group = std::collections::HashMap::with_capacity(ids.len());
        for (group_id, plan) in &groups {
            for file in &plan.files {
                task_to_group.insert(file.task_id.clone(), group_id.clone());
            }
        }
        let mut registry = self.groups.write().expect("groups poisoned");
        registry.groups = groups;
        registry.task_to_group = task_to_group;
        registry.fingerprints = fingerprints;
        Ok(())
    }
    pub fn check_group_destination(&self, plan: &GroupPlan) -> Result<()> {
        let key = super::plan::path_key(&plan.root_name);
        // A group whose output directory was deleted still owns its name: a second group
        // there would make the next startup refuse the duplicate namespace.
        if self
            .groups
            .read()
            .expect("groups poisoned")
            .groups
            .values()
            .any(|g| super::plan::path_key(&g.root_name) == key)
        {
            return Err(Error::Conflict(
                "a download group already uses this directory name; remove that group first"
                    .into(),
            ));
        }
        for entry in fs::read_dir(&self.root)? {
            if super::plan::path_key(&entry?.file_name().to_string_lossy()) == key {
                return Err(Error::Conflict(
                    "directory destination already exists".into(),
                ));
            }
        }
        Ok(())
    }
    #[cfg(test)]
    pub fn fail_next_group_commit(&self) {
        self.fail_group_commit
            .store(true, std::sync::atomic::Ordering::SeqCst);
    }
    pub fn create_group(&self, plan: &GroupPlan, records: &[Record]) -> Result<()> {
        plan.validate(&plan.credential_ref)?;
        self.check_group_destination(plan)?;
        if records.len() != plan.files.len() {
            return Err(Error::Invalid("incomplete group initialization".into()));
        }
        let root = self.work.join("groups");
        private_dir(&root)?;
        sync_dir(&self.work)?;
        let stage = root.join(format!(".staging-{}", plan.id));
        fs::create_dir(&stage)?;
        private_dir(&stage)?;
        let tasks = stage.join("tasks");
        fs::create_dir(&tasks)?;
        private_dir(&tasks)?;
        atomic_json(&stage.join("group.json"), plan)?;
        let fingerprint = plan.fingerprint();
        atomic_json(
            &stage.join("owner.json"),
            &serde_json::json!({"group_id":plan.id,"plan_sha256":fingerprint}),
        )?;
        // The stage is invisible until its rename below, so its ledgers are written first and
        // synced together; none is relied upon before that commit.
        let mut written = Vec::with_capacity(records.len() * 2);
        for (record, file) in records.iter().zip(&plan.files) {
            record.validate(&plan.credential_ref)?;
            if record.id != file.task_id
                || record.source != file.source
                || record.group.as_ref() != Some(&plan.target(file))
            {
                return Err(Error::Invalid("group initialization mismatch".into()));
            }
            let dir = tasks.join(&record.id);
            fs::create_dir(&dir)?;
            private_dir(&dir)?;
            write_new_json(&dir.join("task.json"), record)?;
            written.push(dir.join("task.json"));
            written.push(dir);
        }
        sync_paths(&written)?;
        sync_dir(&tasks)?;
        sync_dir(&stage)?;
        // mkdir never replaces an existing output. Ownership is a hard link to durable private evidence.
        let output = self.root.join(&plan.root_name);
        fs::create_dir(&output)?;
        private_dir(&output)?;
        self.create_group_owner(&stage.join("owner.json"), &output)?;
        sync_dir(&output)?;
        sync_dir(&self.root)?;
        let mut created = std::collections::BTreeSet::new();
        for directory in &plan.directories {
            self.make_directory(&output, directory, &mut created)?;
        }
        sync_paths(&created.into_iter().collect::<Vec<_>>())?;
        #[cfg(test)]
        if self
            .fail_group_commit
            .swap(false, std::sync::atomic::Ordering::SeqCst)
        {
            return Err(Error::Storage);
        }
        fs::rename(&stage, root.join(&plan.id))?;
        sync_dir(&root)?;
        let mut registry = self.groups.write().expect("groups poisoned");
        for file in &plan.files {
            registry
                .task_to_group
                .insert(file.task_id.clone(), plan.id.clone());
        }
        registry.groups.insert(plan.id.clone(), plan.clone());
        registry.fingerprints.insert(plan.id.clone(), fingerprint);
        Ok(())
    }
    /// Creates `relative` under `root`, recording each parent whose entries changed in `dirty`;
    /// the caller syncs those parents together before the group commit.
    fn make_directory(
        &self,
        root: &Path,
        relative: &str,
        dirty: &mut std::collections::BTreeSet<PathBuf>,
    ) -> Result<()> {
        let mut path = root.to_path_buf();
        for part in super::plan::path_parts(relative)? {
            path.push(part);
            match fs::symlink_metadata(&path) {
                Ok(m) if m.is_dir() => {}
                Ok(_) => return Err(Error::Conflict("non-directory in planned output".into())),
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                    fs::create_dir(&path)?;
                    private_dir(&path)?;
                    dirty.insert(path.parent().ok_or(Error::Storage)?.to_path_buf());
                    dirty.insert(path.clone());
                }
                Err(_) => return Err(Error::Storage),
            }
        }
        Ok(())
    }
    pub fn output_path(&self, record: &Record) -> Result<PathBuf> {
        if let Some(target) = &record.group {
            // Borrow the plan and its cached fingerprint; each child publish checks ownership.
            let (output, fingerprint, relative) = {
                let registry = self.groups.read().expect("groups poisoned");
                let plan = registry.groups.get(&target.id).ok_or(Error::NotFound)?;
                let file = plan
                    .files
                    .iter()
                    .find(|f| f.task_id == record.id)
                    .ok_or_else(|| Error::Invalid("group child not registered".into()))?;
                if target != &plan.target(file) || record.source != file.source {
                    return Err(Error::Invalid("group output differs from plan".into()));
                }
                let fingerprint = registry
                    .fingerprints
                    .get(&target.id)
                    .cloned()
                    .unwrap_or_else(|| plan.fingerprint());
                (
                    self.root.join(&plan.root_name),
                    fingerprint,
                    file.path.clone(),
                )
            };
            if !fs::symlink_metadata(&output)?.is_dir() {
                return Err(Error::Conflict(
                    "group output directory was replaced".into(),
                ));
            }
            let proof = self.work.join("groups").join(&target.id).join("owner.json");
            self.check_group_owner(&proof, &output, &target.id, &fingerprint)?;
            let parts = super::plan::path_parts(&relative)?;
            let mut path = output;
            for part in &parts[..parts.len() - 1] {
                path.push(part);
                if !fs::symlink_metadata(&path)?.is_dir() {
                    return Err(Error::Conflict("unsafe output parent directory".into()));
                }
            }
            path.push(parts.last().ok_or(Error::Storage)?);
            Ok(path)
        } else {
            let identity = record
                .identity
                .as_ref()
                .ok_or_else(|| Error::Integrity("missing identity".into()))?;
            super::model::safe_filename(&identity.file_name)?;
            Ok(self.root.join(&identity.file_name))
        }
    }
    /// A finished group whose whole output directory is gone. Only for a workspace inside the
    /// output root: it was just read, so this is a deletion, not storage that is not mounted. An
    /// external workspace cannot tell, so its groups stay (as failed) until the user removes them.
    /// Groups with unfinished children are kept: their partial downloads are not discarded.
    fn output_deleted_after_completion(&self, plan: &GroupPlan, records: &[Record]) -> Result<bool> {
        Ok(!self.external_work
            && !records.is_empty()
            && records
                .iter()
                .all(|r| r.receipt.is_some() && r.status == super::model::Status::Completed)
            && output_missing(&self.root.join(&plan.root_name))?)
    }
    /// Whether `record` belongs to a group whose whole output directory no longer exists.
    pub fn group_output_missing(&self, record: &Record) -> Result<bool> {
        let Some(target) = &record.group else {
            return Ok(false);
        };
        let output = {
            let registry = self.groups.read().expect("groups poisoned");
            let plan = registry.groups.get(&target.id).ok_or(Error::NotFound)?;
            self.root.join(&plan.root_name)
        };
        output_missing(&output)
    }
    pub fn remove_group(&self, id: &str) -> Result<()> {
        let plan = self.group(id)?;
        let root = self.work.join("groups");
        let tomb = root.join(format!(".deleted-{id}"));
        fs::rename(root.join(id), &tomb)?;
        sync_dir(&root)?;
        {
            let mut registry = self.groups.write().expect("groups poisoned");
            registry.fingerprints.remove(id);
            if let Some(removed) = registry.groups.remove(id) {
                for file in &removed.files {
                    registry.task_to_group.remove(&file.task_id);
                }
            }
        }
        // A committed tombstone never comes back as a task. Unknown files are retained.
        let _ = (|| -> Result<()> {
            self.remove_partials(plan.files.iter().map(|file| file.task_id.as_str()))?;
            for file in &plan.files {
                let dir = tomb.join("tasks").join(&file.task_id);
                for name in ["task.json", "data.part"] {
                    let path = dir.join(name);
                    if regular(&path)? {
                        fs::remove_file(path)?;
                    }
                }
                fs::remove_dir(dir)?;
            }
            fs::remove_dir(tomb.join("tasks"))?;
            for name in ["group.json", "owner.json"] {
                let path = tomb.join(name);
                if regular(&path)? {
                    fs::remove_file(path)?;
                }
            }
            fs::remove_dir(&tomb)?;
            sync_dir(&root)
        })();
        Ok(())
    }
}
fn same_file(a: &Path, b: &Path) -> Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let a = fs::symlink_metadata(a)?;
        let b = fs::symlink_metadata(b)?;
        Ok(a.is_file() && b.is_file() && a.ino() == b.ino() && a.dev() == b.dev())
    }
    #[cfg(not(unix))]
    {
        let _ = (a, b);
        Err(Error::Storage)
    }
}

/// Error reason for a group child whose whole output directory no longer exists.
pub const GROUP_OUTPUT_MISSING: &str = "group output directory is missing";
/// Whether a group's output directory is gone (nothing at all at that path, not even a link).
fn output_missing(output: &Path) -> Result<bool> {
    match fs::symlink_metadata(output) {
        Ok(_) => Ok(false),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.into()),
    }
}
fn verify_owner(path: &Path, plan_id: &str, fingerprint: &str) -> Result<()> {
    let value: serde_json::Value = serde_json::from_slice(&read_private(path)?)
        .map_err(|_| Error::Invalid("invalid group owner evidence".into()))?;
    if value != serde_json::json!({"group_id":plan_id,"plan_sha256":fingerprint}) {
        return Err(Error::Integrity("group plan fingerprint mismatch".into()));
    }
    Ok(())
}

/// Atomic first creation, without replacing an operator's existing private file.
pub fn create_json(path: &Path, value: &impl Serialize) -> Result<()> {
    let parent = path.parent().ok_or(Error::Storage)?;
    let tmp = parent.join(format!(".{}.tmp", uuid::Uuid::new_v4()));
    let result = (|| {
        let bytes = serde_json::to_vec(value).map_err(|_| Error::Storage)?;
        let mut file = options().write(true).create_new(true).open(&tmp)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
        fs::hard_link(&tmp, path)?;
        sync_dir(parent)
    })();
    let _ = fs::remove_file(tmp);
    result
}
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct AccountBinding {
    version: u32,
    credential_ref: String,
    fingerprint: String,
}
impl Store {
    pub fn account_binding(&self) -> Result<Option<(String, String)>> {
        Self::read_account_binding(&self.work)
    }

    pub(super) fn read_account_binding(work: &Path) -> Result<Option<(String, String)>> {
        let path = work.join("account.json");
        if !regular(&path)? {
            return Ok(None);
        }
        let value: AccountBinding = serde_json::from_slice(&read_private(&path)?)
            .map_err(|_| Error::Invalid("corrupt account binding; left untouched".into()))?;
        if value.version != 1
            || value.credential_ref.is_empty()
            || !super::model::valid_hash(&value.fingerprint, 64)
        {
            return Err(Error::Invalid("invalid account binding".into()));
        }
        Ok(Some((value.credential_ref, value.fingerprint)))
    }
    /// Forgets which account owns this workspace, after its tasks were removed.
    pub fn unbind_account(&self) -> Result<()> {
        let path = self.work.join("account.json");
        if regular(&path)? {
            fs::remove_file(&path)?;
            sync_dir(&self.work)?;
        }
        Ok(())
    }
    pub fn bind_account(&self, credential_ref: &str, fingerprint: &str) -> Result<()> {
        if !super::model::valid_hash(fingerprint, 64) {
            return Err(Error::Invalid("invalid account fingerprint".into()));
        }
        atomic_json(
            &self.work.join("account.json"),
            &AccountBinding {
                version: 1,
                credential_ref: credential_ref.into(),
                fingerprint: fingerprint.into(),
            },
        )
    }
}
