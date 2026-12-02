use std::path::PathBuf;
use std::time::Duration;

use aleph_mcp_provider_ipc::Diagnosis;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{self, Instant, MissedTickBehavior};

use crate::capability::provider::{ProviderHandle, ProviderState};
use crate::gateway::provider_process::{ManagedProviderProcess, MCP_OWNER};
use crate::gateway::pty::provider_install::InstalledTerminalProvider;

use super::{
    process, verify, McpProviderPolicy, ProviderControl, ProviderError, ProviderReceipt,
    ProviderSession, ProviderSnapshot, StartFlight, StartResult, STOP_BUDGET,
};

const GRACEFUL_STOP: Duration = Duration::from_secs(2);
const PROCESS_POLL: Duration = Duration::from_millis(40);

pub(super) enum Command {
    Ensure(StartFlight),
    Start(oneshot::Sender<StartResult>),
    FailGeneration {
        generation: u64,
        reply: oneshot::Sender<Result<(), ProviderError>>,
    },
    Stop {
        shutdown: bool,
        reply: oneshot::Sender<Result<(), ProviderError>>,
    },
    Reconcile {
        desired: McpProviderPolicy,
        reply: oneshot::Sender<ProviderReceipt>,
    },
}

impl Command {
    pub(super) fn retires_startup(&self) -> bool {
        matches!(
            self,
            Self::Stop { .. }
                | Self::Reconcile {
                    desired: McpProviderPolicy { enabled: false, .. },
                    ..
                }
        )
    }
}

pub(super) struct Supervisor {
    server_exe: PathBuf,
    state_dir: PathBuf,
    desired: McpProviderPolicy,
    provider: ProviderHandle,
    status: watch::Sender<ProviderSnapshot>,
    control: mpsc::Sender<ProviderControl>,
    start_budget: Duration,
    worker: Option<ManagedProviderProcess>,
    session: Option<ProviderSession>,
    active_revision: Option<String>,
    closed: bool,
    stopped: bool,
    cleanup_unconfirmed: bool,
    #[cfg(target_os = "macos")]
    stdio_cleanup_unconfirmed: bool,
    detail: Option<String>,
}

impl Supervisor {
    pub(super) fn new(
        server_exe: PathBuf,
        state_dir: PathBuf,
        desired: McpProviderPolicy,
        provider: ProviderHandle,
        status: watch::Sender<ProviderSnapshot>,
        control: mpsc::Sender<ProviderControl>,
        start_budget: Duration,
    ) -> Self {
        Self {
            server_exe,
            state_dir,
            desired,
            provider,
            status,
            control,
            start_budget,
            worker: None,
            session: None,
            active_revision: None,
            closed: false,
            stopped: false,
            cleanup_unconfirmed: false,
            #[cfg(target_os = "macos")]
            stdio_cleanup_unconfirmed: false,
            detail: None,
        }
    }

