//! Owns graph recompute admission, execution and publication for one Memory mount.

mod input;
mod install;
mod process;

use aleph_graph_provider_ipc::{
    GraphDerivedRows, JobIdentity, RecomputeRequest, Request, Response,
};
use aleph_protocol::capability::{ProviderLifecycleState, ProviderStatus};
use tokio_util::sync::{CancellationToken, DropGuard};

use crate::config::types::memory::dreaming::GraphRecomputeConfig;
use crate::error::AlephError;
use crate::gateway::pty::provider_install::InstalledTerminalProvider;
use crate::memory::notes::store::NoteStore;
use crate::memory::runtime::MemoryOperation;
use crate::sync_primitives::{Arc, Mutex};

use self::process::{ProviderError, CONTROL_TIMEOUT, JOB_TIMEOUT};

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
    shutdown: CancellationToken,
    inner: Mutex<Inner>,
}

struct Inner {
    settings: GraphRecomputeConfig,
    artifact: Option<Arc<InstalledTerminalProvider>>,
    generation: u64,
    next_request_id: u64,
    active: Option<ActiveJob>,
    retiring: bool,
    failure_reason: Option<&'static str>,
    cleanup_unconfirmed: bool,
}

#[derive(Clone)]
struct ActiveJob {
    cancel: CancellationToken,
    finished: CancellationToken,
}

