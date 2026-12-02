//! Owned, lazy Core-side connection to the terminal companion.

#[cfg(unix)]
use aleph_protocol::terminal_provider::UNIX_GUARDIAN_RECLAIMED_EXECUTOR_CRASH;
use std::collections::HashMap;
#[cfg(unix)]
use std::io;
use std::path::{Path, PathBuf};
use std::process::{ExitStatus, Stdio};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use aleph_protocol::terminal_provider::{
    Generation, HostFrame, ProviderEvent, ProviderFailure, ProviderFrame, ProviderOperation,
    ProviderReply, ProviderRequest, RequestId, TERMINAL_PROVIDER_PROTOCOL,
};
use aleph_terminal_provider_ipc::{MAX_IN_FLIGHT, read_frame, write_frame};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite};
use tokio::process::{Child, Command};
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{self, Instant};
use tokio_util::sync::CancellationToken;

use crate::capability::provider::{ProviderHandle, ProviderLifecycleError, ProviderState};

use super::provider_install::resolve_terminal_provider;
use crate::config::TerminalConfig;

mod idle;
mod reconcile;
use super::TerminalResidual;
pub(crate) use idle::GenerationWork;
use idle::{GenerationActivity, IDLE_STOP_WAIT};
pub(crate) use reconcile::TerminalConfigReceipt;

#[cfg(windows)]
pub(crate) mod windows_job;
#[cfg(windows)]
use windows_job::ManagedJob;

const HELLO_WAIT: Duration = Duration::from_secs(3);
const CONFIG_WAIT: Duration = Duration::from_secs(5);
const REQUEST_WAIT: Duration = Duration::from_secs(15);
const STOP_RECEIPT_WAIT: Duration = Duration::from_secs(3);
const CHILD_WAIT: Duration = Duration::from_secs(2);
const OPERATIONS: [ProviderOperation; 6] = [
    ProviderOperation::Spawn,
    ProviderOperation::Input,
    ProviderOperation::Resize,
    ProviderOperation::Snapshot,
    ProviderOperation::History,
    ProviderOperation::Close,
];

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub(crate) enum TerminalProviderError {
    #[error("terminal provider is disabled")]
    Disabled,
    #[error("terminal provider generation {0} is unavailable")]
    Unavailable(u64),
    #[error("terminal provider startup: {0}")]
    Startup(String),
    #[error("terminal provider startup wait expired")]
    StartupDeadline,
    #[error("terminal provider request cancelled before submission")]
    Cancelled,
    #[error("terminal provider request expired before submission")]
    RequestDeadline,
    #[error("terminal provider request capacity is exhausted")]
    Busy,
    #[error("terminal provider rejected a request: {0:?}")]
    Rejected(ProviderFailure),
    #[error("terminal provider connection: {0}")]
    Connection(String),
    #[error(
        "terminal provider request {id:?} in generation {generation} has an unknown outcome: {detail}"
    )]
    UnknownOutcome {
        generation: u64,
        id: RequestId,
        detail: String,
    },
}

