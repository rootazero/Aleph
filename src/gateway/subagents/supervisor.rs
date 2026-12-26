//! Owns the worker process and the generation-bound Core effect routes.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use aleph_protocol::subagents_provider::{
    CallId, ChildHandle, ChildIdentity, ChildTerminal, CoreMessage, GenerationId, HostResult,
    ProviderFault, ProviderMessage, StartChild, MAX_CONCURRENT_SUBAGENTS_CEILING,
};
use aleph_subagents_provider_ipc::CoreConnection;
use tokio::sync::{mpsc, oneshot, watch, Mutex, OwnedRwLockReadGuard, RwLock};
use tokio::task::{JoinHandle, JoinSet};
use tokio::time::{timeout, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use crate::harness::agent::remote::HarnessCall;

use super::process::{StartError, WorkerProcess};

const DRAIN_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_ACTIVE_CHILDREN: usize = 256;
const HOST_QUEUE: usize = 4;

type HostReply = Result<HostResult, ProviderFault>;
type Terminal = Result<ChildTerminal, ProviderFault>;

#[derive(Clone)]
pub(super) enum Health {
    Starting,
    Ready,
    Stopped,
    Unavailable(String),
    Unconfirmed(String),
}

pub(super) struct Supervisor {
    pub(super) instance: Uuid,
    lifecycle: ProviderHandle,
    inner: Mutex<State>,
}

struct State {
    enabled: bool,
    server: Option<PathBuf>,
    selected_revision: Option<String>,
    lifecycle: ProviderHandle,
    max_per_session: u32,
    active: Option<Generation>,
    unconfirmed: Option<String>,
}

struct Generation {
    lease: Lease,
    task: JoinHandle<()>,
}

impl Drop for Generation {
    fn drop(&mut self) {
        self.lease.revoke();
    }
}

#[derive(Clone)]
pub(crate) struct Lease {
    id: GenerationId,
    health: watch::Receiver<Health>,
    core_scopes: Arc<RwLock<()>>,
    commit_fence: Arc<std::sync::Mutex<()>>,
    stop: CancellationToken,
    commands: mpsc::Sender<Request>,
    concurrency: watch::Sender<u32>,
    admission: Arc<super::admission::Admission>,
}

pub(crate) struct RunningChild {
    pub(crate) effects: mpsc::Receiver<HarnessCall>,
    pub(crate) terminal: oneshot::Receiver<Terminal>,
    cancel: CancellationToken,
}

impl Drop for RunningChild {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

struct Request {
    start: StartChild,
    cancel: CancellationToken,
    effects: mpsc::Sender<HarnessCall>,
    terminal: oneshot::Sender<Terminal>,
}

impl Supervisor {
    pub(super) fn new(max_per_session: u32) -> Self {
        let mut lifecycle = ProviderLifecycle::new(
            ProviderId::new("aleph-subagents-provider").expect("valid Subagents provider ID"),
            ProviderTransport::Bridge,
        );
        lifecycle
            .transition(ProviderState::Cold)
            .expect("initial cold state");
        let lifecycle = ProviderHandle::new(lifecycle);
        Self {
            instance: Uuid::new_v4(),
            lifecycle: lifecycle.clone(),
            inner: Mutex::new(State {
                enabled: true,
                server: None,
                selected_revision: None,
                lifecycle,
                max_per_session: clamp_limit(max_per_session),
                active: None,
                unconfirmed: None,
            }),
        }
    }

    pub(super) async fn configure(&self, server: PathBuf, enabled: bool, revision: Option<String>) {
        let mut state = self.inner.lock().await;
        state.server = Some(server);
        state.selected_revision = revision;
        state.enabled = enabled;
        if !enabled {
            state.publish(ProviderState::Disabled);
        }
    }

    pub(super) fn provider_handle(&self) -> ProviderHandle {
        self.lifecycle.clone()
    }

    pub(super) async fn ensure_enabled(&self) -> Result<(), ProviderFault> {
        if !self.inner.lock().await.enabled {
            return Err(unavailable("Subagents is disabled"));
        }
        Ok(())
    }

    pub(super) async fn enable(&self, enabled: bool) -> Result<(), ProviderFault> {
        let mut state = self.inner.lock().await;
        state.enabled = enabled;
        if !enabled {
            state.drain().await?;
            state.publish(ProviderState::Disabled);
        } else if state.lifecycle.state() == ProviderState::Disabled {
            state.publish(ProviderState::Cold);
        }
        Ok(())
    }

    pub(super) async fn reconcile(
        &self,
        enabled: bool,
        revision: Option<String>,
    ) -> Result<(), ProviderFault> {
        let mut state = self.inner.lock().await;
        if !enabled {
            state.enabled = false;
            state.drain().await?;
            state.selected_revision = revision;
            state.publish(ProviderState::Disabled);
            return Ok(());
        }
        if state.enabled && state.active.is_some() {
            state.replace(revision).await?;
        } else {
            state.selected_revision = revision;
        }
        state.enabled = true;
        if state.lifecycle.state() == ProviderState::Disabled {
            state.publish(ProviderState::Cold);
        }
        Ok(())
    }

    pub(super) async fn set_limit(&self, value: u32) {
        let mut state = self.inner.lock().await;
        state.max_per_session = clamp_limit(value);
        if let Some(active) = &state.active {
            active.lease.concurrency.send_replace(state.max_per_session);
            active
                .lease
                .admission
                .set_limit(state.max_per_session as usize);
        }
    }

    pub(super) async fn acquire(
        &self,
        owner: &CancellationToken,
    ) -> Result<Option<Lease>, ProviderFault> {
        if matches!(
            self.lifecycle.state(),
            ProviderState::Disabled | ProviderState::Stopping
        ) {
            return Err(unavailable("Subagents admission is closed"));
        }
        let mut state = self.inner.lock().await;
        if owner.is_cancelled() {
            return Err(ProviderFault::Cancelled);
        }
        if !state.enabled {
            return Err(unavailable("Subagents is disabled"));
        }
        if state
            .active
            .as_ref()
            .is_some_and(|active| !active.lease.accepting())
        {
            state.drain().await?;
        }
        let lease = match &state.active {
            Some(active) => active.lease.clone(),
            None => {
                let Some(server) = state.server.clone() else {
                    return Ok(None);
                };
                let revision = state.selected_revision.clone();
                let active = state.start(self.instance, server, revision)?;
                let lease = active.lease.clone();
                state.active = Some(active);
                lease
            }
        };
        drop(state);
        let ready = lease.ready(owner).await?;
        if owner.is_cancelled() {
            return Err(ProviderFault::Cancelled);
        }
        if !ready.accepting() {
            return Err(unavailable("Subagents generation was revoked"));
        }
        Ok(Some(ready))
    }

    pub(super) async fn replace(&self, revision: Option<String>) -> Result<(), ProviderFault> {
        let mut state = self.inner.lock().await;
        if !state.enabled {
            return Err(unavailable("Subagents is disabled"));
        }
        state.replace(revision).await
    }
}

impl State {
    async fn replace(&mut self, revision: Option<String>) -> Result<(), ProviderFault> {
        if self.selected_revision == revision {
            return Ok(());
        }
        let server = self
            .server
            .clone()
            .ok_or_else(|| unavailable("Subagents worker path is not configured"))?;
        // Validate the artifact before revoking the incumbent. The next
        // authorized child starts the worker for the selected revision.
        let candidate = revision.clone();
        tokio::task::spawn_blocking(move || super::process::resolve(&server, candidate.as_deref()))
            .await
            .map_err(|error| unavailable(error.to_string()))?
            .map_err(|error| unavailable(error.to_string()))?;
        self.drain().await?;
        self.selected_revision = revision;
        if self.lifecycle.state() == ProviderState::Stopped {
            self.publish(ProviderState::Cold);
        }
        Ok(())
    }

    fn start(
        &mut self,
        instance: Uuid,
        server: PathBuf,
        revision: Option<String>,
    ) -> Result<Generation, ProviderFault> {
        if let Some(error) = &self.unconfirmed {
            return Err(unavailable(error.clone()));
        }
        let transition = self
            .lifecycle
            .transition(ProviderState::Starting)
            .map_err(|error| unavailable(error.to_string()))?;
        let id = GenerationId {
            core_instance: instance,
            sequence: transition.generation,
        };
        let lifecycle = self.lifecycle.clone();
        let (health, observed) = watch::channel(Health::Starting);
        let (commands, requests) = mpsc::channel(16);
        let (concurrency, limits) = watch::channel(self.max_per_session);
        let stop = CancellationToken::new();
        let lease = Lease {
            id,
            health: observed,
            core_scopes: Arc::new(RwLock::new(())),
            commit_fence: Arc::default(),
            stop: stop.clone(),
            commands,
            concurrency,
            admission: Arc::new(super::admission::Admission::new(
                self.max_per_session as usize,
            )),
        };
        let worker_lease = lease.clone();
        let task = tokio::spawn(async move {
            match WorkerProcess::start(&server, revision.as_deref(), id, &stop).await {
                Ok((mut worker, connection)) => {
                    if !stop.is_cancelled() {
                        let _ = lifecycle.transition(ProviderState::Ready);
                        health.send_replace(Health::Ready);
                    }
                    let result = dispatch(connection, requests, limits, &worker_lease).await;
                    publish_stopping(&lifecycle);
                    let final_health = match worker.reap(matches!(result, Ok(true))).await {
                        Err(error) => Health::Unconfirmed(error.to_string()),
                        Ok(()) if result.is_ok() => Health::Stopped,
                        Ok(()) => Health::Unavailable(result.unwrap_err()),
                    };
                    let _ = lifecycle.transition(if matches!(final_health, Health::Stopped) {
                        ProviderState::Stopped
                    } else {
                        ProviderState::Failed
                    });
                    health.send_replace(final_health);
                }
                Err(error) => {
                    worker_lease.revoke();
                    let _ = lifecycle.transition(ProviderState::Failed);
                    health.send_replace(match error {
                        StartError::Rejected(error) => Health::Unavailable(error.to_string()),
                        StartError::ReapUnconfirmed(error) => {
                            Health::Unconfirmed(error.to_string())
                        }
                    });
                }
            }
        });
        Ok(Generation { lease, task })
    }

    fn publish(&self, next: ProviderState) {
        if self.lifecycle.state() != next {
            if let Err(error) = self.lifecycle.transition(next) {
                tracing::error!(%error, "Subagents lifecycle transition failed");
            }
        }
    }

    async fn drain(&mut self) -> Result<(), ProviderFault> {
        if let Some(active) = &mut self.active {
            publish_stopping(&self.lifecycle);
            let outcome = Self::finish(active).await;
            self.active = None;
            remember_failure(self, &outcome);
            outcome?;
        }
        if let Some(error) = &self.unconfirmed {
            return Err(unavailable(error.clone()));
        }
        Ok(())
    }

    async fn finish(generation: &mut Generation) -> Result<(), ProviderFault> {
        generation.lease.revoke();
        let failure = match (&mut generation.task).await {
            Err(error) => Some(error.to_string()),
            Ok(()) => match &*generation.lease.health.borrow() {
                Health::Unconfirmed(error) => Some(error.clone()),
                _ => None,
            },
        };
        match failure {
            Some(error) => Err(unavailable(error)),
            None => {
                let _drained = timeout(DRAIN_TIMEOUT, generation.lease.core_scopes.write())
                    .await
                    .map_err(|_| unavailable("Subagents Core scopes did not finish draining"))?;
                Ok(())
            }
        }
    }
}

fn publish_stopping(lifecycle: &ProviderHandle) {
    if matches!(
        lifecycle.state(),
        ProviderState::Starting | ProviderState::Ready
    ) {
        let _ = lifecycle.transition(ProviderState::Stopping);
    }
}

fn remember_failure(state: &mut State, outcome: &Result<(), ProviderFault>) {
    if let Err(ProviderFault::Unavailable(message)) = outcome {
        state.unconfirmed = Some(message.clone());
    }
}

impl Lease {
    pub(crate) async fn enter_child(
        &self,
        scope: &aleph_protocol::subagents_provider::ChildScope,
        owner: &CancellationToken,
        workflow: Option<&crate::workflow::scheduler::DispatchGuard>,
        timeout: u64,
    ) -> Result<super::admission::ChildPermit, ProviderFault> {
        let permit = self.admission.acquire(scope, owner, &self.stop).await?;
        if let Some(guard) = workflow {
            guard.check_start(owner, timeout).await?;
            if !self.accepting() {
                return Err(ProviderFault::Cancelled);
            }
        }
        Ok(permit)
    }

    pub(crate) fn available_child_slots(&self, session: &str) -> usize {
        self.admission.available(session)
    }

    pub(crate) async fn hold_core_scope(&self) -> Result<OwnedRwLockReadGuard<()>, ProviderFault> {
        let guard = tokio::select! {
            biased;
            _ = self.stop.cancelled() => return Err(ProviderFault::Cancelled),
            guard = self.core_scopes.clone().read_owned() => guard,
        };
        if !self.accepting() {
            return Err(ProviderFault::Cancelled);
        }
        Ok(guard)
    }

    pub(crate) fn generation(&self) -> GenerationId {
        self.id
    }

    pub(crate) fn commit_if_current<T>(&self, commit: impl FnOnce() -> T) -> Option<T> {
        let _guard = self
            .commit_fence
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.accepting().then(commit)
    }

    fn revoke(&self) {
        let _guard = self
            .commit_fence
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        self.stop.cancel();
    }

    pub(crate) async fn revoked(&self) {
        self.stop.cancelled().await;
    }

    pub(crate) fn accepting(&self) -> bool {
        !self.stop.is_cancelled()
            && matches!(*self.health.borrow(), Health::Starting | Health::Ready)
    }

    async fn ready(mut self, owner: &CancellationToken) -> Result<Self, ProviderFault> {
        loop {
            let health = self.health.borrow_and_update().clone();
            match health {
                Health::Ready if self.accepting() => return Ok(self),
                Health::Starting => {}
                Health::Unavailable(error) | Health::Unconfirmed(error) => {
                    return Err(unavailable(error))
                }
                _ => return Err(unavailable("Subagents generation is closing")),
            }
            tokio::select! {
                biased;
                _ = owner.cancelled() => return Err(ProviderFault::Cancelled),
                value = self.health.changed() => value.map_err(|_| unavailable("Subagents supervisor exited"))?,
            }
        }
    }

    pub(crate) async fn start(
        &self,
        start: StartChild,
        owner: &CancellationToken,
        workflow: Option<&crate::workflow::scheduler::DispatchGuard>,
        timeout: u64,
    ) -> Result<RunningChild, ProviderFault> {
        let cancel = owner.child_token();
        let (effects, effect_rx) = mpsc::channel(HOST_QUEUE);
        let (terminal, terminal_rx) = oneshot::channel();
        let running = RunningChild {
            effects: effect_rx,
            terminal: terminal_rx,
            cancel: cancel.clone(),
        };
        let request = Request {
            start,
            cancel,
            effects,
            terminal,
        };
        tokio::select! {
            biased;
            _ = owner.cancelled() => Err(ProviderFault::Cancelled),
            _ = self.stop.cancelled() => Err(unavailable("Subagents generation was revoked")),
            slot = self.commands.reserve() => {
                let slot = slot.map_err(|_| unavailable("Subagents dispatcher closed"))?;
                // The bounded queue can wait after sandbox/session setup. Do
                // not yield between the final check and publishing StartChild.
                if let Some(guard) = workflow {
                    guard.check_start(owner, timeout).await?;
                }
                if owner.is_cancelled() || !self.accepting() {
                    return Err(ProviderFault::Cancelled);
                }
                slot.send(request);
                Ok(running)
            },
        }
    }
}

struct Child {
    identity: ChildIdentity,
    request: Request,
    last_phase: Option<aleph_protocol::subagents_provider::ChildPhase>,
}

struct Dispatch {
    generation: GenerationId,
    outgoing: mpsc::Sender<CoreMessage>,
    children: HashMap<ChildHandle, Child>,
    calls: HashMap<CallId, (ChildHandle, CancellationToken)>,
    replies: JoinSet<(CallId, HostReply)>,
    child_cancels: JoinSet<ChildHandle>,
    last_call: u64,
}

async fn dispatch(
    mut connection: CoreConnection,
    mut requests: mpsc::Receiver<Request>,
    mut limits: watch::Receiver<u32>,
    lease: &Lease,
) -> Result<bool, String> {
    let mut dispatcher = Dispatch {
        generation: lease.id,
        outgoing: connection.sender(),
        children: HashMap::new(),
        calls: HashMap::new(),
        replies: JoinSet::new(),
        child_cancels: JoinSet::new(),
        last_call: 0,
    };
    let result = dispatcher
        .run(&mut connection, &mut requests, &mut limits, lease)
        .await;
    lease.revoke();
    requests.close();
    while let Some(request) = requests.recv().await {
        let _ = request.terminal.send(Err(ProviderFault::Cancelled));
    }
    for (_, child) in dispatcher.children.drain() {
        child.request.cancel.cancel();
        let fault = match &result {
            Ok(true) => ProviderFault::Cancelled,
            Ok(false) => ProviderFault::EffectOutcomeUnknown(
                "Subagents shutdown ended before the child reported a terminal result".into(),
            ),
            Err(_) => {
                ProviderFault::EffectOutcomeUnknown("Subagents connection was interrupted".into())
            }
        };
        let _ = child.request.terminal.send(Err(fault));
    }
    dispatcher.replies.shutdown().await;
    dispatcher.child_cancels.shutdown().await;
    let _ = connection.close().await;
    result
}

impl Dispatch {
    async fn run(
        &mut self,
        connection: &mut CoreConnection,
        requests: &mut mpsc::Receiver<Request>,
        limits: &mut watch::Receiver<u32>,
        lease: &Lease,
    ) -> Result<bool, String> {
        let stop = &lease.stop;
        let max_per_session = *limits.borrow_and_update();
        self.send(CoreMessage::SetConcurrencyLimit { max_per_session })
            .await?;
        let mut deadline = None;
        loop {
            tokio::select! {
                biased;
                _ = stop.cancelled(), if deadline.is_none() => {
                    deadline = Some(Instant::now() + DRAIN_TIMEOUT);
                    requests.close();
                    for child in self.children.values() { child.request.cancel.cancel(); }
                    self.send(CoreMessage::Shutdown).await?;
                }
                _ = wait_deadline(deadline) => return Ok(false),
                message = connection.recv() => match message {
                    Some(ProviderMessage::ShutdownAck) if deadline.is_some() && self.children.is_empty() && self.calls.is_empty() => return Ok(true),
                    Some(message) => self.message(message, stop, deadline.is_some()).await?,
                    None if deadline.is_some() => return Ok(false),
                    None => return Err("Subagents worker disconnected".into()),
                },
                result = self.replies.join_next(), if !self.replies.is_empty() => {
                    let (call, result) = join_result(result)?;
                    self.calls.remove(&call);
                    self.send(CoreMessage::HostResult { call, result }).await?;
                }
                result = self.child_cancels.join_next(), if !self.child_cancels.is_empty() => {
                    let handle = join_result(result)?;
                    if deadline.is_none() && self.children.contains_key(&handle) {
                        self.send(CoreMessage::CancelChild(handle)).await?;
                    }
                }
                changed = limits.changed(), if deadline.is_none() => {
                    if changed.is_err() { lease.revoke(); continue; }
                    let max_per_session = *limits.borrow_and_update();
                    self.send(CoreMessage::SetConcurrencyLimit { max_per_session }).await?;
                }
                request = requests.recv(), if deadline.is_none() => match request {
                    Some(request) => self.start_child(request).await?,
                    None => lease.revoke(),
                },
            }
        }
    }

    async fn start_child(&mut self, request: Request) -> Result<(), String> {
        let child = request.start.child.clone();
        if request.cancel.is_cancelled()
            || self.children.len() >= MAX_ACTIVE_CHILDREN
            || self.children.contains_key(&child.handle)
        {
            let fault = if request.cancel.is_cancelled() {
                ProviderFault::Cancelled
            } else {
                unavailable("Subagents child limit reached")
            };
            let _ = request.terminal.send(Err(fault));
            return Ok(());
        }
        let start = request.start.clone();
        let watch_cancel = request.cancel.clone();
        self.child_cancels.spawn(async move {
            watch_cancel.cancelled().await;
            child.handle
        });
        self.children.insert(
            child.handle,
            Child {
                identity: child,
                request,
                last_phase: None,
            },
        );
        self.send(CoreMessage::StartChild(start)).await
    }

    async fn message(
        &mut self,
        msg: ProviderMessage,
        stop: &CancellationToken,
        draining: bool,
    ) -> Result<(), String> {
        use aleph_protocol::subagents_provider::ChildPhase::{Accepted, Running};
        match msg {
            ProviderMessage::ChildState { child, phase } => {
                let entry = self
                    .children
                    .get_mut(&child.handle)
                    .filter(|entry| entry.identity == child)
                    .ok_or_else(protocol_violation)?;
                if !matches!(
                    (entry.last_phase, phase),
                    (None, Accepted) | (Some(Accepted), Running)
                ) {
                    return Err(protocol_violation());
                }
                entry.last_phase = Some(phase);
            }
            ProviderMessage::ChildTerminal(terminal) => {
                let handle = terminal.child.handle;
                if terminal.generation != self.generation
                    || self
                        .children
                        .get(&handle)
                        .is_none_or(|entry| entry.identity != terminal.child)
                    || self.calls.values().any(|(child, _)| *child == handle)
                {
                    return Err(protocol_violation());
                }
                let child = self
                    .children
                    .remove(&handle)
                    .ok_or_else(protocol_violation)?;
                use aleph_protocol::subagents_provider::ChildOutcome;
                let cancelled =
                    stop.is_cancelled() || draining || child.request.cancel.is_cancelled();
                let outcome = match terminal.outcome {
                    ChildOutcome::Failed(
                        ProviderFault::EffectOutcomeUnknown(_)
                        | ProviderFault::AppendOutcomeUnknown(_),
                    ) => Ok(terminal),
                    _ if cancelled => Err(ProviderFault::Cancelled),
                    _ => Ok(terminal),
                };
                let _ = child.request.terminal.send(outcome);
                // Wake the cancellation waiter after the child leaves the map.
                child.request.cancel.cancel();
            }
            ProviderMessage::HostCall {
                call,
                child,
                operation,
            } => {
                if call.0 <= self.last_call {
                    return Err(protocol_violation());
                }
                self.last_call = call.0;
                let entry = self.children.get(&child).ok_or_else(protocol_violation)?;
                let cancel = entry.request.cancel.child_token();
                if draining || stop.is_cancelled() || cancel.is_cancelled() {
                    return self
                        .send(CoreMessage::HostResult {
                            call,
                            result: Err(ProviderFault::Cancelled),
                        })
                        .await;
                }
                if self.calls.len() >= MAX_ACTIVE_CHILDREN {
                    return self
                        .send(CoreMessage::HostResult {
                            call,
                            result: Err(unavailable("Subagents host call limit reached")),
                        })
                        .await;
                }
                let (reply, response) = oneshot::channel();
                let effect = HarnessCall {
                    operation,
                    cancel: cancel.clone(),
                    reply,
                };
                if entry.request.effects.try_send(effect).is_err() {
                    return self
                        .send(CoreMessage::HostResult {
                            call,
                            result: Err(unavailable("Subagents effect scope is unavailable")),
                        })
                        .await;
                }
                self.calls.insert(call, (child, cancel));
                self.replies.spawn(async move {
                    (
                        call,
                        response.await.unwrap_or_else(|_| {
                            Err(ProviderFault::EffectOutcomeUnknown(
                                "Subagents effect scope closed before replying".into(),
                            ))
                        }),
                    )
                });
            }
            ProviderMessage::CancelHostCall(call) if call.0 > 0 && call.0 <= self.last_call => {
                if let Some((_, cancel)) = self.calls.get(&call) {
                    cancel.cancel();
                }
            }
            _ => return Err(protocol_violation()),
        }
        Ok(())
    }

    async fn send(&self, message: CoreMessage) -> Result<(), String> {
        timeout(IO_TIMEOUT, self.outgoing.send(message))
            .await
            .map_err(|_| "Subagents IPC write queue stalled".to_owned())?
            .map_err(|_| "Subagents IPC closed".to_owned())
    }
}

async fn wait_deadline(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => tokio::time::sleep_until(deadline).await,
        None => std::future::pending().await,
    }
}

fn join_result<T>(value: Option<Result<T, tokio::task::JoinError>>) -> Result<T, String> {
    value
        .ok_or_else(protocol_violation)?
        .map_err(|error| error.to_string())
}

fn unavailable(message: impl Into<String>) -> ProviderFault {
    ProviderFault::Unavailable(message.into())
}

fn protocol_violation() -> String {
    "Subagents worker produced an invalid call or child transition".to_owned()
}

fn clamp_limit(value: u32) -> u32 {
    value.clamp(1, MAX_CONCURRENT_SUBAGENTS_CEILING as u32)
}

#[cfg(test)]
impl Lease {
    pub(crate) fn for_test() -> (Self, impl FnMut() -> Option<StartChild>) {
        let (_health, observed) = watch::channel(Health::Ready);
        let (commands, mut requests) = mpsc::channel(1);
        let (concurrency, _limits) = watch::channel(1);
        let lease = Self {
            id: GenerationId {
                core_instance: Uuid::new_v4(),
                sequence: 1,
            },
            health: observed,
            core_scopes: Arc::new(RwLock::new(())),
            commit_fence: Arc::default(),
            stop: CancellationToken::new(),
            commands,
            concurrency,
            admission: Arc::new(super::admission::Admission::new(1)),
        };
        (lease, move || requests.try_recv().ok().map(|r| r.start))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_commit_and_revoke_are_fenced() {
        let (lease, _) = Lease::for_test();
        let (entered, committed) = std::sync::mpsc::channel();
        let (release, finish) = std::sync::mpsc::channel();
        std::thread::scope(|scope| {
            let commit = scope.spawn(|| {
                lease.commit_if_current(move || {
                    entered.send(()).unwrap();
                    finish.recv().unwrap();
                    "committed"
                })
            });
            committed.recv().unwrap();
            let revoke = scope.spawn(|| lease.revoke());
            assert!(!lease.stop.is_cancelled());
            release.send(()).unwrap();
            assert_eq!(commit.join().unwrap(), Some("committed"));
            revoke.join().unwrap();
        });
        assert!(lease.stop.is_cancelled());
        assert_eq!(
            lease.commit_if_current(|| panic!("revoked terminal committed")),
            None::<()>
        );
    }
}
