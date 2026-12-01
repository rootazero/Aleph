//! Core ownership of the lazy, release-paired A2A outbound process.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use aleph_protocol::a2a_provider::{
    Generation, HostFrame, OutboundEvent, OutboundRequest, ProviderDeliveryStatus, ProviderError,
    ProviderErrorKind, RequestId,
};
use serde::Serialize;
use tokio::sync::{Mutex as AsyncMutex, Notify, mpsc, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

mod process;
#[cfg(all(test, unix))]
mod tests;
pub(crate) mod transport;

const START_TIMEOUT: Duration = Duration::from_secs(5);
const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PENDING: usize = 32;
const COMMAND_CAPACITY: usize = 64;
const STREAM_CAPACITY: usize = 16;

type Terminal = Result<serde_json::Value, ProviderError>;

#[derive(Debug, Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum ProviderStatus {
    Dormant,
    Starting,
    Ready { generation: u64, in_flight: usize },
    Stopping,
    Closed,
}

pub struct A2AProviderRuntime {
    server_exe: PathBuf,
    owner: AsyncMutex<Owner>,
    closing: CancellationToken,
    activated: Notify,
    stopping: AtomicBool,
}

struct StopPhase<'a>(&'a AtomicBool);

impl Drop for StopPhase<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

#[derive(Default)]
struct Owner {
    last_generation: u64,
    running: Option<Running>,
}

struct Running {
    connection: Arc<Connection>,
    worker: JoinHandle<()>,
}

struct Connection {
    generation: Generation,
    stopped: CancellationToken,
    commands: mpsc::Sender<(RequestId, OutboundRequest)>,
    controls: Notify,
    requests: Mutex<Requests>,
}

#[derive(Default)]
struct Requests {
    next_id: u64,
    pending: HashMap<RequestId, Pending>,
}

struct Pending {
    started: bool,
    cancel_requested: bool,
    cancel_written: bool,
    stream_overflowed: bool,
    stream: mpsc::Sender<serde_json::Value>,
    terminal: oneshot::Sender<Terminal>,
}

/// An active generation captured before the Core registration recheck.
#[derive(Clone)]
pub(crate) struct ProviderLease(Arc<Connection>);

/// The caller owns the cancellation interest even when its future is dropped.
pub(crate) struct ProviderCall {
    connection: Arc<Connection>,
    id: RequestId,
    stream: mpsc::Receiver<serde_json::Value>,
    terminal: oneshot::Receiver<Terminal>,
}

impl A2AProviderRuntime {
    pub fn new(server_exe: PathBuf) -> Self {
        Self {
            server_exe,
            owner: AsyncMutex::new(Owner::default()),
            closing: CancellationToken::new(),
            activated: Notify::new(),
            stopping: AtomicBool::new(false),
        }
    }

    pub async fn status(&self) -> ProviderStatus {
        if self.closing.is_cancelled() {
            return ProviderStatus::Closed;
        }
        let Ok(owner) = self.owner.try_lock() else {
            return if self.stopping.load(Ordering::Acquire) {
                ProviderStatus::Stopping
            } else {
                ProviderStatus::Starting
            };
        };
        match &owner.running {
            Some(running) if !running.connection.stopped.is_cancelled() => ProviderStatus::Ready {
                generation: running.connection.generation.0,
                in_flight: running.connection.lock_requests().pending.len(),
            },
            Some(running) if !running.worker.is_finished() => ProviderStatus::Stopping,
            _ => ProviderStatus::Dormant,
        }
    }

    pub async fn stop(&self) {
        let mut owner = self.owner.lock().await;
        self.stopping.store(true, Ordering::Release);
        let _phase = StopPhase(&self.stopping);
        owner.retire().await;
    }

    pub async fn close(&self) {
        self.closing.cancel();
        self.stop().await;
    }

    pub(crate) async fn current(&self) -> Option<ProviderLease> {
        let owner = self.owner.lock().await;
        owner.running.as_ref().and_then(Running::lease)
    }