type Outcome = Result<ProviderReply, TerminalProviderError>;
type Startup = Result<u64, TerminalProviderError>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CleanupEvidence {
    NoChild,
    PreReadyExit { status: ExitStatus },
    Stopped { status: ExitStatus },
    ReclaimedCrash { status: ExitStatus },
    Unconfirmed(TerminalResidual),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct TerminalProviderSnapshot {
    pub state: ProviderState,
    pub generation: u64,
    pub enabled: bool,
    pub desired_revision: Option<String>,
    pub active_revision: Option<String>,
    pub cleanup: Option<CleanupEvidence>,
}

#[derive(Debug)]
pub(crate) enum TerminalProviderNotification {
    Event {
        generation: u64,
        session_id: String,
        event: ProviderEvent,
    },
    Revoked {
        generation: u64,
    },
    Settled {
        generation: u64,
        evidence: CleanupEvidence,
    },
}

type Sink = dyn Fn(TerminalProviderNotification) + Send + Sync;

pub(crate) struct TerminalProviderRuntime {
    inner: Arc<Inner>,
}

struct Inner {
    provider: ProviderHandle,
    server: PathBuf,
    notify: Box<Sink>,
    state: Mutex<State>,
    reconcile_gate: tokio::sync::Mutex<()>,
    #[cfg(test)]
    startup_order: tests::StartupOrder,
}

struct State {
    enabled: bool,
    idle_timeout_seconds: u32,
    idle_stopping: bool,
    selected_revision: Option<String>,
    desired_revision: Option<String>,
    revision_pending: bool,
    intent: u64,
    active: Option<Active>,
    candidate: Option<Candidate>,
    active_revision: Option<String>,
    active_digest: Option<[u8; 32]>,
    cleanup: Option<CleanupEvidence>,
}

struct Candidate {
    active: Active,
    promote: oneshot::Sender<()>,
}

struct Active {
    identity: Arc<()>,
    activity: Arc<GenerationActivity>,
    generation: u64,
    ready: watch::Receiver<Option<Startup>>,
    finished: watch::Receiver<Option<CleanupEvidence>>,
    stop: CancellationToken,
    retry: Arc<Notify>,
    requests: mpsc::Sender<Queued>,
    capacity: Arc<Semaphore>,
    worker: JoinHandle<()>,
}

enum SpawnAdmission {
    Ready(GenerationWork),
    Starting(GenerationWork, watch::Receiver<Option<Startup>>),
    IdleStop(u64, watch::Receiver<Option<CleanupEvidence>>),
}

impl TerminalProviderRuntime {
    /// The caller transfers transition authority for this existing handle here.
    /// Constructing or enabling the runtime does not resolve or start the companion.
    pub(crate) fn new(
        provider: ProviderHandle,
        terminal: &TerminalConfig,
        server: PathBuf,
        notify: impl Fn(TerminalProviderNotification) + Send + Sync + 'static,
    ) -> Result<Self, ProviderLifecycleError> {
        let enabled = terminal.enabled;
        let desired = if enabled {
            ProviderState::Cold
        } else {
            ProviderState::Disabled
        };
        let current = provider.state();
        if current != desired {
            provider.transition(desired)?;
        }
        Ok(Self {
            inner: Arc::new(Inner {
                provider,
                server,
                notify: Box::new(notify),
                state: Mutex::new(State {
                    enabled,
                    idle_timeout_seconds: terminal.idle_timeout_seconds,
                    idle_stopping: false,
                    selected_revision: terminal.provider_revision.clone(),
                    desired_revision: terminal.provider_revision.clone(),
                    revision_pending: false,
                    intent: 0,
                    active: None,
                    candidate: None,
                    active_revision: None,
                    active_digest: None,
                    cleanup: None,
                }),
                reconcile_gate: tokio::sync::Mutex::new(()),
                #[cfg(test)]
                startup_order: tests::StartupOrder::default(),
            }),
        })
    }

    pub(crate) fn snapshot(&self) -> TerminalProviderSnapshot {
        let state = self.inner.state();
        let (provider, generation) = self.inner.provider.snapshot();
        TerminalProviderSnapshot {
            state: provider,
            generation,
            enabled: state.enabled,
            desired_revision: state.desired_revision.clone(),
            active_revision: state.active_revision.clone(),
            cleanup: state
                .candidate
                .as_ref()
                .and_then(|candidate| candidate.active.finished.borrow().clone())
                .filter(|evidence| matches!(evidence, CleanupEvidence::Unconfirmed(_)))
                .or_else(|| state.cleanup.clone()),
        }
    }

    #[cfg(test)]
    pub(crate) fn enable(&self) -> Result<(), ProviderLifecycleError> {
        let mut state = self.inner.state();
        state.enabled = true;
        if self.inner.provider.state() == ProviderState::Disabled {
            self.inner.provider.transition(ProviderState::Cold)?;
        }
        Ok(())
    }

    #[cfg(test)]
    pub(crate) async fn ensure_ready(&self) -> Result<u64, TerminalProviderError> {
        self.ensure_spawn_ready()
            .await
            .map(|work| work.generation())
    }

    pub(crate) async fn ensure_spawn_ready(&self) -> Result<GenerationWork, TerminalProviderError> {
        let mut idle_wait_until = None;
        let (work, mut ready) = loop {
            match self.spawn_admission()? {
                SpawnAdmission::Ready(work) => return Ok(work),
                SpawnAdmission::Starting(work, ready) => break (work, ready),
                SpawnAdmission::IdleStop(generation, mut finished) => {
                    let until =
                        *idle_wait_until.get_or_insert_with(|| Instant::now() + IDLE_STOP_WAIT);
                    time::timeout_at(until, finished.wait_for(Option::is_some))
                        .await
                        .map_err(|_| TerminalProviderError::Unavailable(generation))?
                        .map_err(|_| TerminalProviderError::Unavailable(generation))?;
                }
            }
        };
        let outcome = time::timeout(CONFIG_WAIT, ready.wait_for(Option::is_some))
            .await
            .map_err(|_| TerminalProviderError::StartupDeadline)?
            .map_err(|_| {
                TerminalProviderError::Startup("startup worker ended without a result".into())
            })?;
        let generation = outcome.as_ref().expect("ready result predicate").clone()?;
        self.inner
            .provider
            .acquire_call(generation)
            .map_err(|_| TerminalProviderError::Unavailable(generation))?;
        Ok(work)
    }

    fn spawn_admission(&self) -> Result<SpawnAdmission, TerminalProviderError> {
        let mut state = self.inner.state();
        let (provider, generation) = self.inner.provider.snapshot();
        let unavailable = || TerminalProviderError::Unavailable(generation);
        if !state.enabled {
            return Err(TerminalProviderError::Disabled);
        }
        if state.idle_stopping {
            let active = state
                .active
                .as_ref()
                .filter(|active| active.generation == generation)
                .ok_or_else(unavailable)?;
            match active.finished.borrow().as_ref() {
                Some(CleanupEvidence::Unconfirmed(_)) => return Err(unavailable()),
                Some(_) => {}
                None => {
                    return Ok(SpawnAdmission::IdleStop(
                        generation,
                        active.finished.clone(),
                    ));
                }
            }
            state.idle_stopping = false;
        }
        match provider {
            ProviderState::Ready => {
                let active = self.admitted_active(&state, generation)?;
                Ok(SpawnAdmission::Ready(active.activity.reserve(generation)))
            }
            ProviderState::Starting => {
                let active = state.active.as_ref().ok_or_else(unavailable)?;
                Ok(SpawnAdmission::Starting(
                    active.activity.reserve(generation),
                    active.ready.clone(),
                ))
            }
            ProviderState::Stopping | ProviderState::Disabled => Err(unavailable()),
            _ if state.candidate.is_some()
                || matches!(state.cleanup, Some(CleanupEvidence::Unconfirmed(_))) =>
            {
                Err(unavailable())
            }
            _ => {
                let (generation, ready) = self.inner.start(&mut state, None)?;
                let active = state.active.as_ref().expect("started provider is owned");
                Ok(SpawnAdmission::Starting(
                    active.activity.reserve(generation),
                    ready,
                ))
            }
        }
    }

    pub(crate) fn reserve_work(
        &self,
        generation: u64,
    ) -> Result<GenerationWork, TerminalProviderError> {
        let state = self.inner.state();
        let active = self.admitted_active(&state, generation)?;
        Ok(active.activity.reserve(generation))
    }

    /// A caller may transfer this ticket to its own settlement task before
    /// waiting for a public reply. Submitted work survives waiter cancellation.
    pub(crate) fn submit(
        &self,
        generation: u64,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> Result<TerminalRequestTicket, TerminalProviderError> {
        if cancel.is_cancelled() {
            return Err(TerminalProviderError::Cancelled);
        }
        let state = self.inner.state();
        let active = self.admitted_active(&state, generation)?;
        let permit = active
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| TerminalProviderError::Busy)?;
        let work = active.activity.reserve(generation);
        Self::enqueue(active, request, cancel, permit, work)
    }

    /// Await capacity for an accepted Core obligation before submitting its only request.
    pub(crate) async fn submit_cleanup(
        &self,
        generation: u64,
        request: ProviderRequest,
    ) -> Result<TerminalRequestTicket, TerminalProviderError> {
        let (capacity, stop, work) = {
            let state = self.inner.state();
            let active = self.admitted_active(&state, generation)?;
            (
                active.capacity.clone(),
                active.stop.clone(),
                active.activity.reserve(generation),
            )
        };
        let permit = wait_for_cleanup_capacity(capacity, stop, generation).await?;
        let state = self.inner.state();
        let active = self.admitted_active(&state, generation)?;
        Self::enqueue(active, request, CancellationToken::new(), permit, work)
    }

    fn admitted_active<'a>(
        &self,
        state: &'a State,
        generation: u64,
    ) -> Result<&'a Active, TerminalProviderError> {
        self.inner
            .provider
            .acquire_call(generation)
            .map_err(|_| TerminalProviderError::Unavailable(generation))?;
        state
            .active
            .as_ref()
            .filter(|active| active.generation == generation)
            .ok_or(TerminalProviderError::Unavailable(generation))
    }

    fn enqueue(
        active: &Active,
        request: ProviderRequest,
        cancel: CancellationToken,
        permit: OwnedSemaphorePermit,
        work: GenerationWork,
    ) -> Result<TerminalRequestTicket, TerminalProviderError> {
        let generation = active.generation;
        let (complete, result) = oneshot::channel();
        let abandoned = CancellationToken::new();
        active
            .requests
            .try_send(Queued {
                request,
                cancel,
                abandoned: abandoned.clone(),
                complete,
                permit,
                work,
                deadline: Instant::now() + REQUEST_WAIT,
            })
            .map_err(|_| TerminalProviderError::Unavailable(generation))?;
        Ok(TerminalRequestTicket {
            generation,
            result,
            abandoned,
        })
    }

    pub(crate) async fn invoke(
        &self,
        generation: u64,
        request: ProviderRequest,
        cancel: CancellationToken,
    ) -> Outcome {
        if cancel.is_cancelled() {
            return Err(TerminalProviderError::Cancelled);
        }
        let _work = self.reserve_work(generation)?;
        let outcome = self.submit(generation, request, cancel)?.wait().await;
        if matches!(outcome, Ok(_) | Err(TerminalProviderError::Rejected(_))) {
            self.inner
                .provider
                .acquire_call(generation)
                .map_err(|_| TerminalProviderError::Unavailable(generation))?;
        }
        outcome
    }

    pub(crate) fn reclaim_generation(&self, generation: u64) {
        let state = self.inner.state();
        if let Ok(active) = self.admitted_active(&state, generation) {
            let _ = self.inner.provider.transition(ProviderState::Stopping);
            active.stop.cancel();
        }
    }

    #[cfg(test)]
    pub(crate) async fn disable(&self) -> Result<(), TerminalResidual> {
        self.submit_disable()?.wait().await
    }
}

