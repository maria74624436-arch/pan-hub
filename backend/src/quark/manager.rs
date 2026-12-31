use super::{
    api::QuarkApi,
    model::{Phase, Provider, Record, ShareRef, SourceRef, Status, TaskView},
    storage::Store,
    transfer, Error, Result,
};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, RwLock,
    },
};
use tokio::{
    sync::{broadcast, Mutex},
    task::JoinHandle,
};
use tokio_util::sync::CancellationToken;

pub(super) struct Entry {
    pub(super) view: Arc<RwLock<TaskView>>,
    pub(super) cancel: CancellationToken,
    pub(super) worker: Option<JoinHandle<Option<Record>>>,
}
pub struct Manager {
    pub api: Arc<QuarkApi>,
    pub(super) store: Arc<Store>,
    pub(super) credential_ref: String,
    pub(super) pinned_account: std::sync::OnceLock<String>,
    pub(super) entries: Mutex<BTreeMap<String, Entry>>,
    // All lifecycle commands serialize; a pause holds this until its writer has exited.
    pub(super) commands: Mutex<()>,
    slot: Arc<super::scheduler::FileSlots>,
    /// Files allowed to resolve their ticket and re-verify their prefix while waiting for `slot`,
    /// so the next file starts transferring as soon as a running one finishes its last byte.
    ahead: Arc<super::scheduler::FileSlots>,
    /// Bounds local rereads (verify/publish), which run after the transfer slot is released.
    pub(super) verify: Arc<tokio::sync::Semaphore>,
    /// Spawn sequence: both gates admit waiters in this order (plan order within a group).
    order: std::sync::atomic::AtomicU64,
    file_workers: usize,
    range_workers: usize,
    pub(super) closing: AtomicBool,
    pub events: broadcast::Sender<TaskView>,
    pub shutting_down: CancellationToken,
    pub(super) scans: Mutex<()>,
    pub(super) previews: Mutex<BTreeMap<String, super::groups::Preview>>,
    pub(super) scan_jobs: Mutex<BTreeMap<String, super::groups::ScanJob>>,
    pub(super) verification: Mutex<Option<super::verification::Verification>>,
    pub(super) share_links: Arc<Mutex<BTreeMap<String, super::share_links::ShareJob>>>,
    pub(super) group_faults: Mutex<BTreeMap<String, CancellationToken>>,
    pub(super) account_ops: Mutex<()>,
    pub(super) sms: Mutex<Option<super::account::sms::SmsAttempt>>,
    pub(super) sms_rate: Arc<Mutex<super::account::sms::SmsRate>>,
    pub(super) captcha_solver: Option<super::account::solver::CaptchaSolver>,
    pub(super) login: Mutex<Option<super::account::QrAttempt>>,
    pub(super) account_cache: Mutex<Option<(std::time::Instant, super::account::AccountView)>>,
    /// Per-manager operation lease so slow requests do not starve pool-wide reads during switching.
    pub(super) in_flight: Arc<tokio::sync::RwLock<()>>,
}
pub const MAX_FILE_WORKERS: usize = 5;
pub const MAX_RANGE_WORKERS: usize = 5;

pub fn parse_range_workers(value: Option<&str>) -> Result<usize> {
    match value {
        None | Some("1") => Ok(1),
        Some("2") => Ok(2),
        Some("3") => Ok(3),
        Some("4") => Ok(4),
        Some("5") => Ok(5),
        _ => Err(Error::Invalid(
            "QUARK_RANGE_WORKERS must be an integer from 1 to 5".into(),
        )),
    }
}

