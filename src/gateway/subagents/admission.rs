use std::collections::HashMap;
use std::sync::Mutex;

use aleph_protocol::subagents_provider::{ChildScope, ProviderFault};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;

use crate::sync_primitives::Arc;

/// Bound Core preparation to the same per-session concurrency as the worker.
/// A queued child acquires its slot before creating sessions or worktrees.
pub(super) struct Admission {
    state: Mutex<State>,
    changed: Notify,
}

struct State {
    limit: usize,
    active: HashMap<String, usize>,
}

pub(crate) struct ChildPermit {
    admission: Arc<Admission>,
    session: String,
}

impl Admission {
    pub(super) fn new(limit: usize) -> Self {
        Self {
            state: Mutex::new(State {
                limit,
                active: HashMap::new(),
            }),
            changed: Notify::new(),
        }
    }

    pub(super) fn set_limit(&self, limit: usize) {
        self.state
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .limit = limit;
        self.changed.notify_waiters();
    }

    pub(super) fn available(&self, session: &str) -> usize {
        let state = self.state.lock().unwrap_or_else(|error| error.into_inner());
        state
            .limit
            .saturating_sub(state.active.get(session).copied().unwrap_or(0))
    }

    pub(super) async fn acquire(
        self: &Arc<Self>,
        scope: &ChildScope,
        owner: &CancellationToken,
        generation: &CancellationToken,
    ) -> Result<ChildPermit, ProviderFault> {
        let session = match scope {
            ChildScope::Run { session, .. } | ChildScope::Session { session } => session,
        };
        loop {
            let changed = self.changed.notified();
            if owner.is_cancelled() || generation.is_cancelled() {
                return Err(ProviderFault::Cancelled);
            }
            {
                let mut state = self.state.lock().unwrap_or_else(|error| error.into_inner());
                let occupied = state.active.get(session).copied().unwrap_or(0);
                if occupied < state.limit {
                    state.active.insert(session.clone(), occupied + 1);
                    return Ok(ChildPermit {
                        admission: self.clone(),
                        session: session.clone(),
                    });
                }
            }
            tokio::select! {
                biased;
                _ = owner.cancelled() => return Err(ProviderFault::Cancelled),
                _ = generation.cancelled() => return Err(ProviderFault::Cancelled),
                _ = changed => {},
            }
        }
    }
}

impl Drop for ChildPermit {
    fn drop(&mut self) {
        let mut state = self
            .admission
            .state
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some(count) = state.active.get_mut(&self.session) {
            *count -= 1;
            if *count == 0 {
                state.active.remove(&self.session);
            }
        }
        drop(state);
        self.admission.changed.notify_waiters();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn scheduler_nested_limit() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let root_limit = 2;
        let admission = Arc::new(Admission::new(root_limit));
        let active = Arc::new(AtomicUsize::new(0));
        let high = Arc::new(AtomicUsize::new(0));
        let mut children = tokio::task::JoinSet::new();
        for i in 0..12 {
            let admission = admission.clone();
            let active = active.clone();
            let high = high.clone();
            children.spawn(async move {
                let session = "workflow-root".to_string();
                let scope = if i % 2 == 0 {
                    ChildScope::Session { session }
                } else {
                    ChildScope::Run {
                        session,
                        run_id: i.to_string(),
                    }
                };
                let _slot = admission
                    .acquire(&scope, &CancellationToken::new(), &CancellationToken::new())
                    .await
                    .unwrap();
                high.fetch_max(active.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
                tokio::task::yield_now().await;
                active.fetch_sub(1, Ordering::SeqCst);
            });
        }
        while let Some(done) = children.join_next().await {
            done.unwrap();
        }
        let peak = high.load(Ordering::SeqCst);
        assert!(peak > 0);
        assert!(peak <= root_limit);
    }

    #[tokio::test]
    async fn active_permits_survive_lowering_and_revocation_cancels_queued_work() {
        let admission = Arc::new(Admission::new(2));
        let owner = CancellationToken::new();
        let generation = CancellationToken::new();
        let scope = ChildScope::Session {
            session: "one".to_owned(),
        };
        let first = admission
            .acquire(&scope, &owner, &generation)
            .await
            .unwrap();
        let second = admission
            .acquire(&scope, &owner, &generation)
            .await
            .unwrap();
        admission.set_limit(1);
        assert_eq!(admission.available("one"), 0);
        assert_eq!(admission.available("another"), 1);
        drop(first);
        let waiting = admission.acquire(&scope, &owner, &generation);
        tokio::pin!(waiting);
        assert!(futures::poll!(&mut waiting).is_pending());
        generation.cancel();
        assert!(matches!(waiting.await, Err(ProviderFault::Cancelled)));
        drop(second);
        assert_eq!(admission.available("one"), 1);
    }
}
