//! A single account-wide file budget, shared by standalone and grouped downloads.
use super::{account::details::MemberType, api::QuarkApi};
use std::{
    collections::BTreeSet,
    sync::{Arc, Mutex},
};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

pub(super) fn member_limit(api: &QuarkApi) -> usize {
    let meta = api.account_snapshot();
    let Some(member) = meta.profile.as_ref().and_then(|p| p.membership.as_ref()) else {
        return 3;
    };
    if !meta.has_session
        || meta.expired
        || member
            .expires_at
            .is_some_and(|end| end <= chrono::Utc::now().timestamp())
    {
        return 3;
    }
    match member.member_type {
        MemberType::SuperVip | MemberType::ExpSvip | MemberType::ZVip => 5,
        _ => 3,
    }
}
/// An account-wide counting gate whose waiters are admitted strictly in `order` (FIFO by the
/// sequence assigned when a task was spawned), so a directory downloads in plan order and
/// standalone files are not overtaken by later group children.
#[derive(Default)]
pub(super) struct FileSlots {
    state: Mutex<SlotState>,
    changed: Notify,
    #[cfg(test)]
    next: std::sync::atomic::AtomicU64,
}
#[derive(Default)]
struct SlotState {
    active: usize,
    waiting: BTreeSet<u64>,
}
pub(super) struct FilePermit(Arc<FileSlots>);
impl Drop for FilePermit {
    fn drop(&mut self) {
        self.0.lock().active -= 1;
        self.0.changed.notify_waiters();
    }
}
/// Removes an abandoned (cancelled/dropped) waiter so it never blocks the queue head.
struct Waiter<'a> {
    slots: &'a FileSlots,
    order: u64,
    admitted: bool,
}
impl Drop for Waiter<'_> {
    fn drop(&mut self) {
        if !self.admitted {
            self.slots.lock().waiting.remove(&self.order);
            self.slots.changed.notify_waiters();
        }
    }
}
impl FileSlots {
    fn lock(&self) -> std::sync::MutexGuard<'_, SlotState> {
        self.state.lock().expect("file budget poisoned")
    }
    pub(super) fn active(&self) -> usize {
        self.lock().active
    }
    /// Admission in call order (tests without a spawn sequence).
    #[cfg(test)]
    pub(super) async fn acquire(
        self: &Arc<Self>,
        api: &QuarkApi,
        configured: usize,
        cancel: &CancellationToken,
    ) -> Option<FilePermit> {
        let order = self.next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        self.acquire_ordered(api, configured, order, cancel).await
    }
    pub(super) async fn acquire_ordered(
        self: &Arc<Self>,
        api: &QuarkApi,
        configured: usize,
        order: u64,
        cancel: &CancellationToken,
    ) -> Option<FilePermit> {
        if cancel.is_cancelled() {
            return None;
        }
        self.lock().waiting.insert(order);
        let mut waiter = Waiter {
            slots: self,
            order,
            admitted: false,
        };
        loop {
            if cancel.is_cancelled() {
                return None;
            }
            let changed = self.changed.notified();
            tokio::pin!(changed);
            changed.as_mut().enable();
            {
                let mut state = self.lock();
                if state.waiting.first() == Some(&order)
                    && state.active < configured.min(member_limit(api))
                {
                    state.waiting.remove(&order);
                    state.active += 1;
                    waiter.admitted = true;
                    drop(state);
                    // The next queue head may also fit (several slots freed or an upgrade).
                    self.changed.notify_waiters();
                    return Some(FilePermit(self.clone()));
                }
            }
            // Recheck metadata/expiry even when no transfer finishes (e.g. an upgrade
            // during stalled downloads). A downgrade drains existing writers normally.
            tokio::select! {biased; _=cancel.cancelled()=>return None, _=changed=>{}, _=tokio::time::sleep(std::time::Duration::from_secs(1))=>{}}
        }
    }
}
