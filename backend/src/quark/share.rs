use super::{
    api::{QuarkApi, Ticket},
    model::{ShareRef, SourceRef},
    Error, Result,
};
use reqwest::Method;
use serde_json::{json, Value};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(super) struct ShareAccess {
    pwd_id: String,
    stoken: String,
}

/// How long a share authorization and the listings fetched with it are reused by downloads.
const SHARE_CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_CACHED_SHARES: usize = 8;
/// Per share: enough for every directory of a maximal plan.
const MAX_CACHED_LISTINGS: usize = super::plan::MAX_ENTRIES + 64;

/// In-memory only (never persisted): lets the files of one shared directory reuse a single
/// authorization, the walked ancestor directories and their parent's listing instead of
/// re-authorizing and re-listing every ancestor from the share root for every file.
#[derive(Default)]
pub(super) struct ShareCache {
    shares: HashMap<String, CachedShare>,
}
struct CachedShare {
    access: ShareAccess,
    created: Instant,
    /// Share-relative directory path -> directory fid.
    dirs: HashMap<String, String>,
    /// Directory fid -> complete validated listing (items carry `share_fid_token`).
    listings: HashMap<String, Arc<Vec<Value>>>,
}
impl ShareCache {
    fn live(&mut self, pwd_id: &str) -> Option<&mut CachedShare> {
        if self
            .shares
            .get(pwd_id)
            .is_some_and(|s| s.created.elapsed() >= SHARE_CACHE_TTL)
        {
            self.shares.remove(pwd_id);
        }
        self.shares.get_mut(pwd_id)
    }
    fn insert(&mut self, access: ShareAccess) {
        self.shares
            .retain(|_, s| s.created.elapsed() < SHARE_CACHE_TTL);
        if self.shares.len() >= MAX_CACHED_SHARES {
            if let Some(oldest) = self
                .shares
                .iter()
                .min_by_key(|(_, s)| s.created)
                .map(|(k, _)| k.clone())
            {
                self.shares.remove(&oldest);
            }
        }
        self.shares.insert(
            access.pwd_id.clone(),
            CachedShare {
                access,
                created: Instant::now(),
                dirs: HashMap::new(),
                listings: HashMap::new(),
            },
        );
    }
}

