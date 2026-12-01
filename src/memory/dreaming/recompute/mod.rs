//! Owns graph recompute admission, execution and publication for one Memory mount.

use aleph_protocol::capability::{ProviderLifecycleState, ProviderStatus};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::config::types::memory::dreaming::GraphRecomputeConfig;
use crate::error::AlephError;
use crate::memory::notes::store::NoteStore;
use crate::memory::runtime::MemoryOperation;
use crate::sync_primitives::{Arc, Mutex};

use super::stages::graph_recompute::compute_rows;

#[derive(Debug)]
pub(crate) enum RecomputeOutcome {
    Published,
    Skipped(RecomputeSkip),
    Failed(AlephError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RecomputeSkip {
    Disabled,
    Unavailable,
    Busy,
    Retired,
}

pub(crate) struct GraphRecomputeOwner {
    control: tokio::sync::Mutex<()>,
    inner: Mutex<Inner>,
}

struct Inner {
    settings: GraphRecomputeConfig,
    effective_revision: Option<String>,
    generation: u64,
    active: Option<ActiveJob>,
    retiring: bool,
    closed: bool,
    failure_reason: Option<String>,
}

#[derive(Clone)]
struct ActiveJob {
    cancel: CancellationToken,
    finished: CancellationToken,
}

struct JobGuard {
    owner: Arc<GraphRecomputeOwner>,
    job: ActiveJob,
}

impl Drop for JobGuard {
    fn drop(&mut self) {
        let mut inner = self.owner.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.active = None;
        self.job.finished.cancel();
    }
}

impl GraphRecomputeOwner {
    pub(crate) fn new(settings: GraphRecomputeConfig) -> Arc<Self> {
        let effective_revision = settings.enabled.then(|| settings.provider_revision.clone());
        Arc::new(Self {
            control: tokio::sync::Mutex::new(()),
            inner: Mutex::new(Inner {
                settings,
                effective_revision,
                generation: 1,
                active: None,
                retiring: false,
                closed: false,
                failure_reason: None,
            }),
        })
    }

    pub(crate) fn status(&self) -> ProviderStatus {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = if inner.retiring && inner.active.is_some() {
            ProviderLifecycleState::Stopping
        } else if !inner.settings.enabled {
            ProviderLifecycleState::Disabled
        } else if inner.retiring || inner.effective_revision.is_none() {
            ProviderLifecycleState::Unavailable
        } else if inner.active.is_some() {
            ProviderLifecycleState::Active
        } else {
            ProviderLifecycleState::Idle
        };
        ProviderStatus {
            configured_enabled: inner.settings.enabled,
            desired_revision: inner.settings.provider_revision.clone(),
            effective_revision: inner.effective_revision.clone(),
            owner_generation: inner.effective_revision.as_ref().map(|_| inner.generation),
            state,
            failure_reason: inner.failure_reason.clone(),
        }
    }

    fn begin_retirement(inner: &mut Inner) -> Option<CancellationToken> {
        inner.retiring = true;
        inner.active.as_ref().map(|job| {
            job.cancel.cancel();
            job.finished.clone()
        })
    }

    pub(crate) fn request_stop(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.closed = true;
        Self::begin_retirement(&mut inner);
    }

    pub(crate) async fn stop(&self) {
        self.request_stop();
        let _control = self.control.lock().await;
        let finished = {
            let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.active.as_ref().map(|job| job.finished.clone())
        };
        if let Some(finished) = finished {
            finished.cancelled().await;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.effective_revision = None;
    }

    pub(crate) async fn reconcile(
        &self,
        settings: &GraphRecomputeConfig,
    ) -> Result<(), AlephError> {
        let _control = self.control.lock().await;
        let finished = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.closed {
                return Err(AlephError::other("graph recompute owner is closed"));
            }
            if inner.settings == *settings && !inner.retiring && inner.failure_reason.is_none() {
                return Ok(());
            }
            Self::begin_retirement(&mut inner)
        };
        if let Some(finished) = finished {
            finished.cancelled().await;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.closed {
            return Err(AlephError::other("graph recompute owner is closed"));
        }
        inner.settings = settings.clone();
        inner.effective_revision = settings.enabled.then(|| settings.provider_revision.clone());
        inner.generation += 1;
        inner.retiring = false;
        inner.failure_reason = None;
        Ok(())
    }

    fn admit(self: &Arc<Self>) -> Result<(JobGuard, DropGuard), RecomputeSkip> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.retiring {
            return Err(RecomputeSkip::Retired);
        }
        if !inner.settings.enabled {
            return Err(RecomputeSkip::Disabled);
        }
        if inner.effective_revision.is_none() {
            return Err(RecomputeSkip::Unavailable);
        }
        if inner.active.is_some() {
            return Err(RecomputeSkip::Busy);
        }
        let job = ActiveJob {
            cancel: CancellationToken::new(),
            finished: CancellationToken::new(),
        };
        let waiter = job.cancel.clone().drop_guard();
        inner.active = Some(job.clone());
        Ok((
            JobGuard {
                owner: self.clone(),
                job,
            },
            waiter,
        ))
    }

    pub(crate) async fn recompute(
        self: &Arc<Self>,
        partition: String,
        store: Arc<dyn NoteStore>,
    ) -> RecomputeOutcome {
        let (job, _waiter) = match self.admit() {
            Ok(admission) => admission,
            Err(reason) => return RecomputeOutcome::Skipped(reason),
        };
        let run = async move { job.run(&partition, store.as_ref()).await };
        let operation = MemoryOperation::current();
        let worker = tokio::spawn(async move {
            match operation {
                Some(operation) => operation.scope(run).await,
                None => run.await,
            }
        });
        match worker.await {
            Ok(outcome) => outcome,
            Err(error) => RecomputeOutcome::Failed(AlephError::other(format!(
                "graph recompute task failed: {error}"
            ))),
        }
    }
}

impl JobGuard {
    async fn run(&self, partition: &str, store: &dyn NoteStore) -> RecomputeOutcome {
        // Keep temporary in-process compute owned until it finishes. The
        // companion runner will observe this same token and kill/reap its child.
        let rows = match compute_rows(partition, store).await {
            Ok(rows) => rows,
            Err(error) => return RecomputeOutcome::Failed(error),
        };
        {
            let inner = self.owner.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.retiring || self.job.cancel.is_cancelled() {
                return RecomputeOutcome::Skipped(RecomputeSkip::Retired);
            }
            // This check admits the entire publication. Retirement holds
            // admission closed and awaits this job before changing generation.
        }
        match rows.publish(partition, store).await {
            Ok(()) => RecomputeOutcome::Published,
            Err(error) => RecomputeOutcome::Failed(error),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn graph_recompute_stop_fences_both_pipelines() {
        let owner = GraphRecomputeOwner::new(GraphRecomputeConfig::default());
        let global = owner.clone();
        let project = owner.clone();
        let (job, caller) = global.admit().unwrap();
        drop(caller);
        assert!(job.job.cancel.is_cancelled());
        assert!(matches!(project.admit(), Err(RecomputeSkip::Busy)));
        let stopping = owner.stop();
        tokio::pin!(stopping);
        assert!(futures::poll!(&mut stopping).is_pending());
        assert_eq!(owner.status().state, ProviderLifecycleState::Stopping);
        assert!(matches!(project.admit(), Err(RecomputeSkip::Retired)));
        drop(job);
        stopping.await;
        assert_eq!(owner.status().effective_revision, None);
    }

    #[tokio::test]
    async fn graph_recompute_healthy_noop_preserves_generation() {
        let settings = GraphRecomputeConfig::default();
        let owner = GraphRecomputeOwner::new(settings.clone());
        let before = owner.status();
        owner.reconcile(&settings).await.unwrap();
        assert_eq!(owner.status(), before);
        owner
            .reconcile(&GraphRecomputeConfig {
                enabled: false,
                ..settings
            })
            .await
            .unwrap();
        assert!(matches!(owner.admit(), Err(RecomputeSkip::Disabled)));
    }
}