pub fn parse_file_workers(value: Option<&str>) -> Result<usize> {
    match value {
        None | Some("5") => Ok(5),
        Some("1") => Ok(1),
        Some("2") => Ok(2),
        Some("3") => Ok(3),
        Some("4") => Ok(4),
        _ => Err(Error::Invalid(
            "QUARK_FILE_WORKERS must be an integer from 1 to 5".into(),
        )),
    }
}
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub struct DownloadRuntime {
    pub file_workers: usize,
    pub range_workers: usize,
    pub active_files: usize,
    pub configured_file_workers: usize,
    pub member_file_limit: usize,
}
impl Manager {
    pub async fn open(
        root: &Path,
        api: Arc<QuarkApi>,
        credential_ref: String,
    ) -> Result<Arc<Self>> {
        Self::open_with_file_workers(root, api, credential_ref, 1).await
    }
    pub async fn open_with_file_workers(
        root: &Path,
        api: Arc<QuarkApi>,
        credential_ref: String,
        file_workers: usize,
    ) -> Result<Arc<Self>> {
        Self::open_with_workers(root, api, credential_ref, file_workers, 1).await
    }
    pub async fn open_with_workers(
        root: &Path,
        api: Arc<QuarkApi>,
        credential_ref: String,
        file_workers: usize,
        range_workers: usize,
    ) -> Result<Arc<Self>> {
        if !(1..=MAX_FILE_WORKERS).contains(&file_workers) {
            return Err(Error::Invalid(
                "file workers must be between 1 and 5".into(),
            ));
        }
        if !(1..=MAX_RANGE_WORKERS).contains(&range_workers) {
            return Err(Error::Invalid(
                "range workers must be between 1 and 5".into(),
            ));
        }
        if credential_ref.is_empty() || credential_ref.len() > 128 {
            return Err(Error::Invalid("invalid account key".into()));
        }
        Self::open_store(
            Store::open(root)?,
            api,
            credential_ref,
            file_workers,
            range_workers,
        )
        .await
    }
    pub(super) async fn open_store(
        store: Store,
        api: Arc<QuarkApi>,
        credential_ref: String,
        file_workers: usize,
        range_workers: usize,
    ) -> Result<Arc<Self>> {
        if !(1..=MAX_FILE_WORKERS).contains(&file_workers)
            || !(1..=MAX_RANGE_WORKERS).contains(&range_workers)
            || credential_ref.is_empty()
            || credential_ref.len() > 128
        {
            return Err(Error::Invalid("invalid native worker configuration".into()));
        }
        let store = Arc::new(store);
        if store
            .account_binding()?
            .is_some_and(|(key, _)| key != credential_ref)
        {
            return Err(Error::Invalid("account binding namespace mismatch".into()));
        }
        let mut entries = BTreeMap::new();
        let cancel = CancellationToken::new();
        let mut records = store.load_all(&credential_ref)?;
        // Interrupted tasks restart paused; large groups make this thousands of ledgers at once.
        let interrupted: Vec<Record> = records
            .iter_mut()
            .filter(|r| {
                !(r.receipt.is_some() && r.status != Status::Paused)
                    && matches!(r.status, Status::Pending | Status::Downloading)
            })
            .map(|r| {
                r.status = Status::Paused;
                r.error = None;
                r.clone()
            })
            .collect();
        save_batch(&store, interrupted).await?;
        // Completed publications get a metadata-only check so startup does not reread every
        // downloaded byte (19.7 GB took six minutes); `start_verification` rehashes on demand.
        // Only a publication interrupted by a crash is fully verified and published here; failed
        // ones wait for an explicit retry (so a deliberately deleted file is not brought back).
        let mut completed = 0;
        let mut missing = 0;
        let mut damaged = Vec::new();
        for (index, record) in records.iter_mut().enumerate() {
            if record.receipt.is_some() && record.status == Status::Completed {
                completed += 1;
                if let Err(e) = transfer::quick_check(&store, record) {
                    let gone = transfer::is_missing(&e);
                    missing += usize::from(gone);
                    record.status = Status::Failed;
                    record.error = Some(e.to_string());
                    damaged.push((index, gone, matches!(e, Error::Storage)));
                } else if let Err(error) = store.remove_data(&record.id) {
                    // Normally dropped at publication; this catches crashes and older versions.
                    tracing::warn!(id = %record.id, %error, "could not remove download data");
                }
            } else if record.receipt.is_some()
                && matches!(record.status, Status::Pending | Status::Downloading)
            {
                if let Err(e) =
                    transfer::recover_publication(&store, record, &cancel, &|_| {}).await
                {
                    record.status = Status::Failed;
                    record.error = Some(e.to_string());
                    store.save(record)?;
                }
            }
        }
        // Many completed files vanishing at once (or unreadable) looks like storage that is not
        // mounted yet: they show as failed but their ledgers stay completed, so a restart after
        // the storage is back restores them. They can still be retried.
        // Ledgers on another disk survive an outage of the outputs, where everything is missing.
        let outage = (missing >= STORAGE_OUTAGE_MIN && missing * 2 >= completed)
            || (store.external_work() && missing > 0 && missing == completed);
        let mut failed = Vec::new();
        for (index, gone, unreadable) in damaged {
            let record = &mut records[index];
            if unreadable || (outage && gone) {
                tracing::warn!(id = %record.id, "completed download unavailable at startup");
                if let Some(error) = &mut record.error {
                    error.push_str(UNSAVED_STARTUP_FAILURE);
                }
            } else {
                failed.push(record.clone());
            }
        }
        save_batch(&store, failed).await?;
        for record in records {
            entries.insert(
                record.id.clone(),
                Entry {
                    view: Arc::new(RwLock::new(TaskView::from(&record))),
                    cancel: CancellationToken::new(),
                    worker: None,
                },
            );
        }
        let (events, _) = broadcast::channel(256);
        let group_faults = store
            .groups()
            .iter()
            .map(|p| (p.id.clone(), CancellationToken::new()))
            .collect();
        Ok(Arc::new(Self {
            api,
            store,
            credential_ref,
            pinned_account: std::sync::OnceLock::new(),
            entries: Mutex::new(entries),
            commands: Mutex::new(()),
            slot: Arc::new(super::scheduler::FileSlots::default()),
            ahead: Arc::new(super::scheduler::FileSlots::default()),
            verify: Arc::new(tokio::sync::Semaphore::new(file_workers)),
            order: std::sync::atomic::AtomicU64::new(0),
            file_workers,
            range_workers,
            closing: AtomicBool::new(false),
            events,
            shutting_down: CancellationToken::new(),
            scans: Mutex::new(()),
            previews: Mutex::new(BTreeMap::new()),
            scan_jobs: Mutex::new(BTreeMap::new()),
            verification: Mutex::new(None),
            share_links: Arc::new(Mutex::new(BTreeMap::new())),
            group_faults: Mutex::new(group_faults),
            account_ops: Mutex::new(()),
            sms: Mutex::new(None),
            sms_rate: Arc::new(Mutex::new(Default::default())),
            captcha_solver: super::account::solver::CaptchaSolver::configured()?,
            login: Mutex::new(None),
            account_cache: Mutex::new(None),
            in_flight: Arc::new(tokio::sync::RwLock::new(())),
        }))
    }
    pub(super) fn spawn(
        &self,
        mut record: Record,
        view: Arc<RwLock<TaskView>>,
        cancel: CancellationToken,
        group_fault: Option<CancellationToken>,
        lineup: Option<(Arc<super::tickets::Lineup>, usize)>,
    ) -> JoinHandle<Option<Record>> {
        let store = self.store.clone();
        let api = self.api.clone();
        let events = self.events.clone();
        let slot = self.slot.clone();
        let ahead = self.ahead.clone();
        let verify = self.verify.clone();
        let order = self.order.fetch_add(1, Ordering::Relaxed);
        let file_workers = self.file_workers;
        let range_workers = self.range_workers;
        tokio::spawn(async move {
            let emit = |next: TaskView| {
                *view.write().expect("task view poisoned") = next.clone();
                let _ = events.send(next);
            };
            let faulted = || group_fault.as_ref().is_some_and(|f| f.is_cancelled());
            let mut permit = None;
            // Until this file leaves the queue its ledger is untouched, so a pause there is
            // handed back to the stopper to persist together with its siblings.
            let mut started = false;
            let result = async {
                if record.receipt.is_some() {
                    started = true;
                    // Republishing a verified download is local work only.
                    let recheck = tokio::select! {
                        biased;
                        _ = cancel.cancelled() => return Err(Error::Cancelled),
                        p = verify.acquire() => p.map_err(|_| Error::Cancelled)?,
                    };
                    if faulted() {
                        return Err(Error::Storage);
                    }
                    match transfer::recover_publication(&store, &mut record, &cancel, &emit).await {
                        // Workers only start on an explicit resume or retry, so damaged local
                        // bytes (an in-place edit shares the published inode) are downloaded again.
                        Err(error) if transfer::is_local_damage(&error) => {
                            tracing::warn!(
                                %error,
                                "local copy no longer matches its receipt; downloading it again"
                            );
                            transfer::discard_damaged(&store, &mut record, &emit).await?;
                        }
                        other => return other,
                    }
                    drop(recheck);
                }
                let mut retries = 0;
                let file = loop {
                    let attempt = async {
                        // Stage 1: resolve ahead while earlier files still hold the transfer slots.
                        let lookahead = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => None,
                            p = ahead.acquire_ordered(&api, file_workers, order, &cancel) => p,
                        }
                        .ok_or(Error::Cancelled)?;
                        started = true;
                        if faulted() {
                            return Err(Error::Storage);
                        }
                        // Files of the same run queued behind this one share its download-API request.
                        let mates = match &lineup {
                            Some((run, index)) => {
                                run.claim(*index);
                                if api.has_cached_ticket(&record.source) {
                                    Vec::new()
                                } else {
                                    run.mates(*index, super::tickets::RESOLVE_BATCH - 1)
                                }
                            }
                            None => Vec::new(),
                        };
                        let prepared =
                            transfer::prepare(&store, &api, &mut record, &mates, &cancel, &emit)
                                .await?;
                        // Stage 2: bytes. The slot is held only while ranges are in flight.
                        permit = tokio::select! {
                            biased;
                            _ = cancel.cancelled() => None,
                            p = slot.acquire_ordered(&api, file_workers, order, &cancel) => p,
                        };
                        drop(lookahead);
                        if permit.is_none() {
                            return Err(Error::Cancelled);
                        }
                        if faulted() {
                            return Err(Error::Storage);
                        }
                        let file = transfer::download(
                            &store,
                            &api,
                            &mut record,
                            prepared,
                            &cancel,
                            &emit,
                            range_workers,
                        )
                        .await?;
                        // Stage 3: hand the slot to the next (already resolved) file before rereading.
                        drop(permit.take());
                        Ok(file)
                    }
                    .await;
                    match attempt {
                        // A dropped connection or a provider hiccup: release the slot, wait, and
                        // continue from the durable checkpoint exactly as a resume would.
                        Err(error)
                            if retries < RETRY_DELAYS.len()
                                && transient(&error)
                                && !cancel.is_cancelled()
                                && !faulted() =>
                        {
                            let delay = retry_delay(retries);
                            retries += 1;
                            permit = None;
                            tracing::warn!(
                                attempt = retries,
                                %error,
                                "transient download failure; retrying from checkpoint"
                            );
                            let mut waiting = TaskView::from(&record);
                            waiting.error = Some(format!(
                                "{error}，{}秒后自动重试（{retries}/{}）",
                                RETRY_DELAYS[retries - 1],
                                RETRY_DELAYS.len()
                            ));
                            emit(waiting);
                            tokio::select! {
                                biased;
                                _ = cancel.cancelled() => return Err(Error::Cancelled),
                                _ = tokio::time::sleep(delay) => {}
                            }
                            record = store.load(&record.id, &record.source.credential_ref)?;
                        }
                        other => break other?,
                    }
                };
                let _verify = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(Error::Cancelled),
                    p = verify.acquire() => p.map_err(|_| Error::Cancelled)?,
                };
                transfer::verify_and_publish(&store, &mut record, file, &cancel, &emit).await
            }
            .await;
            if matches!(result, Err(Error::Cancelled)) && !started && !faulted() {
                record.status = Status::Paused;
                record.error = None;
                emit(TaskView::from(&record));
                return Some(record);
            }
            if let Err(error) = result {
                // Preserve real failures. A storage-fault cancellation is not a user pause.
                let error = if matches!(error, Error::Cancelled)
                    && group_fault
                        .as_ref()
                        .is_some_and(CancellationToken::is_cancelled)
                {
                    Error::Storage
                } else {
                    error
                };
                if matches!(error, Error::Storage) {
                    if let Some(flag) = &group_fault {
                        flag.cancel();
                    }
                }
                record.status = if matches!(error, Error::Cancelled) {
                    Status::Paused
                } else {
                    Status::Failed
                };
                record.error = if matches!(error, Error::Cancelled) {
                    None
                } else {
                    Some(error.to_string())
                };
                if store.save(&record).is_err() {
                    if let Some(flag) = &group_fault {
                        flag.cancel();
                    }
                    record.status = Status::Failed;
                    record.error = Some(Error::Storage.to_string());
                }
                emit(TaskView::from(&record));
            }
            drop(permit);
            None
        })
    }
    pub fn runtime(&self) -> DownloadRuntime {
        let member_file_limit = super::scheduler::member_limit(&self.api);
        DownloadRuntime {
            file_workers: self.file_workers.min(member_file_limit),
            range_workers: self.range_workers,
            active_files: self.slot.active(),
            configured_file_workers: self.file_workers,
            member_file_limit,
        }
    }
    pub async fn create(&self, remote_id: String) -> Result<String> {
        if remote_id.is_empty() {
            return Err(Error::Invalid("invalid opaque file ID".into()));
        }
        self.create_source(remote_id, None).await
    }
    pub async fn create_share(&self, share: ShareRef) -> Result<String> {
        share.pwd_id()?;
        self.create_source(String::new(), Some(share)).await
    }
    async fn create_source(&self, remote_id: String, share: Option<ShareRef>) -> Result<String> {
        let _gate = self.commands.lock().await;
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Conflict("service is shutting down".into()));
        }
        self.ensure_account_ready()?;
        if remote_id.len() > 256 || remote_id.chars().any(char::is_control) {
            return Err(Error::Invalid("invalid opaque file ID".into()));
        }
        let record = Record {
            version: if share.is_some() { 2 } else { 1 },
            id: uuid::Uuid::new_v4().to_string(),
            source: SourceRef {
                provider: Provider::Quark,
                credential_ref: self.credential_ref.clone(),
                remote_id,
                share,
            },
            group: None,
            identity: None,
            status: Status::Pending,
            phase: Phase::Resolving,
            committed: 0,
            prefix_sha256: hex::encode(Sha256::digest([])),
            etag: None,
            crc64: None,
            receipt: None,
            created_at: chrono::Utc::now().timestamp(),
            error: None,
        };
        self.store.create(&record)?;
        let view = Arc::new(RwLock::new(TaskView::from(&record)));
        let cancel = CancellationToken::new();
        let worker = self.spawn(record.clone(), view.clone(), cancel.clone(), None, None);
        self.entries.lock().await.insert(
            record.id.clone(),
            Entry {
                view,
                cancel,
                worker: Some(worker),
            },
        );
        Ok(record.id)
    }
    pub async fn list(&self) -> Vec<TaskView> {
        self.entries
            .lock()
            .await
            .values()
            .map(|e| e.view.read().expect("task view poisoned").clone())
            .collect()
    }
    pub async fn get(&self, id: &str) -> Result<TaskView> {
        self.entries
            .lock()
            .await
            .get(id)
            .map(|e| e.view.read().expect("task view poisoned").clone())
            .ok_or(Error::NotFound)
    }
    pub(super) async fn stop(&self, id: &str) -> Result<()> {
        if let Some(record) = self.stop_deferred(id).await? {
            self.store.save(&record)?;
        }
        Ok(())
    }
    /// Stops many tasks (already cancelled by the caller or not) and persists the pauses of
    /// those that never left the queue in one batch.
    pub(super) async fn stop_many(&self, ids: &[String]) -> Result<()> {
        let mut failure = None;
        let mut unsaved = Vec::new();
        for id in ids {
            match self.stop_deferred(id).await {
                Ok(Some(record)) => unsaved.push(record),
                Ok(None) => {}
                Err(error) => {
                    if failure.is_none() {
                        failure = Some(error);
                    }
                }
            }
        }
        save_batch(&self.store, unsaved).await?;
        failure.map_or(Ok(()), Err)
    }
    /// Joins the task's worker. A pause taken while it was still queued is returned unsaved.
    pub(super) async fn stop_deferred(&self, id: &str) -> Result<Option<Record>> {
        let worker = {
            let mut entries = self.entries.lock().await;
            let entry = entries.get_mut(id).ok_or(Error::NotFound)?;
            entry.cancel.cancel();
            entry.worker.take()
        };
        if let Some(worker) = worker {
            let joined = worker.await;
            if let Ok(unsaved) = joined {
                return Ok(unsaved);
            }
            {
                let mut r = self.store.load(id, &self.credential_ref)?;
                r.status = Status::Failed;
                r.error = Some("download worker stopped unexpectedly".into());
                self.store.save(&r)?;
                let entries = self.entries.lock().await;
                if let Some(e) = entries.get(id) {
                    *e.view.write().expect("task view poisoned") = TaskView::from(&r);
                }
                return Err(Error::Conflict(
                    "download worker stopped unexpectedly".into(),
                ));
            }
        }
        Ok(None)
    }
    pub async fn pause(&self, id: &str) -> Result<()> {
        let _gate = self.commands.lock().await;
        self.stop(id).await
    }
    pub async fn pause_all(&self) -> Result<()> {
        let _gate = self.commands.lock().await;
        self.stop_all().await
    }
    async fn stop_all(&self) -> Result<()> {
        let ids = {
            let entries = self.entries.lock().await;
            for entry in entries.values() {
                entry.cancel.cancel();
            }
            entries.keys().cloned().collect::<Vec<_>>()
        };
        self.stop_many(&ids).await
    }
    pub async fn resume(&self, id: &str) -> Result<()> {
        let _gate = self.commands.lock().await;
        self.resume_entry(id).await
    }
    pub(super) async fn resume_entry(&self, id: &str) -> Result<()> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        self.ensure_account_ready()?;
        let task = self.get(id).await?;
        let fault = match &task.group {
            Some(g) => Some(
                self.group_faults
                    .lock()
                    .await
                    .get(&g.id)
                    .cloned()
                    .ok_or(Error::NotFound)?,
            ),
            None => None,
        };
        if fault.as_ref().is_some_and(|f| f.is_cancelled()) {
            return Err(Error::Conflict(
                "storage failure stopped the group; use group retry after fixing storage".into(),
            ));
        }
        let mut entries = self.entries.lock().await;
        let entry = entries.get_mut(id).ok_or(Error::NotFound)?;
        if entry.worker.as_ref().is_some_and(|w| !w.is_finished()) {
            return Err(Error::Conflict("task is already running".into()));
        }
        // Reap the previous executor before starting another attempt, even after natural exit.
        // An unsaved queued pause is superseded by the Pending ledger saved below.
        if let Some(worker) = entry.worker.take() {
            worker
                .await
                .map_err(|_| Error::Conflict("previous worker panicked".into()))?;
        }
        let mut record = self.store.load(id, &self.credential_ref)?;
        if record.status == Status::Completed && !self.unsaved_startup_failure(&task, &record) {
            return Err(Error::Conflict("task is completed".into()));
        }
        record.status = Status::Pending;
        record.error = None;
        self.store.save(&record)?;
        *entry.view.write().expect("task view poisoned") = TaskView::from(&record);
        entry.cancel = fault
            .as_ref()
            .map(CancellationToken::child_token)
            .unwrap_or_default();
        entry.worker = Some(self.spawn(
            record,
            entry.view.clone(),
            entry.cancel.clone(),
            fault,
            None,
        ));
        Ok(())
    }
    pub async fn remove(&self, id: &str) -> Result<()> {
        let _gate = self.commands.lock().await;
        if self.get(id).await?.group.is_some() {
            return Err(Error::Conflict(
                "remove the directory group instead of a child task".into(),
            ));
        }
        self.stop(id).await?;
        self.store.remove(id)?;
        self.entries.lock().await.remove(id);
        Ok(())
    }
    pub async fn shutdown(&self) -> Result<()> {
        let _gate = self.commands.lock().await;
        self.closing.store(true, Ordering::SeqCst);
        self.shutting_down.cancel();
        self.stop_all().await
    }
}
/// Persists `records` with `Store::save_batch` off the async runtime.
pub(super) async fn save_batch(store: &Arc<Store>, records: Vec<Record>) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    let store = store.clone();
    tokio::task::spawn_blocking(move || store.save_batch(&records))
        .await
        .map_err(|_| Error::Storage)?
}
/// At least this many completed files missing at startup, and at least half of them, is taken
/// for unavailable storage rather than deletions.
const STORAGE_OUTAGE_MIN: usize = if cfg!(test) { 2 } else { 10 };
/// Appended to a startup check failure that was shown but not written to the ledger.
const UNSAVED_STARTUP_FAILURE: &str =
    " (not saved: storage looked unavailable at startup; restart after fixing it, or retry)";
impl Manager {
    /// A completed ledger shown as failed because its startup check failed without being saved
    /// (see `open_store`), and still failing now: a retry may republish or download it again.
    pub(super) fn unsaved_startup_failure(&self, view: &TaskView, record: &Record) -> bool {
        record.status == Status::Completed
            && view.status == Status::Failed
            && transfer::quick_check(&self.store, record).is_err()
    }
}
/// Seconds before each automatic retry of a transient download failure.
const RETRY_DELAYS: [u64; 3] = [3, 10, 30];
fn retry_delay(attempt: usize) -> std::time::Duration {
    if cfg!(test) {
        return std::time::Duration::from_millis(20);
    }
    std::time::Duration::from_secs(RETRY_DELAYS[attempt])
}
/// Failures worth retrying unattended: the network, a timeout, throttling or a server error, or
/// a CDN body cut short. Integrity, identity, storage and API refusals are never retried.
fn transient(error: &Error) -> bool {
    match error {
        Error::Network => true,
        Error::Http(status) => matches!(status, 408 | 429 | 500..=599),
        Error::Protocol(reason) => reason == "short range body",
        _ => false,
    }
}