async fn wait_for_cleanup_capacity(
    capacity: Arc<Semaphore>,
    stop: CancellationToken,
    generation: u64,
) -> Result<OwnedSemaphorePermit, TerminalProviderError> {
    tokio::select! {
        biased;
        _ = stop.cancelled() => Err(TerminalProviderError::Unavailable(generation)),
        acquired = time::timeout(REQUEST_WAIT, capacity.acquire_owned()) => acquired
            .map_err(|_| TerminalProviderError::RequestDeadline)?
            .map_err(|_| TerminalProviderError::Unavailable(generation)),
    }
}

impl Drop for TerminalProviderRuntime {
    fn drop(&mut self) {
        let mut state = self.inner.state();
        state.enabled = false;
        if matches!(
            self.inner.provider.state(),
            ProviderState::Starting | ProviderState::Ready
        ) {
            let _ = self.inner.provider.transition(ProviderState::Stopping);
        }
        for active in state
            .active
            .iter()
            .chain(state.candidate.iter().map(|candidate| &candidate.active))
        {
            active.stop.cancel();
        }
    }
}

impl Inner {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn start(
        self: &Arc<Self>,
        state: &mut State,
        installed: Option<VerifiedRevision>,
    ) -> Result<(u64, watch::Receiver<Option<Startup>>), TerminalProviderError> {
        let generation = self
            .provider
            .transition(ProviderState::Starting)
            .map_err(|error| TerminalProviderError::Startup(error.to_string()))?
            .generation;
        let source = match installed {
            Some(installed) => LaunchSource::Verified(installed),
            None => LaunchSource::Selection {
                revision: state.selected_revision.clone(),
                intent: state.intent,
            },
        };
        let active = self.spawn_instance(generation, source, None);
        let ready = active.ready.clone();
        state.cleanup = None;
        state.idle_stopping = false;
        state.active = Some(active);
        Ok((generation, ready))
    }

