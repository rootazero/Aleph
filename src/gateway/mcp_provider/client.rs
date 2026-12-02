//! Generation-scoped dispatch over the provider's private pipe.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard};

use aleph_mcp_provider_ipc::{
    CallbackRequest, CallbackResponse, ConnectionKey, CoreFrame, Diagnosis, PreflightTarget,
    ProviderFrame, Request, Response, WireFailure,
};
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{timeout_at, Instant};
use tokio_util::sync::CancellationToken;

use super::{
    framing::{read_frame, write_frame},
    ProviderSnapshot,
};

const CAPACITY: usize = 128;
type Reply = Result<Response, WireFailure>;

/// The private control intake is scoped to a Core-issued generation by its key.
pub enum ProviderControl {
    Callback(ProviderCallback),
    CatalogChanged { key: ConnectionKey, revision: u64 },
}

/// A single-use reply to an exact provider callback. Core authorizes its key.
pub struct ProviderCallback {
    session: ProviderSession,
    id: u64,
    key: ConnectionKey,
    request: CallbackRequest,
    armed: bool,
}

impl ProviderCallback {
    pub fn key(&self) -> &ConnectionKey {
        &self.key
    }

    pub fn request(&self) -> &CallbackRequest {
        &self.request
    }

    pub async fn respond(
        mut self,
        result: Result<CallbackResponse, WireFailure>,
        deadline: Instant,
    ) -> Result<(), WireFailure> {
        if Instant::now() >= deadline {
            return Err(rejected(Diagnosis::TimedOut));
        }
        if result
            .as_ref()
            .is_ok_and(|response| !callback_matches(&self.request, response))
        {
            return Err(rejected(Diagnosis::InvalidRequest));
        }
        self.armed = false;
        self.reply(result)
    }

    fn reply(&self, result: Result<CallbackResponse, WireFailure>) -> Result<(), WireFailure> {
        let mut state = self.session.0.lock();
        if !state.callbacks.remove(&self.id) {
            return Err(rejected(Diagnosis::TransportLost));
        }
        if self
            .session
            .0
            .outgoing
            .try_send(CoreFrame::CallbackResponse {
                id: self.id,
                key: self.key.clone(),
                result,
            })
            .is_err()
        {
            self.session.0.close(&mut state, Diagnosis::TransportLost);
            return Err(rejected(Diagnosis::TransportLost));
        }
        Ok(())
    }
}

impl Drop for ProviderCallback {
    fn drop(&mut self) {
        if self.armed {
            let _ = self.reply(Err(rejected(Diagnosis::Cancelled)));
        }
    }
}

fn callback_matches(request: &CallbackRequest, response: &CallbackResponse) -> bool {
    match (request, response) {
        (CallbackRequest::Sampling { .. }, CallbackResponse::Sampling { .. })
        | (CallbackRequest::OAuthRefresh, CallbackResponse::OAuthRefresh { .. }) => true,
        (
            CallbackRequest::MrtrSampling {
                input_id: expected, ..
            },
            CallbackResponse::MrtrSampling { input_id, .. },
        ) => expected == input_id,
        _ => false,
    }
}

/// A lease and request identity space for one provider process.
#[derive(Clone)]
pub struct ProviderSession(Arc<Client>);

impl std::fmt::Debug for ProviderSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProviderSession")
            .field("generation", &self.generation())
            .finish_non_exhaustive()
    }
}

struct Client {
    generation: u64,
    outgoing: mpsc::Sender<CoreFrame>,
    status: watch::Sender<ProviderSnapshot>,
    admission_closed: CancellationToken,
    pipe_closed: CancellationToken,
    state: Mutex<ClientState>,
}

struct ClientState {
    next_id: u64,
    pending: HashMap<u64, Pending>,
    callbacks: HashSet<u64>,
}

struct Pending {
    expected: ExpectedResponse,
    reply: oneshot::Sender<Reply>,
}

impl ProviderSession {
    pub(super) fn start(
        generation: u64,
        input: ChildStdin,
        output: ChildStdout,
        control: mpsc::Sender<ProviderControl>,
        status: watch::Sender<ProviderSnapshot>,
    ) -> Self {
        let (outgoing, receiver) = mpsc::channel(CAPACITY);
        let session = Self(Arc::new(Client {
            generation,
            outgoing,
            status,
            admission_closed: CancellationToken::new(),
            pipe_closed: CancellationToken::new(),
            state: Mutex::new(ClientState {
                next_id: 2, // The handshake consumes forward ID 1.
                pending: HashMap::new(),
                callbacks: HashSet::new(),
            }),
        }));
        tokio::spawn(session.clone().read(output, control));
        tokio::spawn(session.clone().write(input, receiver));
        session
    }

    pub fn generation(&self) -> u64 {
        self.0.generation
    }

    pub fn is_closed(&self) -> bool {
        self.0.admission_closed.is_cancelled()
    }

    pub async fn wait_closed(&self) {
        self.0.admission_closed.cancelled().await;
    }

