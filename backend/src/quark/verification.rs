//! On-demand full verification of completed downloads. Startup only checks completed files'
//! metadata (`transfer::quick_check`); this rehashes every completed file against its receipt in
//! the background and marks a file that no longer matches as failed. Retrying it republishes
//! intact checkpoint data; bytes that were changed (an in-place edit also changes the checkpoint,
//! which is the same inode) are discarded and downloaded again (`transfer::discard_damaged`).
use super::{
    manager::Manager,
    model::{Status, TaskView},
    transfer, Error, Result,
};
use serde::Serialize;
use std::sync::{atomic::Ordering, Arc, Mutex, PoisonError};
use tokio_util::sync::CancellationToken;

/// Paths of mismatching files reported in the view (the rest are only counted).
const LISTED_FAILURES: usize = 20;

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum VerificationState {
    Running,
    Done,
    Cancelled,
}
#[derive(Clone, Debug, Serialize)]
pub struct VerificationView {
    pub state: VerificationState,
    pub total: usize,
    pub checked: usize,
    pub failed: usize,
    /// Failed files whose ledger could not be updated (they still show as completed).
    pub unsaved: usize,
    pub failures: Vec<String>,
}
pub(super) struct Verification {
    view: Arc<Mutex<VerificationView>>,
    cancel: CancellationToken,
}

impl Manager {
    /// Starts rehashing every completed download in the background; one run at a time.
    pub async fn start_verification(self: &Arc<Self>) -> Result<VerificationView> {
        if self.closing.load(Ordering::SeqCst) {
            return Err(Error::Cancelled);
        }
        let mut slot = self.verification.lock().await;
        if slot
            .as_ref()
            .is_some_and(|v| lock(&v.view).state == VerificationState::Running)
        {
            return Err(Error::Conflict("verification is already running".into()));
        }
        let ids: Vec<String> = self
            .entries
            .lock()
            .await
            .values()
            .filter_map(|e| {
                let view = e.view.read().expect("task view poisoned");
                (view.status == Status::Completed && view.receipt.is_some())
                    .then(|| view.id.clone())
            })
            .collect();
        let view = Arc::new(Mutex::new(VerificationView {
            state: VerificationState::Running,
            total: ids.len(),
            checked: 0,
            failed: 0,
            unsaved: 0,
            failures: Vec::new(),
        }));
        let cancel = self.shutting_down.child_token();
        *slot = Some(Verification {
            view: view.clone(),
            cancel: cancel.clone(),
        });
        let snapshot = lock(&view).clone();
        drop(slot);
        let this = self.clone();
        tokio::spawn(async move {
            // Ends the run even if it panics, so it can never block the next one.
            let end = RunEnd(view.clone());
            let cancelled = this.run_verification(ids, &view, &cancel).await;
            lock(&view).state = if cancelled {
                VerificationState::Cancelled
            } else {
                VerificationState::Done
            };
            drop(end);
        });
        Ok(snapshot)
    }
    pub async fn verification(&self) -> Option<VerificationView> {
        self.verification
            .lock()
            .await
            .as_ref()
            .map(|v| lock(&v.view).clone())
    }
    pub async fn cancel_verification(&self) -> Result<()> {
        let slot = self.verification.lock().await;
        slot.as_ref().ok_or(Error::NotFound)?.cancel.cancel();
        Ok(())
    }
    /// Returns whether the run was cancelled.
    async fn run_verification(
        &self,
        ids: Vec<String>,
        view: &Arc<Mutex<VerificationView>>,
        cancel: &CancellationToken,
    ) -> bool {
        for id in ids {
            // Shares the local-reread budget with downloads finishing their own verification.
            let _permit = tokio::select! {
                biased;
                _ = cancel.cancelled() => return true,
                p = self.verify.acquire() => match p {
                    Ok(p) => p,
                    Err(_) => return true,
                },
            };
            // A task removed or changed since the run started is skipped.
            let Ok(record) = self.store.load(&id, &self.credential_ref) else {
                lock(view).checked += 1;
                continue;
            };
            if record.status != Status::Completed {
                lock(view).checked += 1;
                continue;
            }
            match transfer::verify_completed(&self.store, &record, cancel).await {
                Ok(()) => {}
                Err(Error::Cancelled) => return true,
                Err(error) => self.mark_damaged(&id, error, view).await,
            }
            lock(view).checked += 1;
        }
        false
    }
    async fn mark_damaged(&self, id: &str, error: Error, view: &Arc<Mutex<VerificationView>>) {
        // Serialized with lifecycle commands; the ledger is reloaded so a concurrent removal
        // or retry is never overwritten.
        let _gate = self.commands.lock().await;
        let Ok(record) = self.store.load(id, &self.credential_ref) else {
            return;
        };
        if record.status != Status::Completed {
            return;
        }
        tracing::warn!(%error, "completed download failed verification");
        let mut damaged = record.clone();
        damaged.status = Status::Failed;
        damaged.error = Some(error.to_string());
        let saved = self.store.save(&damaged).is_ok();
        if saved {
            let next = TaskView::from(&damaged);
            if let Some(entry) = self.entries.lock().await.get(id) {
                *entry.view.write().expect("task view poisoned") = next.clone();
            }
            let _ = self.events.send(next);
        } else {
            tracing::warn!("could not record a failed verification");
        }
        let mut v = lock(view);
        v.failed += 1;
        v.unsaved += usize::from(!saved);
        if v.failures.len() < LISTED_FAILURES {
            v.failures.push(
                record
                    .group
                    .as_ref()
                    .map(|g| g.path.clone())
                    .or_else(|| record.identity.as_ref().map(|i| i.file_name.clone()))
                    .unwrap_or_else(|| record.id.clone()),
            );
        }
    }
}

struct RunEnd(Arc<Mutex<VerificationView>>);
impl Drop for RunEnd {
    fn drop(&mut self) {
        let mut view = lock(&self.0);
        if view.state == VerificationState::Running {
            view.state = VerificationState::Cancelled;
        }
    }
}
fn lock(view: &Mutex<VerificationView>) -> std::sync::MutexGuard<'_, VerificationView> {
    view.lock().unwrap_or_else(PoisonError::into_inner)
}