    fn spawn_instance(
        self: &Arc<Self>,
        generation: u64,
        source: LaunchSource,
        preflight: Option<PrivatePreflight>,
    ) -> Active {
        let identity = Arc::new(());
        let (ready_tx, ready) = watch::channel(None);
        let (finished_tx, finished) = watch::channel(None);
        let (requests, request_rx) = mpsc::channel(MAX_IN_FLIGHT);
        let stop = CancellationToken::new();
        let retry = Arc::new(Notify::new());
        let instance = Instance {
            inner: self.clone(),
            identity: identity.clone(),
            generation,
            requests: request_rx,
            stop: stop.clone(),
            retry: retry.clone(),
            ready: ready_tx,
            finished: finished_tx,
        };
        let worker = tokio::spawn(instance.run(source, preflight));
        Active {
            identity,
            activity: GenerationActivity::new(),
            generation,
            ready,
            finished,
            stop,
            retry,
            requests,
            capacity: Arc::new(Semaphore::new(MAX_IN_FLIGHT)),
            worker,
        }
    }

    fn is_active(&self, identity: &Arc<()>, generation: u64) -> bool {
        self.state().active.as_ref().is_some_and(|active| {
            active.generation == generation && Arc::ptr_eq(&active.identity, identity)
        })
    }

    fn observe_startup_selection(
        &self,
        identity: &Arc<()>,
        generation: u64,
        intent: u64,
        revision: Option<&str>,
    ) {
        let mut state = self.state();
        if state.intent == intent
            && self.provider.snapshot() == (ProviderState::Starting, generation)
            && state
                .active
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(&active.identity, identity))
        {
            state.desired_revision = revision.map(str::to_owned);
        }
    }

    fn publish_ready(
        self: &Arc<Self>,
        generation: u64,
        revision: String,
        digest: [u8; 32],
    ) -> bool {
        let mut state = self.state();
        if !state.enabled || self.provider.snapshot() != (ProviderState::Starting, generation) {
            return false;
        }
        if self
            .provider
            .with_ready_commit(generation, |_| {
                state.active_revision = Some(revision);
                state.active_digest = Some(digest);
                Ok::<_, crate::capability::provider::ProviderCallError>(())
            })
            .is_err()
        {
            return false;
        }
        let active = state.active.as_ref().expect("ready provider is owned");
        idle::monitor(self, active);
        true
    }

    fn revoke(&self, generation: u64, ready: bool) {
        {
            let owner = self.state();
            let (state, current) = self.provider.snapshot();
            if current != generation {
                return;
            }
            if matches!(state, ProviderState::Starting | ProviderState::Ready) {
                let _ = self.provider.transition(ProviderState::Stopping);
            }
            if let Some(active) = owner
                .active
                .as_ref()
                .filter(|active| active.generation == generation)
            {
                // A fault revokes observation without requesting a graceful stop.
                active.activity.revoke();
            }
        }
        if ready {
            self.notify(TerminalProviderNotification::Revoked { generation });
        }
    }

    fn notify(&self, notification: TerminalProviderNotification) {
        let result =
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| (self.notify)(notification)));
        if result.is_err() {
            tracing::error!("terminal provider notification sink panicked");
        }
    }

    fn record_cleanup(&self, generation: u64, evidence: CleanupEvidence, failed: bool) {
        let mut state = self.state();
        if !state
            .active
            .as_ref()
            .is_some_and(|active| active.generation == generation)
        {
            return;
        }
        let unconfirmed = matches!(evidence, CleanupEvidence::Unconfirmed(_));
        state.cleanup = Some(evidence);
        let provider = self.provider.state();
        if unconfirmed || failed && state.enabled {
            if provider == ProviderState::Stopping {
                let _ = self.provider.transition(ProviderState::Failed);
            }
        } else {
            if matches!(provider, ProviderState::Stopping | ProviderState::Failed) {
                let _ = self.provider.transition(ProviderState::Stopped);
            }
            if state.enabled {
                let _ = self.provider.transition(ProviderState::Cold);
            } else if state.candidate.is_none() {
                let _ = self.disable_settled(self.provider.state(), generation);
            }
        }
        if !unconfirmed {
            state.active_revision = None;
            state.active_digest = None;
        }
    }

    fn disable_settled(
        &self,
        provider: ProviderState,
        generation: u64,
    ) -> Result<(), TerminalResidual> {
        if provider != ProviderState::Disabled {
            self.provider
                .transition(ProviderState::Disabled)
                .map_err(|error| residual(generation, error))?;
        }
        Ok(())
    }
}

fn residual(generation: u64, error: impl std::fmt::Display) -> TerminalResidual {
    TerminalResidual {
        generation,
        detail: error.to_string(),
    }
}

pub(crate) struct TerminalRequestTicket {
    generation: u64,
    result: oneshot::Receiver<Outcome>,
    abandoned: CancellationToken,
}

impl TerminalRequestTicket {
    /// A verified wire outcome can settle journal work even after revocation.
    /// Publishing to a caller or subscriber separately requires current admission.
    pub(crate) async fn wait(mut self) -> Outcome {
        (&mut self.result)
            .await
            .unwrap_or(Err(TerminalProviderError::Unavailable(self.generation)))
    }
}

impl Drop for TerminalRequestTicket {
    fn drop(&mut self) {
        self.abandoned.cancel();
    }
}