    pub async fn request(&self, request: Request, deadline: Instant) -> Reply {
        if matches!(
            request,
            Request::Hello { .. } | Request::Shutdown | Request::Cancel { .. }
        ) {
            return Err(rejected(Diagnosis::InvalidRequest));
        }
        self.dispatch(request, deadline, false).await
    }

    pub(super) async fn graceful_stop(&self, deadline: Instant) {
        let _ = self.dispatch(Request::Shutdown, deadline, true).await;
    }

    async fn dispatch(&self, request: Request, deadline: Instant, internal: bool) -> Reply {
        let expected = ExpectedResponse::from_request(&request, self.generation())?;
        let (guard, response) = {
            let mut state = self.0.lock();
            if self.0.pipe_closed.is_cancelled() || (!internal && self.is_closed()) {
                return Err(rejected(Diagnosis::TransportLost));
            }
            if Instant::now() >= deadline {
                return Err(rejected(Diagnosis::TimedOut));
            }
            if state.pending.len() >= CAPACITY {
                return Err(rejected(Diagnosis::Capacity));
            }
            let Some(id) = state.allocate_id() else {
                self.0.close(&mut state, Diagnosis::Capacity);
                return Err(rejected(Diagnosis::Capacity));
            };
            let (reply, response) = oneshot::channel();
            match self.0.outgoing.try_send(CoreFrame::Request { id, request }) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    return Err(rejected(Diagnosis::Capacity))
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.0.close(&mut state, Diagnosis::TransportLost);
                    return Err(rejected(Diagnosis::TransportLost));
                }
            }
            state.pending.insert(id, Pending { expected, reply });
            (RequestGuard { session: self, id }, response)
        };
        let result = match timeout_at(deadline, response).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(unknown(Diagnosis::TransportLost)),
            Err(_) => Err(unknown(Diagnosis::TimedOut)),
        };
        drop(guard);
        result
    }

    pub(super) fn publish_ready(&self, commit: impl FnOnce()) -> bool {
        let _state = self.0.lock();
        if self.is_closed() {
            return false;
        }
        commit();
        true
    }

    pub(super) fn fence(&self, diagnosis: Diagnosis) {
        let mut state = self.0.lock();
        self.0.fence(&mut state, diagnosis);
    }

    pub(super) fn close(&self) {
        let mut state = self.0.lock();
        self.0.close(&mut state, Diagnosis::TransportLost);
    }

    async fn read(self, mut output: ChildStdout, control: mpsc::Sender<ProviderControl>) {
        let diagnosis = loop {
            let frame = tokio::select! {
                biased;
                _ = self.0.pipe_closed.cancelled() => return,
                frame = read_frame::<ProviderFrame>(&mut output) => frame,
            };
            let handled = match frame {
                Ok(Some(frame)) => self.handle_frame(frame, &control),
                Ok(None) => Err(Diagnosis::TransportLost),
                Err(_) => Err(Diagnosis::ProtocolError),
            };
            if let Err(diagnosis) = handled {
                break diagnosis;
            }
        };
        let mut state = self.0.lock();
        self.0.close(&mut state, diagnosis);
    }

    fn handle_frame(
        &self,
        frame: ProviderFrame,
        control: &mpsc::Sender<ProviderControl>,
    ) -> Result<(), Diagnosis> {
        let mut state = self.0.lock();
        match frame {
            ProviderFrame::Response { id, result } => {
                if let Some(pending) = state.pending.get(&id) {
                    if result
                        .as_ref()
                        .is_ok_and(|reply| !pending.expected.matches(reply))
                    {
                        return Err(Diagnosis::ProtocolError);
                    }
                    let pending = state.pending.remove(&id).expect("held pending state");
                    let _ = pending.reply.send(result);
                } else if id == 0 || id == 1 || id >= state.next_id {
                    return Err(Diagnosis::ProtocolError);
                }
                return Ok(());
            }
            _ if self.is_closed() => return Ok(()),
            _ => {}
        }
        // Reserve intake before creating the owning callback; its Drop also locks state.
        let permit = control.try_reserve().map_err(|error| match error {
            mpsc::error::TrySendError::Full(_) => Diagnosis::Capacity,
            mpsc::error::TrySendError::Closed(_) => Diagnosis::TransportLost,
        })?;
        let event = match frame {
            ProviderFrame::CallbackRequest { id, key, request } => {
                if key.provider_generation != self.generation()
                    || state.callbacks.len() >= CAPACITY
                    || !state.callbacks.insert(id)
                {
                    return Err(Diagnosis::ProtocolError);
                }
                ProviderControl::Callback(ProviderCallback {
                    session: self.clone(),
                    id,
                    key,
                    request,
                    armed: true,
                })
            }
            ProviderFrame::CatalogChanged { key, revision } => {
                if key.provider_generation != self.generation() {
                    return Err(Diagnosis::ProtocolError);
                }
                ProviderControl::CatalogChanged { key, revision }
            }
            ProviderFrame::Response { .. } => unreachable!("responses handled above"),
        };
        drop(state);
        permit.send(event);
        Ok(())
    }

    async fn write(self, mut input: ChildStdin, mut receiver: mpsc::Receiver<CoreFrame>) {
        loop {
            let frame = tokio::select! {
                biased;
                _ = self.0.pipe_closed.cancelled() => return,
                frame = receiver.recv() => frame,
            };
            let Some(frame) = frame else { return };
            if self.is_closed()
                && !matches!(
                    frame,
                    CoreFrame::Request {
                        request: Request::Shutdown,
                        ..
                    }
                )
            {
                continue;
            }
            if let CoreFrame::Request { id, request } = &frame {
                if !matches!(request, Request::Cancel { .. })
                    && !self.0.lock().pending.contains_key(id)
                {
                    continue;
                }
            }
            let written = tokio::select! {
                biased;
                _ = self.0.pipe_closed.cancelled() => return,
                written = write_frame(&mut input, &frame) => written,
            };
            if written.is_err() {
                self.close();
                return;
            }
        }
    }
}