    pub(crate) async fn wait_active(&self) -> Option<ProviderLease> {
        loop {
            if self.closing.is_cancelled() {
                return None;
            }
            if let Some(lease) = self.current().await {
                return Some(lease);
            }
            tokio::select! {
                _ = self.closing.cancelled() => return None,
                _ = self.activated.notified() => {},
            }
        }
    }

    pub(crate) async fn ensure_ready(&self) -> Result<ProviderLease, ProviderError> {
        let mut owner = self.owner.lock().await;
        if self.closing.is_cancelled() {
            return Err(not_sent(
                "provider_closed",
                "A2A outbound provider is closed",
            ));
        }
        if let Some(lease) = owner.running.as_ref().and_then(Running::lease) {
            return Ok(lease);
        }
        owner.retire().await;
        let sequence = owner
            .last_generation
            .checked_add(1)
            .ok_or_else(|| not_sent("generation_exhausted", "A2A outbound generation exhausted"))?;
        owner.last_generation = sequence;
        let generation = Generation(sequence);
        let process = process::start(&self.server_exe, generation, &self.closing)
            .await
            .map_err(|error| not_sent("provider_start", error.to_string()))?;
        let (commands, command_rx) = mpsc::channel(COMMAND_CAPACITY);
        let connection = Arc::new(Connection {
            generation,
            stopped: CancellationToken::new(),
            commands,
            controls: Notify::new(),
            requests: Mutex::new(Requests::default()),
        });
        owner.running = Some(Running {
            worker: tokio::spawn(process.run(Arc::clone(&connection), command_rx)),
            connection: Arc::clone(&connection),
        });
        self.activated.notify_one();
        Ok(ProviderLease(connection))
    }
}

impl Drop for A2AProviderRuntime {
    fn drop(&mut self) {
        self.closing.cancel();
        if let Some(running) = &self.owner.get_mut().running {
            running.connection.stopped.cancel();
        }
    }
}

impl Owner {
    async fn retire(&mut self) {
        if let Some(running) = &mut self.running {
            running.retire().await;
            self.running = None;
        }
    }
}

impl Running {
    fn lease(&self) -> Option<ProviderLease> {
        (!self.connection.stopped.is_cancelled()).then(|| ProviderLease(self.connection.clone()))
    }

    async fn retire(&mut self) {
        self.connection.stopped.cancel();
        if let Err(error) = (&mut self.worker).await {
            self.connection.fail_all();
            tracing::warn!(%error, "A2A outbound process supervisor failed");
        }
    }
}

impl ProviderLease {
    pub(crate) fn is_current(&self) -> bool {
        !self.0.stopped.is_cancelled()
    }

    pub(crate) async fn stopped(&self) {
        self.0.stopped.cancelled().await;
    }

    pub(crate) fn try_submit(
        &self,
        request: OutboundRequest,
    ) -> Result<ProviderCall, ProviderError> {
        let mut requests = self.0.lock_requests();
        if self.0.stopped.is_cancelled() {
            return Err(not_sent(
                "provider_stopped",
                "A2A outbound generation retired",
            ));
        }
        if requests.pending.len() == MAX_PENDING {
            return Err(not_sent(
                "provider_busy",
                "A2A outbound request limit reached",
            ));
        }
        let permit =
            self.0.commands.try_reserve().map_err(|_| {
                not_sent("provider_busy", "A2A outbound command queue is unavailable")
            })?;
        requests.next_id = requests.next_id.checked_add(1).ok_or_else(|| {
            not_sent(
                "request_id_exhausted",
                "A2A outbound request identifier exhausted",
            )
        })?;
        let id = RequestId(requests.next_id);
        let (stream, stream_rx) = mpsc::channel(STREAM_CAPACITY);
        let (terminal, terminal_rx) = oneshot::channel();
        requests.pending.insert(
            id,
            Pending {
                started: false,
                cancel_requested: false,
                cancel_written: false,
                stream_overflowed: false,
                stream,
                terminal,
            },
        );
        permit.send((id, request));
        Ok(ProviderCall {
            connection: self.0.clone(),
            id,
            stream: stream_rx,
            terminal: terminal_rx,
        })
    }
}

impl ProviderCall {
    pub(crate) fn cancel(&self) {
        self.connection.cancel(self.id);
    }