struct Queued {
    request: ProviderRequest,
    cancel: CancellationToken,
    abandoned: CancellationToken,
    complete: oneshot::Sender<Outcome>,
    permit: OwnedSemaphorePermit,
    work: GenerationWork,
    deadline: Instant,
}

struct Instance {
    inner: Arc<Inner>,
    identity: Arc<()>,
    generation: u64,
    requests: mpsc::Receiver<Queued>,
    stop: CancellationToken,
    retry: Arc<Notify>,
    ready: watch::Sender<Option<Startup>>,
    finished: watch::Sender<Option<CleanupEvidence>>,
}

impl Instance {
    async fn run(mut self, source: LaunchSource, mut preflight: Option<PrivatePreflight>) {
        let server = self.inner.server.clone();
        let stop = self.stop.clone();
        let inner = self.inner.clone();
        let identity = self.identity.clone();
        let generation = self.generation;
        let launch = tokio::task::spawn_blocking(move || {
            launch(&server, source, &stop, |intent, revision| {
                inner.observe_startup_selection(&identity, generation, intent, revision);
            })
        })
        .await;
        let Launched {
            mut child,
            revision,
            digest,
            #[cfg(windows)]
            job,
        } = match launch {
            Ok(Ok(launched)) => launched,
            error => {
                let error = match error {
                    Ok(Err(error)) => error,
                    Err(error) => TerminalProviderError::Startup(error.to_string()),
                    Ok(Ok(_)) => unreachable!(),
                };
                self.reject_startup(&mut preflight, &error);
                self.finish(CleanupEvidence::NoChild, !self.stop.is_cancelled());
                return;
            }
        };
        // The trusted Windows executable cannot receive any work before Hello.
        // Assign and verify containment while both private pipes are still held.
        #[cfg(windows)]
        let containment = child
            .raw_handle()
            .ok_or_else(|| std::io::Error::other("child is missing its process handle"))
            .and_then(|handle| job.assign(handle))
            .and_then(|()| match job.active_processes()? {
                1 => Ok(()),
                count => Err(std::io::Error::other(format!(
                    "unexpected initial Job process count {count}"
                ))),
            })
            .map_err(|error| TerminalProviderError::Startup(error.to_string()));
        #[cfg(unix)]
        let containment: Result<(), TerminalProviderError> = Ok(());
        let mut admitted = false;
        let mut stop_received = false;
        let error = if let Err(error) = containment {
            drop(child.stdin.take());
            drop(child.stdout.take());
            error
        } else if let (Some(mut input), Some(mut output)) =
            (child.stdin.take(), child.stdout.take())
        {
            #[cfg(test)]
            self.inner.startup_order.before_hello.pause().await;
            let generation = Generation(self.generation);
            let nonce: [u8; 16] = rand::random();
            let result = tokio::select! {
                biased;
                _ = self.stop.cancelled() => Err(TerminalProviderError::Unavailable(self.generation)),
                result = time::timeout(HELLO_WAIT, handshake(&mut input, &mut output, generation, nonce, &revision)) => {
                    result.unwrap_or_else(|_| Err(TerminalProviderError::Startup("hello wait expired".into())))
                }
            };
            let result = match result {
                Ok(()) => {
                    self.await_promotion(&mut preflight, &mut child, &mut output)
                        .await
                }
                Err(error) => Err(error),
            };
            match result {
                Ok(())
                    if self.inner.is_active(&self.identity, self.generation)
                        && self.inner.publish_ready(self.generation, revision, digest) =>
                {
                    admitted = true;
                    self.ready.send_replace(Some(Ok(self.generation)));
                    match connect(
                        &self.inner,
                        generation,
                        input,
                        output,
                        &mut self.requests,
                        &self.stop,
                    )
                    .await
                    {
                        Ok(()) => {
                            stop_received = true;
                            TerminalProviderError::Unavailable(self.generation)
                        }
                        Err(error) => error,
                    }
                }
                Ok(()) => TerminalProviderError::Unavailable(self.generation),
                Err(error) => error,
            }
        } else {
            TerminalProviderError::Startup("child is missing its private pipes".into())
        };
        if !admitted {
            self.reject_startup(&mut preflight, &error);
        }
        self.requests.close();
        while let Ok(queued) = self.requests.try_recv() {
            let _ = queued
                .complete
                .send(Err(TerminalProviderError::Unavailable(self.generation)));
        }
        #[cfg(windows)]
        if !stop_received {
            self.terminate_job(&job);
        }
        let status = self.wait_child(&mut child).await;
        #[cfg(windows)]
        self.wait_job(&job).await;
        self.settle_child(status, admitted, stop_received, &error);
    }

