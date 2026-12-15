use super::{
    manager::{Entry, Manager},
    model::{Phase, Record, Status, TaskView},
    plan::{DirectorySource, GroupPlan},
    scan::ScanProgress,
    tickets::Lineup,
    Error, Result,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    sync::{atomic::Ordering, Arc, RwLock},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

pub(super) struct Preview {
    pub plan: GroupPlan,
    pub expires: Instant,
}
/// How long a confirmed-or-not preview, and a finished scan job, are kept.
const PREVIEW_TTL: Duration = Duration::from_secs(900);
const MAX_SCAN_JOBS: usize = 8;
/// Failed children of one group included in live task snapshots; the rest are paged.
pub const VISIBLE_FAILED_PER_GROUP: usize = 100;
pub const MAX_GROUP_PAGE: usize = 200;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    Scanning,
    Ready,
    Failed,
    Cancelled,
}
#[derive(Clone, Debug, Serialize)]
pub struct PlanSummary {
    pub plan_id: String,
    pub root_name: String,
    pub total_files: usize,
    pub total_directories: usize,
    pub total_bytes: u64,
}
#[derive(Clone, Debug, Serialize)]
pub struct ScanJobView {
    pub id: String,
    pub state: ScanState,
    pub files: usize,
    pub lists: usize,
    pub elapsed_secs: u64,
    pub plan: Option<PlanSummary>,
    pub error: Option<String>,
}
struct JobEnd {
    view: Arc<std::sync::Mutex<ScanJobView>>,
    finished: Arc<std::sync::Mutex<Option<Instant>>>,
}
impl Drop for JobEnd {
    fn drop(&mut self) {
        if let Ok(mut view) = self.view.lock() {
            if view.state == ScanState::Scanning {
                view.state = ScanState::Failed;
                view.error = Some("directory scan stopped unexpectedly".into());
            }
        }
        if let Ok(mut finished) = self.finished.lock() {
            finished.get_or_insert_with(Instant::now);
        }
    }
}
pub(super) struct ScanJob {
    view: Arc<std::sync::Mutex<ScanJobView>>,
    cancel: CancellationToken,
    started: Instant,
    finished: Arc<std::sync::Mutex<Option<Instant>>>,
}
impl ScanJob {
    fn snapshot(&self) -> ScanJobView {
        let mut view = self
            .view
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        let end = self
            .finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .unwrap_or_else(Instant::now);
        view.elapsed_secs = end.duration_since(self.started).as_secs();
        view
    }
    fn expired(&self) -> bool {
        self.finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_some_and(|f| f.elapsed() > PREVIEW_TTL)
    }
    fn running(&self) -> bool {
        self.finished
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_none()
    }
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum StatusFilter {
    #[default]
    All,
    Active,
    Paused,
    Completed,
    Failed,
}
impl StatusFilter {
    fn matches(self, status: Status) -> bool {
        match self {
            Self::All => true,
            Self::Active => matches!(status, Status::Pending | Status::Downloading),
            Self::Paused => status == Status::Paused,
            Self::Completed => status == Status::Completed,
            Self::Failed => status == Status::Failed,
        }
    }
}
#[derive(Clone, Debug, Serialize)]
pub struct GroupTaskPage {
    pub total: usize,
    pub offset: usize,
    pub items: Vec<TaskView>,
}
/// The tasks shown live: standalone tasks, and each group's running children plus its first
/// `VISIBLE_FAILED_PER_GROUP` failures. Other children are summarized by their group and paged.
pub fn visible_tasks(tasks: Vec<TaskView>) -> Vec<TaskView> {
    let mut failed: HashMap<String, usize> = HashMap::new();
    tasks
        .into_iter()
        .filter(|t| match &t.group {
            None => true,
            Some(_) if t.status == Status::Downloading => true,
            Some(g) if t.status == Status::Failed => {
                let seen = failed.entry(g.id.clone()).or_default();
                *seen += 1;
                *seen <= VISIBLE_FAILED_PER_GROUP
            }
            Some(_) => false,
        })
        .collect()
}
#[derive(Clone, Debug, Serialize)]
pub struct GroupView {
    pub id: String,
    pub name: String,
    pub source: DirectorySource,
    pub total_files: usize,
    pub total_bytes: u64,
    pub downloaded_bytes: u64,
    pub completed_files: usize,
    pub failed_files: usize,
    pub paused_files: usize,
    pub status: Status,
}
impl GroupView {
    pub(super) fn new(plan: &GroupPlan, tasks: &HashMap<&str, &TaskView>) -> Self {
        let mut view = Self {
            id: plan.id.clone(),
            name: plan.root_name.clone(),
            source: plan.source.clone(),
            total_files: plan.files.len(),
            total_bytes: plan.total_bytes(),
            downloaded_bytes: 0,
            completed_files: 0,
            failed_files: 0,
            paused_files: 0,
            status: Status::Completed,
        };
        let mut active = false;
        for file in &plan.files {
            if let Some(task) = tasks.get(file.task_id.as_str()) {
                view.downloaded_bytes += task.downloaded_size;
                match task.status {
                    Status::Completed => view.completed_files += 1,
                    Status::Failed => view.failed_files += 1,
                    Status::Paused => view.paused_files += 1,
                    Status::Pending | Status::Downloading => active = true,
                }
            } else {
                active = true;
            }
        }
        view.status = if active {
            Status::Downloading
        } else if view.failed_files > 0 {
            Status::Failed
        } else if view.paused_files > 0 {
            Status::Paused
        } else {
            Status::Completed
        };
        view
    }
}
impl Manager {
    pub async fn download_directory(&self, source: DirectorySource) -> Result<String> {
        let plan = self.preview_directory(source).await?;
        self.create_group(&plan.id).await
    }
    pub async fn preview_directory(&self, source: DirectorySource) -> Result<GroupPlan> {
        self.preview_directory_with_timeout(source, Duration::from_secs(120))
            .await
    }
    pub(super) async fn preview_directory_with_timeout(
        &self,
        source: DirectorySource,
        limit: Duration,
    ) -> Result<GroupPlan> {
        let operation = async {
            // Serialize scans, bound retained plans, and never acquire the byte-transfer slot here.
            let _scan = self.scans.lock().await;
            if self.closing.load(Ordering::SeqCst) {
                return Err(Error::Cancelled);
            }
            self.ensure_account_ready()?;
            let plan = self
                .api
                .plan_directory(
                    source,
                    &self.credential_ref,
                    &self.shutting_down.child_token(),
                )
                .await?;
            self.retain_preview(plan).await
        };
        tokio::time::timeout(limit, operation)
            .await
            .map_err(|_| Error::Invalid("directory scan exceeded its time limit".into()))?
    }
    async fn retain_preview(&self, plan: GroupPlan) -> Result<GroupPlan> {
        self.store.check_group_destination(&plan)?;
        let mut previews = self.previews.lock().await;
        previews.retain(|_, p| p.expires > Instant::now() && p.plan.source != plan.source);
        if previews.len() >= 8 {
            return Err(Error::Conflict(
                "at most eight directory previews can be retained".into(),
            ));
        }
        previews.insert(
            plan.id.clone(),
            Preview {
                plan: plan.clone(),
                expires: Instant::now() + PREVIEW_TTL,
            },
        );
        Ok(plan)
    }
    /// Starts planning `source` in the background (large trees take minutes to scan). Poll
    /// `scan_job`; a ready job names a retained preview to confirm with `create_group`.
    pub async fn start_scan(self: &Arc<Self>, source: DirectorySource) -> Result<String> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        self.ensure_account_ready()?;
        source.validate()?;
        let mut jobs = self.scan_jobs.lock().await;
        jobs.retain(|_, job| !job.expired());
        if jobs.values().any(ScanJob::running) {
            return Err(Error::Conflict(
                "a directory scan is already running".into(),
            ));
        }
        if jobs.len() >= MAX_SCAN_JOBS {
            if let Some(oldest) = jobs
                .iter()
                .min_by_key(|(_, job)| job.started)
                .map(|(id, _)| id.clone())
            {
                jobs.remove(&oldest);
            }
        }
        let id = uuid::Uuid::new_v4().to_string();
        let view = Arc::new(std::sync::Mutex::new(ScanJobView {
            id: id.clone(),
            state: ScanState::Scanning,
            files: 0,
            lists: 0,
            elapsed_secs: 0,
            plan: None,
            error: None,
        }));
        let cancel = self.shutting_down.child_token();
        let finished = Arc::new(std::sync::Mutex::new(None));
        jobs.insert(
            id.clone(),
            ScanJob {
                view: view.clone(),
                cancel: cancel.clone(),
                started: Instant::now(),
                finished: finished.clone(),
            },
        );
        drop(jobs);
        let this = self.clone();
        tokio::spawn(async move {
            // Ends the job even if the scan panics, so it can never block later scans.
            let _end = JobEnd {
                view: view.clone(),
                finished: finished.clone(),
            };
            let result = this.run_scan(source, &view, &cancel).await;
            {
                let mut view = view
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                match result {
                    Ok(plan) => {
                        view.state = ScanState::Ready;
                        view.plan = Some(PlanSummary {
                            plan_id: plan.id.clone(),
                            root_name: plan.root_name.clone(),
                            total_files: plan.files.len(),
                            total_directories: plan.directories.len(),
                            total_bytes: plan.total_bytes(),
                        });
                    }
                    Err(Error::Cancelled) => view.state = ScanState::Cancelled,
                    Err(error) => {
                        view.state = ScanState::Failed;
                        view.error = Some(error.to_string());
                    }
                }
            }
        });
        Ok(id)
    }
    async fn run_scan(
        &self,
        source: DirectorySource,
        view: &Arc<std::sync::Mutex<ScanJobView>>,
        cancel: &CancellationToken,
    ) -> Result<GroupPlan> {
        let _scan = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(Error::Cancelled),
            guard = self.scans.lock() => guard,
        };
        self.ensure_account_ready()?;
        let report = |p: ScanProgress| {
            let mut view = view
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            view.files = p.files;
            view.lists = p.lists;
        };
        // Shared trees are listed page by page; bound the whole job like a server-side scan.
        let plan = tokio::time::timeout(
            super::plan::SCAN_DEADLINE,
            self.api
                .plan_directory_with(source, &self.credential_ref, &report, cancel),
        )
        .await
        .map_err(|_| Error::Invalid("directory scan exceeded its time limit".into()))??;
        {
            let mut view = view
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            view.files = plan.files.len();
        }
        self.retain_preview(plan).await
    }
    pub async fn scan_job(&self, id: &str) -> Result<ScanJobView> {
        let mut jobs = self.scan_jobs.lock().await;
        jobs.retain(|_, job| !job.expired());
        jobs.get(id).map(ScanJob::snapshot).ok_or(Error::NotFound)
    }
    pub async fn cancel_scan(&self, id: &str) -> Result<()> {
        let jobs = self.scan_jobs.lock().await;
        let job = jobs.get(id).ok_or(Error::NotFound)?;
        job.cancel.cancel();
        Ok(())
    }
    /// One page of a group's children in plan order, optionally filtered by status.
    pub async fn group_tasks(
        &self,
        id: &str,
        filter: StatusFilter,
        offset: usize,
        limit: usize,
    ) -> Result<GroupTaskPage> {
        let ids: Vec<String> = self.store.with_group(id, |plan| {
            plan.files.iter().map(|f| f.task_id.clone()).collect()
        })?;
        let entries = self.entries.lock().await;
        let mut total = 0;
        let mut items = Vec::new();
        for task_id in &ids {
            let Some(entry) = entries.get(task_id) else {
                continue;
            };
            let view = entry.view.read().expect("task view poisoned");
            if !filter.matches(view.status) {
                continue;
            }
            if total >= offset && items.len() < limit.min(MAX_GROUP_PAGE) {
                items.push(view.clone());
            }
            total += 1;
        }
        Ok(GroupTaskPage {
            total,
            offset,
            items,
        })
    }
    /// One page of every task (standalone and grouped) with the given status, newest first and
    /// each group's children in plan order: the list for statuses the live snapshot omits.
    pub async fn task_page(
        &self,
        filter: StatusFilter,
        offset: usize,
        limit: usize,
    ) -> Result<GroupTaskPage> {
        let mut matching: Vec<TaskView> = {
            let entries = self.entries.lock().await;
            entries
                .values()
                .filter_map(|e| {
                    let view = e.view.read().expect("task view poisoned");
                    filter.matches(view.status).then(|| view.clone())
                })
                .collect()
        };
        matching.sort_by(|a, b| {
            b.created_at
                .cmp(&a.created_at)
                .then_with(|| {
                    let key = |t: &TaskView| {
                        t.group
                            .as_ref()
                            .map(|g| (g.id.clone(), super::plan::path_key(&g.path)))
                    };
                    key(a).cmp(&key(b))
                })
                .then_with(|| a.id.cmp(&b.id))
        });
        let total = matching.len();
        let items = matching
            .into_iter()
            .skip(offset)
            .take(limit.min(MAX_GROUP_PAGE))
            .collect();
        Ok(GroupTaskPage {
            total,
            offset,
            items,
        })
    }
    pub async fn create_group(&self, plan_id: &str) -> Result<String> {
        let _gate = self.commands.lock().await;
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        self.ensure_account_ready()?;
        let plan = {
            let mut plans = self.previews.lock().await;
            plans.retain(|_, p| p.expires > Instant::now());
            plans
                .remove(plan_id)
                .ok_or_else(|| {
                    Error::Invalid("preview expired or already consumed; scan again".into())
                })?
                .plan
        };
        let records: Vec<Record> = plan
            .files
            .iter()
            .map(|file| Record {
                version: 3,
                id: file.task_id.clone(),
                source: file.source.clone(),
                group: Some(plan.target(file)),
                identity: None,
                status: Status::Pending,
                phase: Phase::Resolving,
                committed: 0,
                prefix_sha256: hex::encode(Sha256::digest([])),
                etag: None,
                crc64: None,
                receipt: None,
                created_at: plan.created_at,
                error: None,
            })
            .collect();
        // No worker starts until the full plan, all child records and owned output tree are durable.
        {
            let store = self.store.clone();
            let (plan, records) = (plan.clone(), records.clone());
            tokio::task::spawn_blocking(move || store.create_group(&plan, &records))
                .await
                .map_err(|_| Error::Storage)??;
        }
        let fatal = CancellationToken::new();
        self.group_faults
            .lock()
            .await
            .insert(plan.id.clone(), fatal.clone());
        let mut entries = self.entries.lock().await;
        let run = Arc::new(Lineup::new(
            records.iter().map(|r| r.source.clone()).collect(),
        ));
        for (index, record) in records.into_iter().enumerate() {
            let view = Arc::new(RwLock::new(TaskView::from(&record)));
            let cancel = fatal.child_token();
            let worker = self.spawn(
                record,
                view.clone(),
                cancel.clone(),
                Some(fatal.clone()),
                Some((run.clone(), index)),
            );
            entries.insert(
                view.read().expect("task view poisoned").id.clone(),
                Entry {
                    view: view.clone(),
                    cancel,
                    worker: Some(worker),
                },
            );
        }
        Ok(plan.id)
    }
    pub fn list_groups_from(&self, task_list: &[TaskView]) -> Vec<GroupView> {
        let tasks: HashMap<&str, &TaskView> =
            task_list.iter().map(|t| (t.id.as_str(), t)).collect();
        self.store.map_groups(|p| GroupView::new(p, &tasks))
    }
    pub async fn list_groups(&self) -> Vec<GroupView> {
        let tasks = self.list().await;
        self.list_groups_from(&tasks)
    }
    pub async fn pause_group(&self, id: &str) -> Result<()> {
        let _gate = self.commands.lock().await;
        let plan = self.store.group(id)?;
        {
            let entries = self.entries.lock().await;
            for file in &plan.files {
                if let Some(e) = entries.get(&file.task_id) {
                    e.cancel.cancel();
                }
            }
        }
        // Cancel the entire queue first. Joining one worker must not let another queued child
        // start; queued children's pauses are then persisted in one batch.
        let ids: Vec<String> = plan.files.iter().map(|f| f.task_id.clone()).collect();
        self.stop_many(&ids).await
    }
    pub async fn resume_group(&self, id: &str, retry_failed: bool) -> Result<()> {
        let _gate = self.commands.lock().await;
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        self.ensure_account_ready()?;
        let plan = self.store.group(id)?;
        {
            let entries = self.entries.lock().await;
            for file in &plan.files {
                if entries
                    .get(&file.task_id)
                    .and_then(|e| e.worker.as_ref())
                    .is_some_and(|w| !w.is_finished())
                {
                    return Err(Error::Conflict("pause the group before resuming it".into()));
                }
            }
        }
        let mut entries = self.entries.lock().await;
        let mut prepared = Vec::new();
        for file in &plan.files {
            let entry = entries.get_mut(&file.task_id).ok_or(Error::NotFound)?;
            if let Some(worker) = entry.worker.take() {
                worker
                    .await
                    .map_err(|_| Error::Conflict("previous worker panicked".into()))?;
            }
            let mut record = self.store.load(&file.task_id, &self.credential_ref)?;
            // Pending without a worker is a pause whose batched save did not complete.
            let failed = record.status == Status::Failed
                || (record.status == Status::Completed
                    && self.unsaved_startup_failure(
                        &entry.view.read().expect("task view poisoned"),
                        &record,
                    ));
            if matches!(record.status, Status::Paused | Status::Pending) || (retry_failed && failed)
            {
                record.status = Status::Pending;
                record.error = None;
                prepared.push(record);
            }
        }
        super::manager::save_batch(&self.store, prepared.clone()).await?;
        // Old attempts have all been joined before installing a fresh cancellation scope.
        let fault = CancellationToken::new();
        self.group_faults
            .lock()
            .await
            .insert(id.into(), fault.clone());
        let run = Arc::new(Lineup::new(
            prepared.iter().map(|r| r.source.clone()).collect(),
        ));
        for (index, record) in prepared.into_iter().enumerate() {
            let entry = entries.get_mut(&record.id).ok_or(Error::NotFound)?;
            *entry.view.write().expect("task view poisoned") = TaskView::from(&record);
            entry.cancel = fault.child_token();
            entry.worker = Some(self.spawn(
                record,
                entry.view.clone(),
                entry.cancel.clone(),
                Some(fault.clone()),
                Some((run.clone(), index)),
            ));
        }
        Ok(())
    }
    pub async fn remove_group(&self, id: &str) -> Result<()> {
        let _gate = self.commands.lock().await;
        let plan = self.store.group(id)?;
        {
            let entries = self.entries.lock().await;
            for file in &plan.files {
                if let Some(e) = entries.get(&file.task_id) {
                    e.cancel.cancel();
                }
            }
        }
        for file in &plan.files {
            // The group's ledgers are removed with it; a queued child's pause needs no save.
            self.stop_deferred(&file.task_id).await?;
        }
        self.store.remove_group(id)?;
        let mut entries = self.entries.lock().await;
        for file in &plan.files {
            entries.remove(&file.task_id);
        }
        self.group_faults.lock().await.remove(id);
        Ok(())
    }
}