    pub(crate) async fn next_item(&mut self) -> Option<serde_json::Value> {
        self.stream.recv().await
    }

    pub(crate) async fn outcome(mut self) -> Terminal {
        (&mut self.terminal)
            .await
            .unwrap_or_else(|_| Err(lost(true)))
    }
}

impl Drop for ProviderCall {
    fn drop(&mut self) {
        self.cancel();
    }
}

impl Connection {
    fn lock_requests(&self) -> MutexGuard<'_, Requests> {
        self.requests
            .lock()
            .expect("A2A outbound request state poisoned")
    }

    fn cancel(&self, id: RequestId) {
        let mut requests = self.lock_requests();
        let Some(request) = requests.pending.get_mut(&id) else {
            return;
        };
        if request.started {
            request.cancel_requested = true;
            self.controls.notify_one();
        } else if let Some(request) = requests.pending.remove(&id) {
            let _ = request.terminal.send(Err(not_sent(
                "cancelled",
                "A2A request cancelled before writing",
            )));
        }
    }

    fn start_write(&self, id: RequestId) -> bool {
        let mut requests = self.lock_requests();
        if self.stopped.is_cancelled() {
            return false;
        }
        let Some(request) = requests.pending.get_mut(&id) else {
            return false;
        };
        request.started = true;
        true
    }

    fn next_control(&self) -> Option<HostFrame> {
        let mut requests = self.lock_requests();
        let (&request_id, pending) = requests
            .pending
            .iter_mut()
            .find(|(_, pending)| pending.cancel_requested && !pending.cancel_written)?;
        pending.cancel_written = true;
        Some(HostFrame::Cancel {
            generation: self.generation,
            request_id,
        })
    }

    fn complete(&self, id: RequestId, result: Terminal) {
        if let Some(request) = self.lock_requests().pending.remove(&id) {
            let result = if request.stream_overflowed {
                Err(ProviderError {
                    delivery: ProviderDeliveryStatus::Unknown,
                    kind: ProviderErrorKind::ContextBusy,
                    message: "A2A stream exceeded the caller's event buffer".into(),
                })
            } else {
                result
            };
            let _ = request.terminal.send(result);
        }
    }

    fn on_event(&self, id: RequestId, event: OutboundEvent) {
        match event {
            OutboundEvent::Response { result } => self.complete(id, result),
            OutboundEvent::StreamItem { result: Ok(value) } => {
                if let Some(request) = self.lock_requests().pending.get_mut(&id) {
                    match request.stream.try_send(value) {
                        Err(mpsc::error::TrySendError::Full(_)) => {
                            request.stream_overflowed = true;
                            request.cancel_requested = true;
                            self.controls.notify_one();
                        }
                        Err(mpsc::error::TrySendError::Closed(_)) => {
                            request.cancel_requested = true;
                            self.controls.notify_one();
                        }
                        Ok(()) => {}
                    }
                }
            }
            OutboundEvent::StreamItem { result: Err(error) } => self.complete(id, Err(error)),
        }
    }

    fn fail_all(&self) {
        self.stopped.cancel();
        for (_, request) in self.lock_requests().pending.drain() {
            let _ = request.terminal.send(Err(lost(request.started)));
        }
    }
}

pub(crate) fn not_sent(kind: &str, message: impl Into<String>) -> ProviderError {
    let kind = match kind {
        "cancelled" => ProviderErrorKind::CancellationPending,
        "invalid_request_frame" => ProviderErrorKind::InvalidRequest,
        "provider_busy" => ProviderErrorKind::ContextBusy,
        _ => ProviderErrorKind::AgentUnreachable,
    };
    ProviderError {
        delivery: ProviderDeliveryStatus::NotSent,
        kind,
        message: message.into(),
    }
}

fn lost(started: bool) -> ProviderError {
    if started {
        ProviderError {
            delivery: ProviderDeliveryStatus::Unknown,
            kind: ProviderErrorKind::AgentUnreachable,
            message: "A2A provider stopped after submission may have occurred".into(),
        }
    } else {
        not_sent(
            "provider_disconnected",
            "A2A provider stopped before writing the request",
        )
    }
}