    async fn await_promotion(
        &self,
        preflight: &mut Option<PrivatePreflight>,
        child: &mut Child,
        output: &mut (impl AsyncRead + Unpin),
    ) -> Result<(), TerminalProviderError> {
        let Some(PrivatePreflight { verified, promote }) = preflight.take() else {
            return Ok(());
        };
        if verified.send(Ok(())).is_err() {
            return Err(TerminalProviderError::Unavailable(self.generation));
        }
        let mut extra = [0];
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => Err(TerminalProviderError::Unavailable(self.generation)),
            result = child.wait() => Err(TerminalProviderError::Startup(format!("candidate exited before promotion: {result:?}"))),
            result = output.read(&mut extra) => Err(TerminalProviderError::Startup(format!("candidate produced unexpected private pipe activity: {result:?}"))),
            result = promote => result.map_err(|_| TerminalProviderError::Unavailable(self.generation)),
        }
    }

    fn reject_startup(
        &self,
        preflight: &mut Option<PrivatePreflight>,
        error: &TerminalProviderError,
    ) {
        if let Some(preflight) = preflight.take() {
            let _ = preflight.verified.send(Err(error.clone()));
        }
        if self.inner.is_active(&self.identity, self.generation) {
            self.inner.revoke(self.generation, false);
        }
        self.ready.send_replace(Some(Err(error.clone())));
    }

    #[cfg(windows)]
    fn terminate_job(&self, job: &ManagedJob) {
        if let Err(error) = job.terminate() {
            self.finish(
                CleanupEvidence::Unconfirmed(residual(self.generation, error)),
                true,
            );
        }
    }

    #[cfg(windows)]
    async fn wait_job(&self, job: &ManagedJob) {
        let mut deadline = Instant::now() + CHILD_WAIT;
        loop {
            let detail = match job.active_processes() {
                Ok(0) => return,
                Ok(count) if Instant::now() >= deadline => {
                    format!("Core Job still contains {count} processes")
                }
                Err(error) => error.to_string(),
                Ok(_) => {
                    time::sleep(Duration::from_millis(20)).await;
                    continue;
                }
            };
            self.finish(
                CleanupEvidence::Unconfirmed(residual(self.generation, detail)),
                true,
            );
            self.terminate_job(job);
            deadline = Instant::now() + CHILD_WAIT;
            // Retain the job and check it again after termination even if the
            // first disable caller has already timed out.
            time::sleep(Duration::from_millis(100)).await;
        }
    }

    fn settle_child(
        &self,
        status: ExitStatus,
        admitted: bool,
        stop_received: bool,
        error: &TerminalProviderError,
    ) {
        // The Windows caller already confirmed its outer Job became empty.
        // The Unix guardian's dedicated result covers a signalled executor and
        // its registered sessions without claiming a normal Stop receipt.
        #[cfg(windows)]
        let reclaimed_crash = admitted;
        #[cfg(unix)]
        let reclaimed_crash =
            admitted && status.code() == Some(i32::from(UNIX_GUARDIAN_RECLAIMED_EXECUTOR_CRASH));
        let evidence = if stop_received && status.success() {
            CleanupEvidence::Stopped { status }
        } else if !admitted && (cfg!(windows) || status.success()) {
            CleanupEvidence::PreReadyExit { status }
        } else if reclaimed_crash {
            CleanupEvidence::ReclaimedCrash { status }
        } else {
            let detail = if stop_received {
                format!(
                    "guardian exited unsuccessfully ({status}) after Stopped; managed cleanup is unconfirmed"
                )
            } else {
                format!(
                    "child exited ({status}); managed cleanup is unconfirmed without Stopped: {error}"
                )
            };
            CleanupEvidence::Unconfirmed(residual(self.generation, detail))
        };
        self.finish(evidence, !stop_received && !self.stop.is_cancelled());
    }

    fn finish(&self, evidence: CleanupEvidence, failed: bool) {
        let evidence = match (&evidence, self.finished.borrow().as_ref()) {
            (CleanupEvidence::Unconfirmed(_), Some(previous @ CleanupEvidence::Unconfirmed(_))) => {
                previous.clone()
            }
            _ => evidence,
        };
        if self.inner.is_active(&self.identity, self.generation) {
            self.inner.notify(TerminalProviderNotification::Settled {
                generation: self.generation,
                evidence: evidence.clone(),
            });
            self.inner
                .record_cleanup(self.generation, evidence.clone(), failed);
        }
        self.finished.send_replace(Some(evidence));
    }

    async fn wait_child(&self, child: &mut Child) -> ExitStatus {
        let first = time::timeout(CHILD_WAIT, child.wait()).await;
        if let Ok(Ok(status)) = first {
            return status;
        }
        // The Unix process is the guardian. Its own input EOF is the cleanup
        // trigger, so killing it would discard the managed job owner.
        #[cfg(windows)]
        let forced = child.start_kill().err();
        #[cfg(unix)]
        let forced: Option<io::Error> = None;
        let detail = match first {
            Ok(Err(error)) => error.to_string(),
            Err(_) => "child exit wait expired".to_owned(),
            Ok(Ok(_)) => unreachable!(),
        };
        let detail = forced.map_or_else(
            || detail.clone(),
            |error| format!("{detail}; force stop: {error}"),
        );
        self.finish(
            CleanupEvidence::Unconfirmed(residual(self.generation, detail)),
            true,
        );
        loop {
            match child.wait().await {
                Ok(status) => return status,
                Err(error) => {
                    self.finish(
                        CleanupEvidence::Unconfirmed(residual(self.generation, error)),
                        true,
                    );
                    self.retry.notified().await;
                }
            }
        }
    }
}

struct PrivatePreflight {
    verified: oneshot::Sender<Result<(), TerminalProviderError>>,
    promote: oneshot::Receiver<()>,
}

struct VerifiedRevision {
    revision: String,
    digest: [u8; 32],
}

enum LaunchSource {
    Selection {
        revision: Option<String>,
        intent: u64,
    },
    Verified(VerifiedRevision),
}

struct Launched {
    child: Child,
    revision: String,
    digest: [u8; 32],
    #[cfg(windows)]
    job: ManagedJob,
}