    pub(super) async fn run(
        mut self,
        mut inbox: mpsc::Receiver<Command>,
        retirement: watch::Sender<usize>,
    ) {
        let mut poll = time::interval(PROCESS_POLL);
        poll.set_missed_tick_behavior(MissedTickBehavior::Skip);
        loop {
            let session = self.session.clone();
            let command = tokio::select! {
                biased;
                _ = wait_closed(session.as_ref()), if session.is_some() => {
                    self.crashed().await;
                    continue;
                }
                _ = poll.tick(), if session.is_some() => {
                    if let Some(worker) = &mut self.worker {
                        if !matches!(worker.leader_exited(), Ok(false)) {
                            self.crashed().await;
                        }
                    }
                    continue;
                }
                command = inbox.recv() => command,
            };
            if command.as_ref().is_some_and(Command::retires_startup) {
                retirement.send_modify(|pending| *pending -= 1);
            }
            match command {
                Some(Command::Ensure(flight)) => {
                    let result = self.ensure_ready(None, &retirement).await;
                    if let Some(tx) = flight
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner)
                        .take()
                    {
                        tx.send_replace(Some(result));
                    }
                }
                Some(Command::Start(reply)) => {
                    if !self.closed && self.desired.enabled {
                        self.stopped = false;
                    }
                    let result = self.ensure_ready(None, &retirement).await;
                    let _ = reply.send(result);
                }
                Some(Command::FailGeneration { generation, reply }) => {
                    let result =
                        if self.provider.generation() == generation && self.worker.is_some() {
                            let error =
                                ProviderError::Cleanup("binding retirement was unconfirmed".into());
                            self.retire(ProviderState::Failed, Some(error)).await
                        } else {
                            Ok(())
                        };
                    let _ = reply.send(result);
                }
                Some(Command::Stop { shutdown, reply }) => {
                    self.closed |= shutdown;
                    self.stopped = true;
                    let result = self.retire(ProviderState::Stopped, None).await;
                    let _ = reply.send(result);
                }
                Some(Command::Reconcile { desired, reply }) => {
                    let result = self.reconcile(desired, &retirement).await;
                    let _ = reply.send(result);
                }
                None => {
                    let _ = self.retire(ProviderState::Stopped, None).await;
                    return;
                }
            }
        }
    }

    async fn crashed(&mut self) {
        let error = ProviderError::Startup("provider process or private IPC exited".into());
        let _ = self.retire(ProviderState::Failed, Some(error)).await;
    }

    async fn ensure_ready(
        &mut self,
        install: Option<InstalledTerminalProvider>,
        retirement: &watch::Sender<usize>,
    ) -> StartResult {
        if self.closed {
            return Err(ProviderError::Unavailable);
        }
        if !self.desired.enabled {
            return Err(ProviderError::Disabled);
        }
        if self.stopped {
            return Err(ProviderError::Stopped);
        }
        {
            let pending = retirement.borrow();
            if *pending != 0 {
                return Err(ProviderError::Unavailable);
            }
            if let Some(session) = &self.session {
                if !session.is_closed() {
                    return Ok(session.clone());
                }
            }
        }
        if self.session.is_some() {
            self.crashed().await;
        }
        if self.cleanup_unconfirmed {
            return Err(ProviderError::Cleanup(
                "previous process exit is unconfirmed".into(),
            ));
        }
        debug_assert!(self.worker.is_none());
        self.start_worker(install, retirement).await
    }

    async fn start_worker(
        &mut self,
        install: Option<InstalledTerminalProvider>,
        retirement: &watch::Sender<usize>,
    ) -> StartResult {
        self.detail = None;
        self.transition(ProviderState::Starting)?;
        self.publish();
        let generation = self.provider.generation();
        let result = self.launch(install).await;
        let (worker, revision) = match result {
            Ok(launched) => launched,
            Err(error) => {
                self.cleanup_unconfirmed = matches!(error, ProviderError::Cleanup(_));
                self.detail = Some(error.to_string());
                self.transition(ProviderState::Failed)?;
                self.publish();
                return Err(error);
            }
        };
        self.worker = Some(worker);
        self.active_revision = Some(revision);
        let worker = self.worker.as_mut().expect("launched worker");
        // Assign the Job before the interruptible Hello, even when a retire
        // command was submitted during spawn.
        if let Err(error) = worker.assign() {
            return self
                .fail_start(ProviderError::Startup(error.to_string()))
                .await;
        }
        let deadline = Instant::now() + self.start_budget;
        let mut interrupt = retirement.subscribe();
        let handshake = tokio::select! {
            biased;
            _ = interrupt.wait_for(|pending| *pending != 0) => None,
            result = process::handshake(
                worker,
                generation,
                deadline,
            ) => Some(result),
        };
        let ready = {
            let pending = retirement.borrow();
            match handshake {
                Some(Ok((input, output))) if *pending == 0 => {
                    let session = ProviderSession::start(
                        generation,
                        input,
                        output,
                        self.control.clone(),
                        self.status.clone(),
                    );
                    self.session = Some(session.clone());
                    let mut committed = Ok(());
                    if session.publish_ready(|| {
                        committed = self.transition(ProviderState::Ready);
                        self.publish();
                    }) {
                        return committed.map(|()| session);
                    }
                    Some(ProviderError::Startup(
                        "provider exited before admission".into(),
                    ))
                }
                Some(Err(error)) if *pending == 0 => Some(error),
                _ => None,
            }
        };
        match ready {
            Some(error) => self.fail_start(error).await,
            None => {
                self.retire(ProviderState::Stopped, None).await?;
                Err(ProviderError::Unavailable)
            }
        }
    }

    async fn fail_start(&mut self, error: ProviderError) -> StartResult {
        self.retire(ProviderState::Failed, Some(error.clone()))
            .await?;
        Err(error)
    }

    async fn launch(
        &self,
        install: Option<InstalledTerminalProvider>,
    ) -> Result<(ManagedProviderProcess, String), ProviderError> {
        let install = match install {
            Some(install) => install,
            None => verify(&self.server_exe, &self.desired).await?,
        };
        let state_dir = self.state_dir.clone();
        tokio::task::spawn_blocking(move || {
            process::launch(install, &state_dir, Instant::now() + STOP_BUDGET)
        })
        .await
        .map_err(|error| ProviderError::Cleanup(error.to_string()))?
    }

    async fn reconcile(
        &mut self,
        desired: McpProviderPolicy,
        retirement: &watch::Sender<usize>,
    ) -> ProviderReceipt {
        if self.closed {
            return self.receipt(false, Some(ProviderError::Unavailable));
        }
        if self.desired == desired {
            return self.receipt(true, None);
        }
        // Verify the candidate's installed digest and manifest protocol while
        // the incumbent serves. Hello requires the new process, which only
        // starts after confirmed retirement of the incumbent tree.
        let install = if desired.enabled {
            match verify(&self.server_exe, &desired).await {
                Ok(install) => Some(install),
                Err(error) => return self.receipt(false, Some(error)),
            }
        } else {
            None
        };
        let enabled_now = !self.desired.enabled && desired.enabled;
        let restart = desired.enabled
            && !self.stopped
            && (self.worker.is_some() || self.provider.state() == ProviderState::Failed);
        self.desired = desired;
        if enabled_now {
            self.stopped = false;
        }
        if !self.desired.enabled {
            let result = self.retire(ProviderState::Disabled, None).await;
            return self.receipt(true, result.err());
        }
        if restart {
            if let Err(error) = self.retire(ProviderState::Stopped, None).await {
                return self.receipt(true, Some(error));
            }
            let result = self.ensure_ready(install, retirement).await;
            return self.receipt(true, result.err());
        }
        if enabled_now && !self.cleanup_unconfirmed {
            let result = self.transition(ProviderState::Cold);
            self.publish();
            return self.receipt(true, result.err());
        }
        self.publish();
        self.receipt(true, None)
    }

    async fn retire(
        &mut self,
        final_state: ProviderState,
        error: Option<ProviderError>,
    ) -> Result<(), ProviderError> {
        if let Some(session) = &self.session {
            let diagnosis = if error.is_some() {
                Diagnosis::TransportLost
            } else {
                Diagnosis::Cancelled
            };
            session.fence(diagnosis);
        }
        self.detail = error.as_ref().map(ToString::to_string);
        if self.worker.is_some()
            && matches!(
                self.provider.state(),
                ProviderState::Starting | ProviderState::Ready
            )
        {
            self.transition(ProviderState::Stopping)?;
        }
        self.publish();
        let deadline = Instant::now() + STOP_BUDGET;
        if let Some(session) = self.session.take() {
            let _shutdown_acknowledged = error.is_none()
                && session
                    .graceful_stop((Instant::now() + GRACEFUL_STOP).min(deadline))
                    .await;
            #[cfg(target_os = "macos")]
            {
                self.stdio_cleanup_unconfirmed |=
                    session.requires_stdio_cleanup_receipt() && !_shutdown_acknowledged;
            }
            session.close();
        }
        let cleanup = if let Some(worker) = &mut self.worker {
            worker
                .stop(deadline)
                .await
                .map_err(|error| ProviderError::Cleanup(error.to_string()))
        } else if self.cleanup_unconfirmed {
            let dir = self.state_dir.clone();
            tokio::task::spawn_blocking(move || {
                ManagedProviderProcess::recover(&dir, MCP_OWNER, deadline)
            })
            .await
            .map_err(|error| ProviderError::Cleanup(error.to_string()))
            .and_then(|settled| settled.map_err(|error| ProviderError::Cleanup(error.to_string())))
        } else {
            Ok(())
        };
        #[cfg(target_os = "macos")]
        let cleanup = cleanup.and_then(|()| {
            if self.stdio_cleanup_unconfirmed {
                Err(ProviderError::Cleanup(
                    "MCP stdio descendant cleanup was not acknowledged".into(),
                ))
            } else {
                Ok(())
            }
        });
        if let Err(error) = cleanup {
            self.cleanup_unconfirmed = true;
            self.detail = Some(error.to_string());
            self.transition(ProviderState::Failed)?;
            self.publish();
            return Err(error);
        }
        self.worker = None;
        self.active_revision = None;
        self.cleanup_unconfirmed = false;
        // Stopping settles the process before entering a passive state.
        let current = self.provider.state();
        if current == ProviderState::Stopping && final_state == ProviderState::Disabled {
            self.transition(ProviderState::Stopped)?;
        }
        if current != ProviderState::Disabled || final_state != ProviderState::Stopped {
            self.transition(final_state)?;
        }
        self.publish();
        Ok(())
    }

    fn transition(&self, state: ProviderState) -> Result<(), ProviderError> {
        if self.provider.state() != state {
            self.provider
                .transition(state)
                .map_err(|error| ProviderError::Startup(error.to_string()))?;
        }
        Ok(())
    }

    fn publish(&self) {
        let (state, generation) = self.provider.snapshot();
        self.status.send_if_modified(|current| {
            let next = ProviderSnapshot {
                state,
                generation,
                accepting: state == ProviderState::Ready
                    && self
                        .session
                        .as_ref()
                        .is_some_and(|session| !session.is_closed()),
                enabled: self.desired.enabled,
                provider_revision: self.desired.provider_revision.clone(),
                active_revision: self.active_revision.clone(),
                cleanup_unconfirmed: self.cleanup_unconfirmed,
                detail: self.detail.clone(),
            };
            if *current == next {
                return false;
            }
            *current = next;
            true
        });
    }

    fn receipt(&self, applied: bool, error: Option<ProviderError>) -> ProviderReceipt {
        let snapshot = self.status.borrow().clone();
        ProviderReceipt {
            applied,
            ready: snapshot.accepting,
            snapshot,
            error,
        }
    }
}

async fn wait_closed(session: Option<&ProviderSession>) {
    if let Some(session) = session {
        session.wait_closed().await;
    }
}