impl QuarkApi {
    pub async fn resolve_source(
        &self,
        source: &SourceRef,
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        match &source.share {
            Some(share) => self.resolve_share(share, false, cancel).await,
            None => self.resolve(&source.remote_id, cancel).await,
        }
    }
    /// Used after the CDN rejected a ticket: never reuses a cached share authorization/listing.
    pub async fn resolve_source_fresh(
        &self,
        source: &SourceRef,
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        match &source.share {
            Some(share) => self.resolve_share(share, true, cancel).await,
            None => self.resolve(&source.remote_id, cancel).await,
        }
    }
    fn share_cache(&self) -> std::sync::MutexGuard<'_, ShareCache> {
        self.share_cache.lock().expect("share cache poisoned")
    }
    /// A directory scan's authorization serves the downloads that immediately follow it.
    pub(super) fn remember_share_access(&self, access: &ShareAccess) {
        self.share_cache().insert(access.clone());
    }
    /// A scan's complete, validated listing of directory `fid` (share-relative `path`), so the
    /// following downloads need neither walk nor re-list it.
    pub(super) fn remember_share_listing(
        &self,
        access: &ShareAccess,
        path: &str,
        fid: &str,
        items: Vec<Value>,
    ) {
        let mut cache = self.share_cache();
        if let Some(s) = cache
            .live(&access.pwd_id)
            .filter(|s| s.access.stoken == access.stoken)
        {
            if s.listings.len() >= MAX_CACHED_LISTINGS {
                s.listings.clear();
            }
            s.dirs.insert(path.to_owned(), fid.to_owned());
            s.listings.insert(fid.to_owned(), Arc::new(items));
        }
    }
    pub(super) fn forget_shares(&self) {
        self.share_cache().shares.clear();
    }
    /// The cached listing entry for a share-relative file path, if its parent is cached under
    /// this authorization. Never fetches.
    fn cached_share_file(&self, access: &ShareAccess, path: &str) -> Option<Value> {
        let (parent, name) = path.rsplit_once('/')?;
        let mut cache = self.share_cache();
        let s = cache
            .live(&access.pwd_id)
            .filter(|s| s.access.stoken == access.stoken)?;
        let fid = s.dirs.get(parent)?;
        let item = exact_child(s.listings.get(fid)?, name).ok()?;
        (item.get("dir").and_then(Value::as_bool) == Some(false)
            && item
                .get("share_fid_token")
                .and_then(Value::as_str)
                .is_some_and(|t| !t.is_empty()))
        .then_some(item)
    }
    /// One share-download request for the requested file plus cached mates.
    pub(super) async fn resolve_share_batch(
        &self,
        share: &ShareRef,
        mates: &[&SourceRef],
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        let mut used_cache = false;
        let (current, access) = self
            .find_share_cached(share, &mut used_cache, cancel)
            .await?;
        let mut items = vec![current];
        let mut picked = Vec::new();
        for mate in mates {
            let Some(mate_share) = &mate.share else {
                continue;
            };
            if mate_share.pwd_id().ok() != Some(access.pwd_id.as_str()) {
                continue;
            }
            if let Some(item) = self.cached_share_file(&access, &mate_share.path) {
                if item.get("fid").and_then(Value::as_str) == Some(mate.remote_id.as_str()) {
                    items.push(item);
                    picked.push(*mate);
                }
            }
        }
        let mut tickets = self.share_download_many(&items, &access, cancel).await?;
        let first = tickets.remove(0)?;
        for (mate, ticket) in picked.into_iter().zip(tickets) {
            if let Ok(ticket) = ticket {
                self.cache_ticket(mate, ticket);
            }
        }
        Ok(first)
    }
    pub(super) async fn share_access(
        &self,
        share: &ShareRef,
        cancel: &CancellationToken,
    ) -> Result<ShareAccess> {
        let pwd_id = share.pwd_id()?;
        let passcode = self.share_passcode(pwd_id, cancel).await?;
        // Tokens never enter a checkpoint. Downloads may reuse this briefly in memory
        // (ShareCache); a CDN-rejected ticket always reauthorizes.
        let auth = self.request_to(Method::POST, "/1/clouddrive/share/sharepage/token", &[],
            Some(json!({"pwd_id":pwd_id,"passcode":passcode,"support_visit_limit_private_share":true})),
            true, false, cancel).await?;
        let stoken = auth
            .get("stoken")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| Error::Protocol("share authorization returned no token".into()))?;
        Ok(ShareAccess {
            pwd_id: pwd_id.into(),
            stoken: stoken.into(),
        })
    }
    pub(super) async fn share_page(
        &self,
        access: &ShareAccess,
        parent: &str,
        page: u32,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        let data = self
            .request_listing(
                "/1/clouddrive/share/sharepage/detail",
                &[
                    ("pwd_id", access.pwd_id.clone()),
                    ("stoken", access.stoken.clone()),
                    ("pdir_fid", parent.into()),
                    ("ver", "2".into()),
                    ("force", "0".into()),
                    ("_page", page.to_string()),
                    ("_size", "100".into()),
                    ("_fetch_total", "1".into()),
                    ("_sort", "file_type:asc,file_name:asc".into()),
                ],
                true,
                cancel,
            )
            .await?;
        data.get("list")
            .and_then(Value::as_array)
            .filter(|v| v.len() <= 100)
            .cloned()
            .ok_or_else(|| Error::Protocol("invalid share listing".into()))
    }
    pub(super) async fn find_share(
        &self,
        share: &ShareRef,
        access: &ShareAccess,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        let mut budget = super::plan::MAX_PAGES;
        self.find_share_with_budget(share, access, &mut budget, cancel)
            .await
    }
    pub(super) async fn find_share_with_budget(
        &self,
        share: &ShareRef,
        access: &ShareAccess,
        budget: &mut usize,
        cancel: &CancellationToken,
    ) -> Result<Value> {
        share.pwd_id()?;
        let mut current = json!({"fid":"0","dir":true});
        for name in share.path.split('/') {
            if current.get("dir").and_then(Value::as_bool) != Some(true) {
                return Err(Error::Invalid(
                    "intermediate share component is not a directory".into(),
                ));
            }
            let parent = current
                .get("fid")
                .and_then(Value::as_str)
                .ok_or_else(|| Error::Protocol("share directory has no string fid".into()))?;
            let items = self.share_listing(access, parent, budget, cancel).await?;
            current = exact_child(&items, name)?;
        }
        Ok(current)
    }
    /// Every page of one share directory, validated. A changed/repeating listing fails instead
    /// of searching forever or guessing a file.
    async fn share_listing(
        &self,
        access: &ShareAccess,
        parent: &str,
        budget: &mut usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<Value>> {
        let mut all = Vec::new();
        let mut seen = HashSet::new();
        for page in 1..=100u32 {
            if *budget == 0 {
                return Err(Error::Invalid(
                    "share lookup exceeds listing-page budget".into(),
                ));
            }
            *budget -= 1;
            let items = self.share_page(access, parent, page, cancel).await?;
            let full = items.len() >= 100;
            for item in items {
                let fid = item
                    .get("fid")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && s.len() <= 256 && !s.chars().any(char::is_control))
                    .ok_or_else(|| Error::Protocol("share listing fid is not a string".into()))?;
                if item.get("file_name").and_then(Value::as_str).is_none() {
                    return Err(Error::Protocol("share listing has no filename".into()));
                }
                if item.get("dir").and_then(Value::as_bool).is_none()
                    || !seen.insert(fid.to_owned())
                {
                    return Err(Error::Protocol(
                        "share listing is invalid or repeated during pagination".into(),
                    ));
                }
                all.push(item);
            }
            if !full {
                return Ok(all);
            }
        }
        Err(Error::Invalid(
            "share directory exceeds 100-page limit".into(),
        ))
    }
    /// Walks `share.path` reusing cached ancestors and listings. `used_cache` reports whether
    /// any cached state was involved, so a failure can be retried fresh.
    async fn find_share_cached(
        &self,
        share: &ShareRef,
        used_cache: &mut bool,
        cancel: &CancellationToken,
    ) -> Result<(Value, ShareAccess)> {
        let pwd_id = share.pwd_id()?;
        let cached = self.share_cache().live(pwd_id).map(|s| s.access.clone());
        *used_cache = cached.is_some();
        let access = match cached {
            Some(access) => access,
            None => {
                let access = self.share_access(share, cancel).await?;
                self.share_cache().insert(access.clone());
                access
            }
        };
        let parts: Vec<&str> = share.path.split('/').collect();
        let mut budget = super::plan::MAX_PAGES;
        let mut parent = "0".to_string();
        let mut current = Value::Null;
        for (index, name) in parts.iter().enumerate() {
            let last = index + 1 == parts.len();
            let dir_path = parts[..=index].join("/");
            if !last {
                let hit = self
                    .share_cache()
                    .live(pwd_id)
                    .filter(|s| s.access.stoken == access.stoken)
                    .and_then(|s| s.dirs.get(&dir_path).cloned());
                if let Some(fid) = hit {
                    *used_cache = true;
                    parent = fid;
                    continue;
                }
            }
            let hit = self
                .share_cache()
                .live(pwd_id)
                .filter(|s| s.access.stoken == access.stoken)
                .and_then(|s| s.listings.get(&parent).cloned());
            let items = match hit {
                Some(items) => {
                    *used_cache = true;
                    items
                }
                None => {
                    let items = Arc::new(
                        self.share_listing(&access, &parent, &mut budget, cancel)
                            .await?,
                    );
                    if let Some(s) = self
                        .share_cache()
                        .live(pwd_id)
                        .filter(|s| s.access.stoken == access.stoken)
                    {
                        if s.listings.len() >= MAX_CACHED_LISTINGS {
                            s.listings.clear();
                        }
                        s.listings.insert(parent.clone(), items.clone());
                    }
                    items
                }
            };
            current = exact_child(&items, name)?;
            if !last {
                if current.get("dir").and_then(Value::as_bool) != Some(true) {
                    return Err(Error::Invalid(
                        "intermediate share component is not a directory".into(),
                    ));
                }
                parent = current
                    .get("fid")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Protocol("share directory has no string fid".into()))?
                    .to_owned();
                if let Some(s) = self
                    .share_cache()
                    .live(pwd_id)
                    .filter(|s| s.access.stoken == access.stoken)
                {
                    s.dirs.insert(dir_path, parent.clone());
                }
            }
        }
        Ok((current, access))
    }
    async fn resolve_share(
        &self,
        share: &ShareRef,
        fresh: bool,
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        let pwd_id = share.pwd_id()?.to_owned();
        if fresh {
            self.share_cache().shares.remove(&pwd_id);
        }
        match self.resolve_share_once(share, cancel).await {
            Ok(ticket) => Ok(ticket),
            Err((error, used_cache)) if used_cache && !matches!(error, Error::Cancelled) => {
                // Cached state may be stale (expired token, renamed directory): retry once from
                // the share root with a new authorization before reporting the failure.
                self.share_cache().shares.remove(&pwd_id);
                self.resolve_share_once(share, cancel)
                    .await
                    .map_err(|(e, _)| e)
            }
            Err((error, _)) => Err(error),
        }
    }
    async fn resolve_share_once(
        &self,
        share: &ShareRef,
        cancel: &CancellationToken,
    ) -> std::result::Result<Ticket, (Error, bool)> {
        let mut used_cache = false;
        let (current, access) = self
            .find_share_cached(share, &mut used_cache, cancel)
            .await
            .map_err(|e| (e, used_cache))?;
        self.share_download(&current, &access, cancel)
            .await
            .map_err(|e| (e, used_cache))
    }
    async fn share_download(
        &self,
        current: &Value,
        access: &ShareAccess,
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        self.share_download_many(std::slice::from_ref(current), access, cancel)
            .await?
            .remove(0)
    }
    /// One request for every listed file. The outer error is the request itself (or an invalid
    /// first entry); each file's own ticket/identity check is reported separately, in order.
    async fn share_download_many(
        &self,
        items: &[Value],
        access: &ShareAccess,
        cancel: &CancellationToken,
    ) -> Result<Vec<Result<Ticket>>> {
        let pwd_id = &access.pwd_id;
        let stoken = &access.stoken;
        let mut fids = Vec::with_capacity(items.len());
        let mut tokens = Vec::with_capacity(items.len());
        for current in items {
            if current.get("dir").and_then(Value::as_bool) != Some(false) {
                return Err(Error::Invalid("share path must identify one file".into()));
            }
            fids.push(
                current
                    .get("fid")
                    .and_then(Value::as_str)
                    .ok_or_else(|| Error::Protocol("share file has no string fid".into()))?,
            );
            tokens.push(
                current
                    .get("share_fid_token")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty())
                    .ok_or_else(|| Error::Protocol("share file has no download token".into()))?,
            );
        }
        let data = self
            .request_to(
                Method::POST,
                "/1/clouddrive/file/share/download",
                &[("sys", "win32".into()), ("ve", "2.5.56".into())],
                Some(json!({"fids":fids,"pwd_id":pwd_id,"stoken":stoken,"fids_token":tokens})),
                false,
                true,
                cancel,
            )
            .await?;
        let mut out = Vec::with_capacity(items.len());
        for (current, fid) in items.iter().zip(&fids) {
            out.push(match self.ticket(&data, fid, cancel).await {
                Ok(ticket)
                    if current.get("size").and_then(Value::as_u64)
                        != Some(ticket.identity.size)
                        || current.get("file_name").and_then(Value::as_str)
                            != Some(ticket.identity.file_name.as_str()) =>
                {
                    Err(Error::Integrity(
                        "share listing and download identity disagree".into(),
                    ))
                }
                other => other,
            });
        }
        Ok(out)
    }
}

fn exact_child(items: &[Value], name: &str) -> Result<Value> {
    let mut matched = None;
    for item in items {
        if item.get("file_name").and_then(Value::as_str) == Some(name) {
            if matched.is_some() {
                return Err(Error::Invalid("share path is ambiguous".into()));
            }
            matched = Some(item.clone());
        }
    }
    matched.ok_or_else(|| Error::Invalid("exact share path was not found".into()))
}