fn launch(
    server: &Path,
    source: LaunchSource,
    stop: &CancellationToken,
    observe: impl FnOnce(u64, Option<&str>),
) -> Result<Launched, TerminalProviderError> {
    let revision = match &source {
        LaunchSource::Selection { revision, .. } => revision.as_deref(),
        LaunchSource::Verified(expected) => Some(expected.revision.as_str()),
    };
    let resolved = resolve_terminal_provider(server, revision);
    if let LaunchSource::Selection { intent, .. } = &source {
        let observed = match &resolved {
            Ok(installed) => Some(installed.revision.as_str()),
            Err(error) => revision.or_else(|| error.selected_default()),
        };
        observe(*intent, observed);
    }
    let installed = resolved.map_err(|error| TerminalProviderError::Startup(error.to_string()))?;
    if let LaunchSource::Verified(expected) = source {
        if installed.digest != expected.digest {
            return Err(TerminalProviderError::Startup(
                "terminal provider bytes changed between resolution and launch".into(),
            ));
        }
    }
    let mut command = Command::new(&installed.executable);
    command
        .env_clear()
        .envs(
            BASELINE_ENV
                .iter()
                .filter_map(|key| std::env::var_os(key).map(|value| (key, value))),
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(cfg!(windows));
    installed
        .revalidate()
        .map_err(|error| TerminalProviderError::Startup(error.to_string()))?;
    if stop.is_cancelled() {
        return Err(TerminalProviderError::Startup(
            "launch cancelled before process creation".into(),
        ));
    }
    #[cfg(windows)]
    let job =
        ManagedJob::new().map_err(|error| TerminalProviderError::Startup(error.to_string()))?;
    let child = command
        .spawn()
        .map_err(|error| TerminalProviderError::Startup(error.to_string()))?;
    Ok(Launched {
        child,
        revision: installed.revision,
        digest: installed.digest,
        #[cfg(windows)]
        job,
    })
}

// Keep credentials out of the environment from which both the native
// provider and its default shell derive their platform settings.
pub(crate) const BASELINE_ENV: &[&str] = &[
    "PATH",
    "HOME",
    "USER",
    "LOGNAME",
    "LANG",
    "LANGUAGE",
    "LC_ALL",
    "LC_CTYPE",
    "LC_MESSAGES",
    "SHELL",
    "TMPDIR",
    "TMP",
    "TEMP",
    "SystemRoot",
    "WINDIR",
    "COMSPEC",
    "PATHEXT",
    "USERPROFILE",
    "HOMEDRIVE",
    "HOMEPATH",
    "USERNAME",
    "USERDOMAIN",
    "APPDATA",
    "LOCALAPPDATA",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "PUBLIC",
    "SystemDrive",
    "OS",
    "PSModulePath",
];

async fn handshake(
    input: &mut (impl AsyncWrite + Unpin),
    output: &mut (impl AsyncRead + Unpin),
    generation: Generation,
    nonce: [u8; 16],
    revision: &str,
) -> Result<(), TerminalProviderError> {
    write_frame(
        input,
        &HostFrame::Hello {
            protocol: TERMINAL_PROVIDER_PROTOCOL,
            generation,
            nonce,
        },
    )
    .await
    .map_err(|error| TerminalProviderError::Startup(error.to_string()))?;
    let frame = read_frame(output)
        .await
        .map_err(|error| TerminalProviderError::Startup(error.to_string()))?;
    match frame {
        Some(ProviderFrame::Hello {
            protocol,
            generation: actual,
            nonce: echoed,
            revision: build,
            operations,
        }) if protocol == TERMINAL_PROVIDER_PROTOCOL
            && actual == generation
            && echoed == nonce
            && build == revision
            && operations.len() == OPERATIONS.len()
            && OPERATIONS
                .iter()
                .all(|operation| operations.contains(operation)) =>
        {
            Ok(())
        }
        _ => Err(TerminalProviderError::Startup(
            "hello protocol, generation, nonce, revision or operations mismatch".into(),
        )),
    }
}
struct Submitted {
    operation: ProviderOperation,
    spawn_session: Option<String>,
    complete: oneshot::Sender<Outcome>,
    _permit: OwnedSemaphorePermit,
    _work: GenerationWork,
    deadline: Instant,
}

#[derive(Default)]
struct InFlight {
    pending: Mutex<HashMap<RequestId, Submitted>>,
    changed: Notify,
    stop_started: std::sync::atomic::AtomicBool,
}

impl InFlight {
    fn pending(&self) -> MutexGuard<'_, HashMap<RequestId, Submitted>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    async fn expiry(&self) -> TerminalProviderError {
        loop {
            let deadline = self
                .pending()
                .values()
                .map(|request| request.deadline)
                .min();
            if let Some(deadline) = deadline {
                tokio::select! {
                    biased;
                    _ = self.changed.notified() => {},
                    _ = time::sleep_until(deadline) => {
                        if self.pending().values().any(|request| request.deadline <= Instant::now()) {
                            return TerminalProviderError::Connection("submitted request deadline expired".into());
                        }
                    }
                }
            } else {
                self.changed.notified().await;
            }
        }
    }
}