struct JobGuard {
    owner: Arc<GraphRecomputeOwner>,
    job: ActiveJob,
    artifact: Arc<InstalledTerminalProvider>,
    identity: JobIdentity,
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
        Arc::new(Self {
            control: tokio::sync::Mutex::new(()),
            shutdown: CancellationToken::new(),
            inner: Mutex::new(Inner {
                settings,
                artifact: None,
                generation: 1,
                next_request_id: 1,
                active: None,
                retiring: false,
                failure_reason: None,
                cleanup_unconfirmed: false,
            }),
        })
    }

    pub(crate) async fn boot(&self, settings: GraphRecomputeConfig) {
        let _control = self.control.lock().await;
        let artifact = if settings.enabled {
            match install::resolve(settings.provider_revision.clone(), None).await {
                Ok(artifact) => Some(artifact),
                Err(error) => {
                    tracing::debug!(%error, "graph provider unavailable at Memory startup");
                    None
                }
            }
        } else {
            None
        };
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if !self.shutdown.is_cancelled() {
            inner.failure_reason =
                (settings.enabled && artifact.is_none()).then_some("artifact_unavailable");
            inner.settings = settings;
            inner.artifact = artifact;
        }
    }

    pub(crate) fn status(&self) -> ProviderStatus {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let state = if inner.retiring && inner.active.is_some() {
            ProviderLifecycleState::Stopping
        } else if inner.cleanup_unconfirmed {
            ProviderLifecycleState::Unavailable
        } else if !inner.settings.enabled {
            ProviderLifecycleState::Disabled
        } else if inner.retiring || inner.artifact.is_none() {
            ProviderLifecycleState::Unavailable
        } else if inner.active.is_some() {
            ProviderLifecycleState::Active
        } else {
            ProviderLifecycleState::Idle
        };
        ProviderStatus {
            configured_enabled: inner.settings.enabled,
            desired_revision: inner.settings.provider_revision.clone(),
            effective_revision: inner
                .artifact
                .as_ref()
                .map(|artifact| artifact.revision.clone()),
            owner_generation: inner.artifact.as_ref().map(|_| inner.generation),
            state,
            failure_reason: inner.failure_reason.map(str::to_owned),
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
        self.shutdown.cancel();
        Self::begin_retirement(&mut inner);
    }

    pub(crate) async fn stop(&self) -> Result<(), AlephError> {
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
        inner.artifact = None;
        Self::confirm_cleanup(&inner)
    }

    fn confirm_cleanup(inner: &Inner) -> Result<(), AlephError> {
        if inner.cleanup_unconfirmed {
            return Err(AlephError::other(
                "graph provider cleanup was not confirmed",
            ));
        }
        Ok(())
    }

    fn record_failure(&self, code: &'static str, unconfirmed: bool) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.failure_reason = Some(code);
        inner.cleanup_unconfirmed |= unconfirmed;
    }

    pub(crate) async fn reconcile(
        &self,
        settings: &GraphRecomputeConfig,
    ) -> Result<(), AlephError> {
        self.reconcile_at(settings, None).await
    }

    async fn reconcile_at(
        &self,
        settings: &GraphRecomputeConfig,
        server: Option<std::path::PathBuf>,
    ) -> Result<(), AlephError> {
        let _control = self.control.lock().await;
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            Self::confirm_cleanup(&inner)?;
            if self.shutdown.is_cancelled() {
                return Err(AlephError::other("graph recompute owner is closed"));
            }
            if inner.settings == *settings && inner.failure_reason.is_none() && !inner.retiring {
                return Ok(());
            }
            inner.settings = settings.clone();
        }
        let candidate = if settings.enabled {
            Some(
                self.preflight(settings.provider_revision.clone(), server)
                    .await?,
            )
        } else {
            None
        };
        let finished = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            Self::confirm_cleanup(&inner)?;
            Self::begin_retirement(&mut inner)
        };
        if let Some(finished) = finished {
            finished.cancelled().await;
        }
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        Self::confirm_cleanup(&inner)?;
        if self.shutdown.is_cancelled() {
            return Err(AlephError::other("graph recompute owner is closed"));
        }
        inner.generation = inner
            .generation
            .checked_add(1)
            .ok_or_else(|| AlephError::other("graph provider generations exhausted"))?;
        inner.artifact = candidate;
        inner.retiring = false;
        inner.failure_reason = None;
        Ok(())
    }

    async fn preflight(
        &self,
        revision: String,
        server: Option<std::path::PathBuf>,
    ) -> Result<Arc<InstalledTerminalProvider>, AlephError> {
        let artifact = install::resolve(revision, server).await.map_err(|error| {
            self.record_failure("artifact_unavailable", false);
            AlephError::other(error.to_string())
        })?;
        let error = match process::exchange(
            &artifact,
            &Request::Handshake,
            &self.shutdown,
            CONTROL_TIMEOUT,
        )
        .await
        {
            Ok(Response::Handshake) => return Ok(artifact),
            Ok(Response::Recomputed(_)) => {
                ProviderError::Io(std::io::Error::other("expected graph provider handshake"))
            }
            Err(error) => error,
        };
        self.record_failure("preflight_failed", matches!(error, ProviderError::Reap(_)));
        Err(AlephError::other(error.to_string()))
    }

    fn admit(self: &Arc<Self>, partition: String) -> Result<(JobGuard, DropGuard), RecomputeSkip> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.retiring {
            return Err(RecomputeSkip::Retired);
        }
        if !inner.settings.enabled {
            return Err(RecomputeSkip::Disabled);
        }
        if inner.cleanup_unconfirmed {
            return Err(RecomputeSkip::Unavailable);
        }
        let artifact = inner.artifact.clone().ok_or(RecomputeSkip::Unavailable)?;
        if inner.active.is_some() {
            return Err(RecomputeSkip::Busy);
        }
        let identity = JobIdentity {
            generation: inner.generation,
            request_id: inner.next_request_id,
            partition,
        };
        inner.next_request_id = inner
            .next_request_id
            .checked_add(1)
            .ok_or(RecomputeSkip::Unavailable)?;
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
                artifact,
                identity,
            },
            waiter,
        ))
    }

    pub(crate) async fn recompute(
        self: &Arc<Self>,
        partition: String,
        store: Arc<dyn NoteStore>,
    ) -> RecomputeOutcome {
        let (job, _waiter) = match self.admit(partition) {
            Ok(admission) => admission,
            Err(reason) => return RecomputeOutcome::Skipped(reason),
        };
        let operation = MemoryOperation::current();
        let worker = tokio::spawn(async move {
            let run = job.run(store.as_ref());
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
    async fn compute(&self, store: &dyn NoteStore) -> Result<GraphDerivedRows, ProviderError> {
        let partition = &self.identity.partition;
        let load = async {
            let graph = input::snapshot(partition, store).await?;
            let documents = if graph.nodes.len() < 2 {
                Vec::new()
            } else {
                input::documents(partition, &graph, store).await?
            };
            Ok::<_, AlephError>((graph, documents))
        };
        let (graph, documents) = tokio::select! {
            biased;
            () = self.job.cancel.cancelled() => return Err(ProviderError::Cancelled),
            result = load => result.map_err(std::io::Error::other)?,
        };
        if graph.nodes.len() < 2 {
            return Ok(GraphDerivedRows::default());
        }
        let request = Request::Recompute(RecomputeRequest {
            identity: self.identity.clone(),
            graph,
            documents,
        });
        let response =
            process::exchange(&self.artifact, &request, &self.job.cancel, JOB_TIMEOUT).await?;
        let (Response::Recomputed(response), Request::Recompute(request)) = (response, request)
        else {
            return Err(std::io::Error::other("expected graph recompute result").into());
        };
        response.validate(&request.identity, &request.graph)?;
        Ok(response.derived)
    }

    async fn run(&self, store: &dyn NoteStore) -> RecomputeOutcome {
        let rows = match self.compute(store).await {
            Ok(rows) => rows,
            Err(ProviderError::Cancelled) => {
                return RecomputeOutcome::Skipped(RecomputeSkip::Retired)
            }
            Err(error) => {
                if matches!(error, ProviderError::Reap(_)) {
                    self.owner.record_failure("cleanup_unconfirmed", true);
                }
                return RecomputeOutcome::Failed(AlephError::other(error.to_string()));
            }
        };
        {
            let inner = self.owner.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.retiring
                || self.job.cancel.is_cancelled()
                || inner.generation != self.identity.generation
            {
                return RecomputeOutcome::Skipped(RecomputeSkip::Retired);
            }
            // Retirement waits for the publication admitted here to settle.
        }
        match store
            .replace_graph_derived(&self.identity.partition, &rows)
            .await
        {
            Ok(()) => RecomputeOutcome::Published,
            Err(error) => RecomputeOutcome::Failed(error),
        }
    }
}

#[cfg(all(test, unix))]
mod tests;