impl Client {
    fn lock(&self) -> MutexGuard<'_, ClientState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn fence(&self, state: &mut ClientState, diagnosis: Diagnosis) {
        if !self.admission_closed.is_cancelled() {
            self.status.send_if_modified(|snapshot| {
                self.admission_closed.cancel();
                if snapshot.generation != self.generation || !snapshot.accepting {
                    return false;
                }
                snapshot.accepting = false;
                true
            });
        }
        state.callbacks.clear();
        for (_, pending) in state.pending.drain() {
            let _ = pending.reply.send(Err(unknown(diagnosis)));
        }
    }

    fn close(&self, state: &mut ClientState, diagnosis: Diagnosis) {
        self.fence(state, diagnosis);
        self.pipe_closed.cancel();
    }
}

impl ClientState {
    fn allocate_id(&mut self) -> Option<u64> {
        let id = self.next_id;
        self.next_id = id.checked_add(1)?;
        Some(id)
    }
}

struct RequestGuard<'a> {
    session: &'a ProviderSession,
    id: u64,
}

impl Drop for RequestGuard<'_> {
    fn drop(&mut self) {
        let client = &self.session.0;
        let mut state = client.lock();
        if state.pending.remove(&self.id).is_some() && !self.session.is_closed() {
            if let Some(id) = state.allocate_id() {
                // Cancellation is best effort. It cannot establish the original outcome.
                let _ = client.outgoing.try_send(CoreFrame::Request {
                    id,
                    request: Request::Cancel {
                        request_id: self.id,
                    },
                });
            }
        }
    }
}

fn rejected(diagnosis: Diagnosis) -> WireFailure {
    WireFailure::NotDispatched { diagnosis }
}

fn unknown(diagnosis: Diagnosis) -> WireFailure {
    WireFailure::OutcomeUnknown { diagnosis }
}

// Keep only reply identity while a request is outstanding, never access material.
enum ExpectedResponse {
    Connect(ConnectionKey),
    Disconnect,
    Snapshot(ConnectionKey),
    List(u64),
    CallTool,
    ReadResource,
    GetPrompt,
    Preflight,
    Shutdown,
}

impl ExpectedResponse {
    fn from_request(request: &Request, generation: u64) -> Result<Self, WireFailure> {
        let key = match request {
            Request::Connect { spec } => Some(&spec.key),
            Request::Preflight {
                target: PreflightTarget::Remote { key, .. },
            } => Some(key),
            Request::Disconnect { key }
            | Request::Snapshot { key }
            | Request::CallTool { key, .. }
            | Request::ReadResource { key, .. }
            | Request::GetPrompt { key, .. } => Some(key),
            _ => None,
        };
        if key.is_some_and(|key| key.provider_generation != generation) {
            return Err(rejected(Diagnosis::InvalidRequest));
        }
        Ok(match request {
            Request::Connect { spec } => Self::Connect(spec.key.clone()),
            Request::Disconnect { .. } => Self::Disconnect,
            Request::Snapshot { key } => Self::Snapshot(key.clone()),
            Request::List => Self::List(generation),
            Request::CallTool { .. } => Self::CallTool,
            Request::ReadResource { .. } => Self::ReadResource,
            Request::GetPrompt { .. } => Self::GetPrompt,
            Request::Preflight { .. } => Self::Preflight,
            Request::Shutdown => Self::Shutdown,
            Request::Cancel { .. } | Request::Hello { .. } => {
                return Err(rejected(Diagnosis::InvalidRequest))
            }
        })
    }

    fn matches(&self, response: &Response) -> bool {
        match (self, response) {
            (Self::Connect(key), Response::Connect { binding }) => *key == binding.key,
            (Self::Snapshot(key), Response::Snapshot { snapshot }) => *key == snapshot.key,
            (Self::List(generation), Response::List { bindings }) => bindings
                .iter()
                .all(|binding| binding.key.provider_generation == *generation),
            (Self::Disconnect, Response::Disconnect)
            | (Self::CallTool, Response::CallTool { .. })
            | (Self::ReadResource, Response::ReadResource { .. })
            | (Self::GetPrompt, Response::GetPrompt { .. })
            | (Self::Preflight, Response::Preflight)
            | (Self::Shutdown, Response::Shutdown) => true,
            _ => false,
        }
    }
}