async fn connect(
    inner: &Inner,
    generation: Generation,
    mut input: impl AsyncWrite + Unpin,
    mut output: impl AsyncRead + Unpin,
    requests: &mut mpsc::Receiver<Queued>,
    stop: &CancellationToken,
) -> Result<(), TerminalProviderError> {
    let flight = InFlight::default();
    let result = tokio::select! {
        result = write_requests(&inner.provider, generation, &mut input, requests, &flight, stop) => Err(result),
        result = read_responses(inner, generation, &mut output, &flight) => result,
        error = flight.expiry() => Err(error),
        _ = async { stop.cancelled().await; time::sleep(STOP_RECEIPT_WAIT).await; } => {
            Err(TerminalProviderError::Connection("stop receipt wait expired".into()))
        }
    };
    // No I/O future is re-used after it may have consumed a partial frame.
    drop(input);
    drop(output);
    inner.revoke(generation.0, true);
    let detail = result
        .as_ref()
        .err()
        .map(ToString::to_string)
        .unwrap_or_else(|| "provider stopped before reporting a terminal outcome".into());
    let pending = std::mem::take(&mut *flight.pending());
    for (id, request) in pending {
        let error = match request.operation {
            ProviderOperation::Snapshot | ProviderOperation::History => {
                TerminalProviderError::Connection(detail.clone())
            }
            _ => TerminalProviderError::UnknownOutcome {
                generation: generation.0,
                id,
                detail: detail.clone(),
            },
        };
        let _ = request.complete.send(Err(error));
    }
    result
}

async fn write_requests(
    provider: &ProviderHandle,
    generation: Generation,
    input: &mut (impl AsyncWrite + Unpin),
    requests: &mut mpsc::Receiver<Queued>,
    flight: &InFlight,
    stop: &CancellationToken,
) -> TerminalProviderError {
    let mut next = 0u64;
    loop {
        let queued = tokio::select! {
            biased;
            _ = stop.cancelled() => {
                flight.stop_started.store(true, std::sync::atomic::Ordering::Release);
                if let Err(error) = write_frame(input, &HostFrame::Stop { generation }).await {
                    return TerminalProviderError::Connection(error.to_string());
                }
                // Keep input open until the provider's own stop receipt or deadline.
                return std::future::pending().await;
            }
            queued = requests.recv() => queued,
        };
        let Some(Queued {
            request,
            cancel,
            abandoned,
            complete,
            permit,
            work,
            deadline,
        }) = queued
        else {
            return TerminalProviderError::Connection("request queue closed".into());
        };
        let Some(serial) = next.checked_add(1) else {
            let error = TerminalProviderError::Connection("request ID space exhausted".into());
            let _ = complete.send(Err(error.clone()));
            return error;
        };
        let id = RequestId(serial);
        let mut candidate = Some(Submitted {
            operation: request.operation(),
            spawn_session: match &request {
                ProviderRequest::Spawn(spawn) => Some(spawn.session_id.clone()),
                _ => None,
            },
            complete,
            _permit: permit,
            _work: work,
            deadline,
        });
        // The insertion precedes any possible write. Revocation shares the
        // handle guard, so either the request was committed here or stays unsent.
        let admission = provider
            .with_call_admission(generation.0, || {
                if cancel.is_cancelled() || abandoned.is_cancelled() {
                    return Err(TerminalProviderError::Cancelled);
                }
                if deadline <= Instant::now() {
                    return Err(TerminalProviderError::RequestDeadline);
                }
                flight
                    .pending()
                    .insert(id, candidate.take().expect("one wire admission"));
                Ok(())
            })
            .unwrap_or(Err(TerminalProviderError::Unavailable(generation.0)));
        if let Err(error) = admission {
            if let Some(candidate) = candidate {
                let _ = candidate.complete.send(Err(error));
            }
            continue;
        }
        next = serial;
        flight.changed.notify_one();
        if let Err(error) = write_frame(
            input,
            &HostFrame::Request {
                generation,
                id,
                request,
            },
        )
        .await
        {
            return TerminalProviderError::Connection(error.to_string());
        }
    }
}

async fn read_responses(
    inner: &Inner,
    generation: Generation,
    output: &mut (impl AsyncRead + Unpin),
    flight: &InFlight,
) -> Result<(), TerminalProviderError> {
    while let Some(frame) = read_frame(output)
        .await
        .map_err(|error| TerminalProviderError::Connection(error.to_string()))?
    {
        match frame {
            ProviderFrame::Response {
                generation: actual,
                id,
                result,
            } if actual == generation => {
                let request = {
                    let mut pending = flight.pending();
                    let Some(request) = pending.get(&id) else {
                        return Err(TerminalProviderError::Connection(
                            "unexpected response ID".into(),
                        ));
                    };
                    if let Ok(reply) = &result {
                        if reply.operation() != request.operation
                            || matches!(reply, ProviderReply::Spawn { terminal, .. }
                                if Some(&terminal.session_id) != request.spawn_session.as_ref())
                        {
                            return Err(TerminalProviderError::Connection(
                                "response does not match the submitted request".into(),
                            ));
                        }
                    }
                    pending.remove(&id).expect("response was just validated")
                };
                let _ = request
                    .complete
                    .send(result.map_err(TerminalProviderError::Rejected));
                flight.changed.notify_one();
            }
            ProviderFrame::Event {
                generation: actual,
                session_id,
                event,
            } if actual == generation => {
                if matches!(&event, ProviderEvent::Screen(frame) if frame.session_id != session_id)
                {
                    return Err(TerminalProviderError::Connection(
                        "event session ID mismatch".into(),
                    ));
                }
                if inner.provider.acquire_call(generation.0).is_ok() {
                    inner.notify(TerminalProviderNotification::Event {
                        generation: generation.0,
                        session_id,
                        event,
                    });
                }
            }
            ProviderFrame::Stopped { generation: actual }
                if actual == generation
                    && flight
                        .stop_started
                        .load(std::sync::atomic::Ordering::Acquire) =>
            {
                return Ok(());
            }
            _ => {
                return Err(TerminalProviderError::Connection(
                    "unexpected provider frame or generation".into(),
                ));
            }
        }
    }
    Err(TerminalProviderError::Connection(
        "provider closed its response pipe".into(),
    ))
}

#[cfg(test)]
pub(super) mod tests;
