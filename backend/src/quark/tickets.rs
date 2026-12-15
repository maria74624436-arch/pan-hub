//! Batched ticket resolution. One download-API call resolves the requested file plus a few of
//! the files queued right behind it in the same directory run; the extra tickets live only in
//! memory, briefly, and are taken (used once) by those files when they reach preparation.
use super::{
    api::{QuarkApi, Ticket},
    model::SourceRef,
    Error, Result,
};
use reqwest::Method;
use serde_json::json;
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        MutexGuard,
    },
    time::Duration,
};
use tokio_util::sync::CancellationToken;

/// Files resolved by one download-API request (the requester plus up to RESOLVE_BATCH-1 mates).
pub const RESOLVE_BATCH: usize = 10;
/// A batched ticket not taken within this time is discarded and its file resolves on its own.
const TICKET_CACHE_TTL: Duration = Duration::from_secs(300);
const MAX_CACHED_TICKETS: usize = 256;

#[derive(Default)]
pub(super) struct TicketCache {
    tickets: HashMap<String, Ticket>,
}

fn key(source: &SourceRef) -> Option<String> {
    if source.remote_id.is_empty() {
        return None;
    }
    match &source.share {
        None => Some(format!("p\n{}", source.remote_id)),
        Some(share) => Some(format!(
            "s\n{}\n{}\n{}",
            share.pwd_id().ok()?,
            share.path,
            source.remote_id
        )),
    }
}

/// The files spawned together for one directory run, in plan order. A file is "claimed" once it
/// starts resolving itself or once an earlier file includes it in a batch, so no file is
/// requested twice by the same run.
pub(super) struct Lineup {
    sources: Vec<SourceRef>,
    claimed: Vec<AtomicBool>,
}
impl Lineup {
    pub(super) fn new(sources: Vec<SourceRef>) -> Self {
        let claimed = sources.iter().map(|_| AtomicBool::new(false)).collect();
        Self { sources, claimed }
    }
    pub(super) fn claim(&self, index: usize) {
        if let Some(flag) = self.claimed.get(index) {
            flag.store(true, Ordering::SeqCst);
        }
    }
    /// Claims and returns up to `max` unclaimed files following `index`.
    pub(super) fn mates(&self, index: usize, max: usize) -> Vec<SourceRef> {
        let mut out = Vec::new();
        for (source, flag) in self.sources.iter().zip(&self.claimed).skip(index + 1) {
            if out.len() >= max {
                break;
            }
            if !flag.swap(true, Ordering::SeqCst) {
                out.push(source.clone());
            }
        }
        out
    }
}

impl QuarkApi {
    fn tickets(&self) -> MutexGuard<'_, TicketCache> {
        self.ticket_cache.lock().expect("ticket cache poisoned")
    }
    /// Drops every in-memory ticket and share authorization (account logout/replacement).
    pub(super) fn forget_download_caches(&self) {
        self.tickets().tickets.clear();
        self.forget_shares();
    }
    pub(super) fn has_cached_ticket(&self, source: &SourceRef) -> bool {
        key(source).is_some_and(|k| {
            self.tickets()
                .tickets
                .get(&k)
                .is_some_and(|t| t.issued.elapsed() < TICKET_CACHE_TTL)
        })
    }
    fn take_cached_ticket(&self, source: &SourceRef) -> Option<Ticket> {
        let k = key(source)?;
        self.tickets()
            .tickets
            .remove(&k)
            .filter(|t| t.issued.elapsed() < TICKET_CACHE_TTL)
    }
    pub(super) fn cache_ticket(&self, source: &SourceRef, ticket: Ticket) {
        let Some(k) = key(source) else { return };
        let mut cache = self.tickets();
        cache
            .tickets
            .retain(|_, t| t.issued.elapsed() < TICKET_CACHE_TTL);
        if cache.tickets.len() < MAX_CACHED_TICKETS {
            cache.tickets.insert(k, ticket);
        }
    }
    /// Resolves `source`, reusing a batched ticket when one is waiting, otherwise resolving it
    /// together with `mates` in one request. Any batch problem falls back to the single-file
    /// path, so batching can only save requests, never change the outcome for `source`.
    pub async fn resolve_source_batch(
        &self,
        source: &SourceRef,
        mates: &[SourceRef],
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        if let Some(ticket) = self.take_cached_ticket(source) {
            return Ok(ticket);
        }
        let own = key(source);
        let same_origin = |mate: &SourceRef| match (&source.share, &mate.share) {
            (None, None) => true,
            (Some(a), Some(b)) => a.url == b.url,
            _ => false,
        };
        let mates: Vec<&SourceRef> = mates
            .iter()
            .filter(|m| same_origin(m))
            .filter(|m| key(m).is_some() && key(m) != own && !self.has_cached_ticket(m))
            .take(RESOLVE_BATCH - 1)
            .collect();
        if own.is_none() || mates.is_empty() {
            return self.resolve_source(source, cancel).await;
        }
        let attempt = match &source.share {
            None => self.resolve_personal_batch(source, &mates, cancel).await,
            Some(share) => self.resolve_share_batch(share, &mates, cancel).await,
        };
        match attempt {
            Ok(ticket) => Ok(ticket),
            Err(Error::Cancelled) => Err(Error::Cancelled),
            Err(_) => self.resolve_source(source, cancel).await,
        }
    }
    async fn resolve_personal_batch(
        &self,
        source: &SourceRef,
        mates: &[&SourceRef],
        cancel: &CancellationToken,
    ) -> Result<Ticket> {
        let fids: Vec<&str> = std::iter::once(source.remote_id.as_str())
            .chain(mates.iter().map(|m| m.remote_id.as_str()))
            .collect();
        let value = self
            .request_to(
                Method::POST,
                "/1/clouddrive/file/download",
                &[],
                Some(json!({ "fids": fids })),
                false,
                true,
                cancel,
            )
            .await?;
        let ticket = self.ticket(&value, &source.remote_id, cancel).await?;
        for mate in mates {
            // A mate that does not validate here simply resolves (and reports) on its own later.
            if let Ok(mate_ticket) = self.ticket(&value, &mate.remote_id, cancel).await {
                self.cache_ticket(mate, mate_ticket);
            }
        }
        Ok(ticket)
    }
}
