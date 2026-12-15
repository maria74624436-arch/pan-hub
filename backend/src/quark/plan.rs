use super::{
    api::QuarkApi,
    model::{safe_filename, valid_hash, Provider, ShareRef, SourceRef},
    Error, Result,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashSet};
use tokio_util::sync::CancellationToken;
use unicode_normalization::UnicodeNormalization;

/// Entries (files and directories) of a plan built by listing the tree page by page: shared
/// directories, and personal ones when the server-side scan is unavailable.
pub const MAX_ENTRIES: usize = 5000;
/// Listing requests for one such plan, including the walk to a shared directory. A tree of
/// `MAX_ENTRIES` entries needs one page per directory plus one per further 100 entries.
pub const MAX_PLAN_PAGES: usize = 1000;
/// Files of a personal directory planned from Quark's server-side scan (see `scan.rs`).
pub const MAX_SCAN_FILES: usize = 5000;
/// Total time for one server-side scan, including fetching its batches.
pub const SCAN_DEADLINE: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// Directories listed at once while walking a tree (each listing is a read-only page request;
/// measured on a 1750-entry share: 54 s serially, 15 s with four at once, no errors). Kept
/// modest to stay well clear of provider rate limits.
pub const LIST_CONCURRENCY: usize = 4;
/// Page and entry budgets shared by the concurrent listings of one walk.
struct WalkBudget {
    pages: std::sync::atomic::AtomicUsize,
    entries: std::sync::atomic::AtomicUsize,
}
impl WalkBudget {
    fn take_page(&self) -> Result<()> {
        use std::sync::atomic::Ordering;
        self.pages
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |p| p.checked_sub(1))
            .map(|_| ())
            .map_err(|_| {
                Error::Invalid(format!(
                    "directory scan exceeds {MAX_PLAN_PAGES}-page limit"
                ))
            })
    }
    fn add_entries(&self, n: usize) -> Result<()> {
        let total = self
            .entries
            .fetch_add(n, std::sync::atomic::Ordering::SeqCst)
            + n;
        if total > MAX_ENTRIES {
            return Err(Error::Invalid(format!(
                "directory exceeds {MAX_ENTRIES}-entry limit"
            )));
        }
        Ok(())
    }
    fn pages_used(&self) -> usize {
        MAX_PLAN_PAGES.saturating_sub(self.pages.load(std::sync::atomic::Ordering::SeqCst))
    }
}
/// Listing requests for locating one shared file.
pub const MAX_PAGES: usize = 200;
/// Pages of the parent listing searched for the selected directory (10,000 entries). Kept
/// apart from `MAX_ENTRIES`/`MAX_PAGES`: those bound the selected tree, not its siblings.
pub const MAX_LOOKUP_PAGES: u32 = 100;
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum DirectorySource {
    Personal {
        parent_id: String,
        remote_id: String,
    },
    Share {
        url: String,
        path: String,
    },
}
impl DirectorySource {
    pub fn validate(&self) -> Result<()> {
        match self {
            Self::Personal {
                parent_id,
                remote_id,
            } => {
                valid_id(parent_id)?;
                valid_id(remote_id)?;
            }
            Self::Share { url, path } => {
                ShareRef {
                    url: url.clone(),
                    path: path.clone(),
                }
                .pwd_id()?;
            }
        }
        Ok(())
    }
}
pub fn valid_id(value: &str) -> Result<()> {
    if value.is_empty() || value.len() > 256 || value.chars().any(char::is_control) {
        return Err(Error::Invalid("invalid opaque file ID".into()));
    }
    Ok(())
}
pub fn path_parts(path: &str) -> Result<Vec<&str>> {
    if path.is_empty() || path.len() > 4096 || path.split('/').count() > 32 {
        return Err(Error::Invalid("invalid relative output path".into()));
    }
    let parts: Vec<_> = path.split('/').collect();
    for part in &parts {
        safe_filename(part)?;
    }
    Ok(parts)
}
pub fn path_key(path: &str) -> String {
    path.nfc().collect::<String>().to_lowercase()
}
pub fn uuid(value: &str) -> bool {
    uuid::Uuid::parse_str(value)
        .map(|v| v.to_string() == value)
        .unwrap_or(false)
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct PlannedFile {
    pub task_id: String,
    pub path: String,
    pub source: SourceRef,
    pub size: u64,
    pub api_md5: Option<String>,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GroupPlan {
    pub version: u32,
    pub id: String,
    pub credential_ref: String,
    pub source: DirectorySource,
    pub root_name: String,
    pub directories: Vec<String>,
    pub files: Vec<PlannedFile>,
    pub created_at: i64,
}
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GroupTarget {
    pub id: String,
    pub path: String,
    pub expected_size: u64,
    pub api_md5: Option<String>,
}
impl GroupPlan {
    pub fn target(&self, file: &PlannedFile) -> GroupTarget {
        GroupTarget {
            id: self.id.clone(),
            path: format!("{}/{}", self.root_name, file.path),
            expected_size: file.size,
            api_md5: file.api_md5.clone(),
        }
    }
    pub fn total_bytes(&self) -> u64 {
        self.files.iter().map(|f| f.size).sum()
    }
    pub fn fingerprint(&self) -> String {
        hex::encode(Sha256::digest(
            serde_json::to_vec(self).expect("serializable group plan"),
        ))
    }
    pub fn validate(&self, account: &str) -> Result<()> {
        self.source.validate()?;
        safe_filename(&self.root_name)?;
        let oversized = match self.source {
            DirectorySource::Personal { .. } => {
                self.files.len() > MAX_SCAN_FILES || self.directories.len() > MAX_SCAN_FILES
            }
            DirectorySource::Share { .. } => {
                self.files.len() + self.directories.len() > MAX_ENTRIES
            }
        };
        if self.version != 1 || !uuid(&self.id) || self.credential_ref != account || oversized {
            return Err(Error::Invalid(
                "invalid group plan or account namespace".into(),
            ));
        }
        let mut paths = BTreeMap::new();
        let mut ids = HashSet::new();
        let mut task_ids = HashSet::new();
        let mut total = 0u64;
        paths.insert(".quark-group-owner".to_string(), false);
        for directory in &self.directories {
            path_parts(&format!("{}/{}", self.root_name, directory))?;
            path_parts(directory)?;
            if paths.insert(path_key(directory), true).is_some() {
                return Err(Error::Invalid("conflicting directory layout".into()));
            }
        }
        for file in &self.files {
            path_parts(&format!("{}/{}", self.root_name, file.path))?;
            path_parts(&file.path)?;
            valid_id(&file.source.remote_id)?;
            if !uuid(&file.task_id)
                || !task_ids.insert(&file.task_id)
                || !ids.insert(&file.source.remote_id)
                || paths.insert(path_key(&file.path), false).is_some()
                || file.source.credential_ref != account
                || file.size > 9_007_199_254_740_991
                || file.api_md5.as_ref().is_some_and(|s| !valid_hash(s, 32))
            {
                return Err(Error::Invalid(
                    "invalid group file or conflicting path".into(),
                ));
            }
            match (&self.source, &file.source.share) {
                (DirectorySource::Personal { .. }, None) => {}
                (DirectorySource::Share { url, path }, Some(s))
                    if &s.url == url && s.path == format!("{path}/{}", file.path) =>
                {
                    s.pwd_id()?;
                }
                _ => return Err(Error::Invalid("group file source mismatch".into())),
            }
            total = total
                .checked_add(file.size)
                .filter(|s| *s <= 9_007_199_254_740_991)
                .ok_or_else(|| Error::Invalid("group byte count exceeds supported range".into()))?;
        }
        for path in self
            .directories
            .iter()
            .chain(self.files.iter().map(|f| &f.path))
        {
            let parts = path_parts(path)?;
            for n in 1..parts.len() {
                if paths.get(&path_key(&parts[..n].join("/"))) != Some(&true) {
                    return Err(Error::Invalid(
                        "missing or conflicting parent directory".into(),
                    ));
                }
            }
        }
        Ok(())
    }
}
#[derive(Clone)]
pub(super) struct Node {
    pub fid: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    pub api_md5: Option<String>,
}
impl Node {
    pub(super) fn from_value(value: &serde_json::Value) -> Result<Self> {
        let fid = value
            .get("fid")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::Protocol("listing fid is not a string".into()))?;
        valid_id(fid)?;
        let name = value
            .get("file_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| Error::Protocol("listing has no filename".into()))?;
        safe_filename(name)?;
        let is_dir = value
            .get("dir")
            .and_then(|v| v.as_bool())
            .ok_or_else(|| Error::Protocol("listing dir is not boolean".into()))?;
        let size = if is_dir {
            0
        } else {
            value
                .get("size")
                .and_then(|v| v.as_u64())
                .filter(|s| *s <= 9_007_199_254_740_991)
                .ok_or_else(|| Error::Protocol("invalid file size in listing".into()))?
        };
        let api_md5 = match value.get("md5") {
            None | Some(serde_json::Value::Null) => None,
            Some(serde_json::Value::String(s)) if s.is_empty() => None,
            Some(serde_json::Value::String(s)) if valid_hash(s, 32) => Some(s.to_ascii_lowercase()),
            _ => return Err(Error::Protocol("invalid listing MD5".into())),
        };
        Ok(Self {
            fid: fid.into(),
            name: name.into(),
            is_dir,
            size,
            api_md5,
        })
    }
}
impl QuarkApi {
    pub async fn plan_directory(
        &self,
        source: DirectorySource,
        account: &str,
        cancel: &CancellationToken,
    ) -> Result<GroupPlan> {
        self.plan_directory_with(source, account, &|_| {}, cancel)
            .await
    }
    /// Plans `source`. A personal directory is scanned by Quark's server (up to
    /// `MAX_SCAN_FILES` files, empty directories omitted); if that service is unavailable, and
    /// for shared directories, the tree is listed page by page (up to `MAX_ENTRIES` entries).
    pub async fn plan_directory_with(
        &self,
        source: DirectorySource,
        account: &str,
        progress: super::scan::Progress<'_>,
        cancel: &CancellationToken,
    ) -> Result<GroupPlan> {
        source.validate()?;
        let mut personal_root = None;
        if let DirectorySource::Personal {
            parent_id,
            remote_id,
        } = &source
        {
            let root = self
                .find_personal_child(parent_id, remote_id, cancel)
                .await?;
            if !root.is_dir {
                return Err(Error::Invalid(
                    "directory preview requires a directory".into(),
                ));
            }
            if let Some(entries) = self
                .scan_directory(&root.fid, MAX_SCAN_FILES, SCAN_DEADLINE, progress, cancel)
                .await?
            {
                return plan_from_scan(source, root, entries, account);
            }
            personal_root = Some(root);
        }
        let mut budget = MAX_PLAN_PAGES;
        let access = match &source {
            DirectorySource::Share { url, path } => Some(
                self.share_access(
                    &ShareRef {
                        url: url.clone(),
                        path: path.clone(),
                    },
                    cancel,
                )
                .await?,
            ),
            _ => None,
        };
        if let Some(access) = &access {
            self.remember_share_access(access);
        }
        let root = match &source {
            DirectorySource::Personal { .. } => personal_root
                .take()
                .ok_or_else(|| Error::Invalid("selected directory not found in parent".into()))?,
            DirectorySource::Share { url, path } => Node::from_value(
                &self
                    .find_share_with_budget(
                        &ShareRef {
                            url: url.clone(),
                            path: path.clone(),
                        },
                        access.as_ref().unwrap(),
                        &mut budget,
                        cancel,
                    )
                    .await?,
            )?,
        };
        if !root.is_dir {
            return Err(Error::Invalid(
                "directory preview requires a directory".into(),
            ));
        }
        let mut plan = GroupPlan {
            version: 1,
            id: uuid::Uuid::new_v4().to_string(),
            credential_ref: account.into(),
            source: source.clone(),
            root_name: root.name,
            directories: vec![],
            files: vec![],
            created_at: chrono::Utc::now().timestamp(),
        };
        let walk = WalkBudget {
            pages: std::sync::atomic::AtomicUsize::new(budget),
            entries: std::sync::atomic::AtomicUsize::new(0),
        };
        // Breadth first: each level's directories are listed up to LIST_CONCURRENCY at once, in
        // order, and processed in that order once all of them arrived.
        let mut frontier = vec![(root.fid.clone(), String::new())];
        let mut seen = HashSet::from([root.fid]);
        let mut count = 0;
        while !frontier.is_empty() {
            use futures::{StreamExt, TryStreamExt};
            let (walk, access_ref) = (&walk, access.as_ref());
            let level: Vec<_> = futures::stream::iter(std::mem::take(&mut frontier))
                .map(|(fid, prefix)| async move {
                    let listed = self
                        .directory_children(&fid, access_ref, walk, cancel)
                        .await?;
                    Ok::<_, Error>((fid, prefix, listed))
                })
                .buffered(LIST_CONCURRENCY)
                .try_collect()
                .await?;
            for (fid, prefix, listed) in level {
                if let (Some(access), DirectorySource::Share { path: root, .. }) =
                    (&access, &source)
                {
                    // The children's downloads reuse this listing (and its file tokens) in memory.
                    let dir = if prefix.is_empty() {
                        root.clone()
                    } else {
                        format!("{root}/{prefix}")
                    };
                    self.remember_share_listing(access, &dir, &fid, listed.1);
                }
                for node in listed.0 {
                    if cancel.is_cancelled() {
                        return Err(Error::Cancelled);
                    }
                    count += 1;
                    if count > MAX_ENTRIES {
                        return Err(Error::Invalid(format!(
                            "directory exceeds {MAX_ENTRIES}-entry limit"
                        )));
                    }
                    if !seen.insert(node.fid.clone()) {
                        return Err(Error::Protocol(
                            "directory cycle or repeated remote ID".into(),
                        ));
                    }
                    let path = if prefix.is_empty() {
                        node.name.clone()
                    } else {
                        format!("{prefix}/{}", node.name)
                    };
                    path_parts(&path)?;
                    if node.is_dir {
                        plan.directories.push(path.clone());
                        frontier.push((node.fid, path));
                    } else {
                        let share = match &source {
                            DirectorySource::Share { url, path: root } => Some(ShareRef {
                                url: url.clone(),
                                path: format!("{root}/{path}"),
                            }),
                            _ => None,
                        };
                        plan.files.push(PlannedFile {
                            task_id: uuid::Uuid::new_v4().to_string(),
                            path,
                            source: SourceRef {
                                provider: Provider::Quark,
                                credential_ref: account.into(),
                                remote_id: node.fid,
                                share,
                            },
                            size: node.size,
                            api_md5: node.api_md5,
                        });
                    }
                }
            }
            progress(super::scan::ScanProgress {
                files: plan.files.len(),
                lists: walk.pages_used(),
            });
        }
        plan.directories
            .sort_by_key(|s| (s.matches('/').count(), path_key(s)));
        plan.files.sort_by_key(|f| path_key(&f.path));
        plan.validate(account)?;
        Ok(plan)
    }
    /// Pages through `parent` only until `fid` appears. Siblings are neither counted against
    /// the plan's entry limit nor validated, so a large or oddly named parent cannot block
    /// previewing a small directory inside it.
    async fn find_personal_child(
        &self,
        parent: &str,
        fid: &str,
        cancel: &CancellationToken,
    ) -> Result<Node> {
        for page in 1..=MAX_LOOKUP_PAGES {
            if cancel.is_cancelled() {
                return Err(Error::Cancelled);
            }
            let items = self.personal_page(parent, page, cancel).await?;
            if items.len() > 100 {
                return Err(Error::Protocol(
                    "directory page exceeds requested size".into(),
                ));
            }
            if let Some(item) = items
                .iter()
                .find(|item| item.get("fid").and_then(|v| v.as_str()) == Some(fid))
            {
                return Node::from_value(item);
            }
            if items.len() < 100 {
                return Err(Error::Invalid(
                    "selected directory not found in parent".into(),
                ));
            }
        }
        Err(Error::Invalid(
            "selected directory not found in the first 10000 entries of its parent".into(),
        ))
    }
    async fn directory_children(
        &self,
        parent: &str,
        access: Option<&super::share::ShareAccess>,
        walk: &WalkBudget,
        cancel: &CancellationToken,
    ) -> Result<(Vec<Node>, Vec<serde_json::Value>)> {
        let mut nodes = vec![];
        let mut raw = vec![];
        let mut ids = HashSet::new();
        let mut names = HashSet::new();
        for page in 1..=100 {
            walk.take_page()?;
            let items = match access {
                Some(a) => self.share_page(a, parent, page, cancel).await?,
                None => self.personal_page(parent, page, cancel).await?,
            };
            let length = items.len();
            if length > 100 {
                return Err(Error::Protocol(
                    "directory page exceeds requested size".into(),
                ));
            }
            walk.add_entries(length)?;
            for item in items {
                let node = Node::from_value(&item)?;
                if !ids.insert(node.fid.clone()) || !names.insert(path_key(&node.name)) {
                    return Err(Error::Protocol(
                        "listing repeats an ID or has conflicting names".into(),
                    ));
                }
                nodes.push(node);
                if access.is_some() {
                    raw.push(item);
                }
                if nodes.len() > MAX_ENTRIES {
                    return Err(Error::Invalid(format!(
                        "directory exceeds {MAX_ENTRIES}-entry limit"
                    )));
                }
            }
            if length < 100 {
                return Ok((nodes, raw));
            }
        }
        Err(Error::Invalid("directory exceeds 100-page limit".into()))
    }
}

#[derive(Deserialize)]
struct ScanEntry {
    fid: String,
    file_name: String,
    pdir_fid: String,
    #[serde(default)]
    file_type: Option<i64>,
    #[serde(default)]
    size: Option<u64>,
    relative_path: String,
    relative_path_fid: String,
    #[serde(default)]
    is_virtual_folder: bool,
}

/// `/a/b/` -> `["a", "b"]`; anything else is malformed.
fn scan_segments(value: &str) -> Result<Vec<&str>> {
    let inner = value
        .strip_prefix('/')
        .and_then(|v| v.strip_suffix('/'))
        .filter(|v| !v.is_empty())
        .ok_or_else(|| Error::Protocol("invalid scan relative path".into()))?;
    Ok(inner.split('/').collect())
}

/// Builds a plan from a server-side scan of `root`. Every file must lie under `root` through a
/// consistent chain of directory IDs and names; the scan's MD5 is not the download API's
/// identity hash, so planned files carry none.
pub(super) fn plan_from_scan(
    source: DirectorySource,
    root: Node,
    entries: Vec<serde_json::Value>,
    account: &str,
) -> Result<GroupPlan> {
    let mut plan = GroupPlan {
        version: 1,
        id: uuid::Uuid::new_v4().to_string(),
        credential_ref: account.into(),
        source,
        root_name: root.name,
        directories: vec![],
        files: vec![],
        created_at: chrono::Utc::now().timestamp(),
    };
    let mut file_ids = HashSet::new();
    // Directory fid -> (parent fid, name): one directory cannot appear under two identities.
    let mut dirs: std::collections::HashMap<String, (String, String)> =
        std::collections::HashMap::new();
    let mut directories = std::collections::BTreeSet::new();
    for value in entries {
        let entry: ScanEntry = serde_json::from_value(value)
            .map_err(|_| Error::Protocol("invalid directory scan entry".into()))?;
        valid_id(&entry.fid)?;
        if entry.is_virtual_folder {
            return Err(Error::Protocol("virtual folder in directory scan".into()));
        }
        if entry.file_type == Some(0) {
            // The scan reports files; a directory entry adds nothing beyond its children's paths.
            continue;
        }
        safe_filename(&entry.file_name)?;
        let size = entry
            .size
            .filter(|s| *s <= 9_007_199_254_740_991)
            .ok_or_else(|| Error::Protocol("invalid file size in directory scan".into()))?;
        let names = scan_segments(&entry.relative_path)?;
        let fids = scan_segments(&entry.relative_path_fid)?;
        if names.len() != fids.len()
            || fids[0] != root.fid
            || fids.last() != Some(&entry.pdir_fid.as_str())
        {
            return Err(Error::Protocol(
                "directory scan entry is outside the selected directory".into(),
            ));
        }
        for i in 1..fids.len() {
            valid_id(fids[i])?;
            safe_filename(names[i])?;
            let identity = (fids[i - 1].to_owned(), names[i].to_owned());
            match dirs.get(fids[i]) {
                Some(known) if known != &identity => {
                    return Err(Error::Protocol(
                        "directory scan reports one directory at two paths".into(),
                    ))
                }
                Some(_) => {}
                None => {
                    dirs.insert(fids[i].to_owned(), identity);
                }
            }
            directories.insert(names[1..=i].join("/"));
        }
        if !file_ids.insert(entry.fid.clone()) {
            return Err(Error::Protocol("directory scan repeats a file".into()));
        }
        let mut path = names[1..].join("/");
        if !path.is_empty() {
            path.push('/');
        }
        path.push_str(&entry.file_name);
        path_parts(&path)?;
        plan.files.push(PlannedFile {
            task_id: uuid::Uuid::new_v4().to_string(),
            path,
            source: SourceRef {
                provider: Provider::Quark,
                credential_ref: account.into(),
                remote_id: entry.fid,
                share: None,
            },
            size,
            api_md5: None,
        });
        if plan.files.len() > MAX_SCAN_FILES {
            return Err(Error::Invalid(format!(
                "directory exceeds {MAX_SCAN_FILES}-file limit"
            )));
        }
    }
    if dirs
        .keys()
        .any(|fid| file_ids.contains(fid) || *fid == root.fid)
    {
        return Err(Error::Protocol(
            "directory scan reuses an ID for a file and a directory".into(),
        ));
    }
    if directories.len() > MAX_SCAN_FILES {
        return Err(Error::Invalid(format!(
            "directory exceeds {MAX_SCAN_FILES}-subdirectory limit"
        )));
    }
    plan.directories = directories.into_iter().collect();
    plan.directories
        .sort_by_key(|s| (s.matches('/').count(), path_key(s)));
    plan.files.sort_by_key(|f| path_key(&f.path));
    plan.validate(account)?;
    Ok(plan)
}
