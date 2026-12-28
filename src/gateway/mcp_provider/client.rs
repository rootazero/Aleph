//! Generation-scoped dispatch over the provider's private pipe.

use std::collections::{HashMap, HashSet};
use std::future::{poll_fn, Future};
use std::sync::{Arc, Mutex, MutexGuard};
use std::task::Poll;

use aleph_mcp_provider_ipc::{
    encode_frame_body, CallbackRequest, CallbackResponse, ConnectionKey, CoreFrame, Diagnosis,
    PreflightTarget, ProviderFrame, Request, Response, WireFailure,
};
use tokio::io::AsyncWrite;
use tokio::process::{ChildStdin, ChildStdout};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{timeout_at, Instant};
use tokio_util::sync::CancellationToken;

use super::{
    framing::{read_frame, write_encoded_frame},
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
    #[cfg(any(target_os = "macos", test))]
    admitted_stdio: bool,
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
        let (session, receiver) = Self::new(generation, status);
        tokio::spawn(session.clone().read(output, control));
        tokio::spawn(session.clone().write(input, receiver));
        session
    }

    fn new(
        generation: u64,
        status: watch::Sender<ProviderSnapshot>,
    ) -> (Self, mpsc::Receiver<CoreFrame>) {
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
                #[cfg(any(target_os = "macos", test))]
                admitted_stdio: false,
            }),
        }));
        (session, receiver)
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
        self.enqueue(request, deadline)?.await
    }

    /// Order a request on the pipe without holding its admission lock through remote I/O.
    pub(crate) fn enqueue(
        &self,
        request: Request,
        deadline: Instant,
    ) -> Result<impl Future<Output = Reply> + '_, WireFailure> {
        if matches!(
            request,
            Request::Hello { .. } | Request::Shutdown | Request::Cancel { .. }
        ) {
            return Err(rejected(Diagnosis::InvalidRequest));
        }
        self.dispatch(request, deadline, false)
    }

    pub(super) async fn graceful_stop(&self, deadline: Instant) -> bool {
        let Ok(reply) = self.dispatch(Request::Shutdown, deadline, true) else {
            return false;
        };
        matches!(reply.await, Ok(Response::Shutdown))
    }

    #[cfg(any(target_os = "macos", test))]
    pub(super) fn requires_stdio_cleanup_receipt(&self) -> bool {
        self.0.lock().admitted_stdio
    }

    fn dispatch(
        &self,
        request: Request,
        deadline: Instant,
        internal: bool,
    ) -> Result<impl Future<Output = Reply> + '_, WireFailure> {
        #[cfg(any(target_os = "macos", test))]
        let admits_stdio = matches!(
            &request,
            Request::Connect { spec }
                if matches!(spec.transport, aleph_mcp_provider_ipc::ConnectionTransport::Stdio { .. })
        );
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
            // This is the last admission check before the provider can execute.
            if matches!(&request, Request::CallTool { .. })
                && crate::tools::execution_journal::ExecutionJournal::in_handler()
                    .is_some_and(|journal| journal.validate_entry_authorization().is_err())
            {
                return Err(rejected(Diagnosis::ConnectionUnavailable));
            }
            match self.0.outgoing.try_send(CoreFrame::Request { id, request }) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    return Err(rejected(Diagnosis::Capacity));
                }
                Err(mpsc::error::TrySendError::Closed(_)) => {
                    self.0.close(&mut state, Diagnosis::TransportLost);
                    return Err(rejected(Diagnosis::TransportLost));
                }
            }
            #[cfg(any(target_os = "macos", test))]
            {
                state.admitted_stdio |= admits_stdio;
            }
            state.pending.insert(id, Pending { expected, reply });
            (RequestGuard { session: self, id }, response)
        };
        Ok(async move {
            let _guard = guard;
            match timeout_at(deadline, response).await {
                Ok(Ok(result)) => result,
                Ok(Err(_)) => Err(unknown(Diagnosis::TransportLost)),
                Err(_) => Err(unknown(Diagnosis::TimedOut)),
            }
        })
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
        // Enqueue while holding the same gate as retirement. After fencing,
        // even correctly keyed frames belong to a retired generation.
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
            let intact = tokio::select! {
                biased;
                _ = self.0.pipe_closed.cancelled() => return,
                intact = self.write_admitted(&mut input, &frame) => intact,
            };
            if !intact {
                self.close();
                return;
            }
        }
    }

    async fn write_admitted(
        &self,
        input: &mut (impl AsyncWrite + Unpin),
        frame: &CoreFrame,
    ) -> bool {
        let request = match frame {
            CoreFrame::Request { id, request } => Some((*id, request)),
            CoreFrame::CallbackResponse { .. } => None,
        };
        let shutdown = matches!(request, Some((_, Request::Shutdown)));
        let body = encode_frame_body(frame);
        let mut writing = std::pin::pin!(async {
            match body {
                Ok(body) => write_encoded_frame(input, &body).await.is_ok(),
                Err(_) => false,
            }
        });
        let mut retired = std::pin::pin!(self.0.admission_closed.cancelled());
        let mut polled = false;
        poll_fn(|cx| {
            let state = self.0.lock();
            if self.0.pipe_closed.is_cancelled() {
                return Poll::Ready(false);
            }
            if !shutdown && retired.as_mut().poll(cx).is_ready() {
                // A pending write may have emitted a prefix. Close the pipe
                // instead of appending Shutdown to a potentially partial frame.
                return Poll::Ready(!polled);
            }
            if !polled
                && request.is_some_and(|(id, request)| {
                    !matches!(request, Request::Cancel { .. }) && !state.pending.contains_key(&id)
                })
            {
                return Poll::Ready(true);
            }
            polled = true;
            // Each I/O poll is gated against retirement. Waiting for capacity
            // releases the gate so the supervisor can fence and wake this task.
            writing.as_mut().poll(cx)
        })
        .await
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

#[cfg(test)]
impl ProviderSession {
    pub(crate) fn for_test_with_status(
        status: watch::Sender<ProviderSnapshot>,
    ) -> (Self, mpsc::Receiver<CoreFrame>) {
        Self::new(1, status)
    }

    pub(crate) fn for_test() -> (Self, mpsc::Receiver<CoreFrame>) {
        let (status, _) = watch::channel(ProviderSnapshot {
            state: crate::capability::provider::ProviderState::Ready,
            generation: 1,
            accepting: true,
            enabled: true,
            provider_revision: None,
            active_revision: None,
            cleanup_unconfirmed: false,
            detail: None,
        });
        Self::new(1, status)
    }

    pub(crate) fn callback_for_test(
        &self,
        key: ConnectionKey,
        request: CallbackRequest,
    ) -> ProviderCallback {
        let (control, mut intake) = mpsc::channel(1);
        self.handle_frame(
            ProviderFrame::CallbackRequest {
                id: 1,
                key,
                request,
            },
            &control,
        )
        .unwrap();
        let ProviderControl::Callback(callback) = intake.try_recv().unwrap() else {
            panic!()
        };
        callback
    }

    pub(crate) fn reply_for_test(&self, id: u64, result: Result<Response, WireFailure>) {
        let (control, _intake) = mpsc::channel(1);
        self.handle_frame(ProviderFrame::Response { id, result }, &control)
            .expect("fixture response accepted");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io;
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::task::{Context, Wake, Waker};

    fn key() -> ConnectionKey {
        ConnectionKey {
            provider_generation: 1,
            connection_generation: 2,
            owner_token: "owner".into(),
            scope_token: "scope".into(),
            server_id: "fixture".into(),
        }
    }

    #[tokio::test]
    async fn stdio_admission_and_shutdown_ack_are_fenced_independently() {
        use aleph_mcp_provider_ipc::{ConnectionSpec, ConnectionTransport};

        let (session, mut outgoing) = ProviderSession::for_test();
        let request = Request::Connect {
            spec: ConnectionSpec {
                key: key(),
                transport: ConnectionTransport::Stdio {
                    command: "fixture".into(),
                    args: vec![],
                    env: HashMap::new(),
                    cwd: None,
                    requires_runtime: None,
                },
                timeout_seconds: None,
                sampling_enabled: false,
            },
        };
        assert!(!session.requires_stdio_cleanup_receipt());
        let deadline = Instant::now() + std::time::Duration::from_secs(1);
        let binding = tokio::spawn({
            let session = session.clone();
            async move { session.request(request, deadline).await }
        });
        let Some(CoreFrame::Request { id, .. }) = outgoing.recv().await else {
            panic!("expected a Connect frame");
        };
        assert!(session.requires_stdio_cleanup_receipt());
        session
            .0
            .lock()
            .pending
            .remove(&id)
            .unwrap()
            .reply
            .send(Err(rejected(Diagnosis::Cancelled)))
            .unwrap();
        assert!(binding.await.unwrap().is_err());
        session.fence(Diagnosis::Cancelled);
        for response in [Err(rejected(Diagnosis::Internal)), Ok(Response::Shutdown)] {
            let shutdown = tokio::spawn({
                let session = session.clone();
                async move { session.graceful_stop(deadline).await }
            });
            let Some(CoreFrame::Request {
                id,
                request: Request::Shutdown,
            }) = outgoing.recv().await
            else {
                panic!("expected a Shutdown frame after admission closed");
            };
            let acknowledged = response.is_ok();
            session
                .0
                .lock()
                .pending
                .remove(&id)
                .unwrap()
                .reply
                .send(response)
                .unwrap();
            assert_eq!(shutdown.await.unwrap(), acknowledged);
        }
    }

    #[tokio::test]
    async fn retracted_handler_authorization_prevents_tool_frame_enqueue() {
        use crate::capability::backend::TOOL_NAMESPACE;
        use crate::capability::descriptor::CapabilityId;
        use crate::session::tool_execution::ToolExecutionInputEvidence;
        use crate::tools::execution_journal::ExecutionJournal;
        use crate::tools::service::ToolError;

        crate::session::in_process::install_test_session_service();
        let (session, mut outgoing) = ProviderSession::for_test();
        let (expose, allowed) = watch::channel(true);
        let journal = ExecutionJournal::start_operation("fixture", None)
            .await
            .unwrap()
            .with_entry_authorization(move || {
                if *allowed.borrow() {
                    Ok(())
                } else {
                    Err(ToolError::NotFound {
                        name: "fixture".into(),
                    })
                }
            });
        let result = ExecutionJournal::invoke(
            Some(journal.clone()),
            CapabilityId {
                namespace: TOOL_NAMESPACE.into(),
                name: "fixture".into(),
            },
            ToolExecutionInputEvidence::Withheld,
            None,
            || Ok(()),
            async {
                // The durable journal has already admitted this handler.
                expose.send_replace(false);
                session
                    .request(
                        Request::CallTool {
                            key: key(),
                            name: "fixture:tool".into(),
                            arguments: serde_json::json!({}),
                        },
                        Instant::now() + std::time::Duration::from_secs(1),
                    )
                    .await
                    .map_err(|error| {
                        crate::tools::handlers::mcp::map_provider_error("fixture".into(), error)
                    })
            },
        )
        .await;
        assert!(matches!(result, Err(ToolError::NotFound { .. })));
        assert!(matches!(
            outgoing.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
        journal.finish_operation(false).await.unwrap();
    }

    struct ControlWake {
        session: ProviderSession,
        locked: AtomicBool,
    }

    impl Wake for ControlWake {
        fn wake(self: Arc<Self>) {
            self.locked
                .store(self.session.0.state.try_lock().is_err(), Ordering::SeqCst);
        }
    }

    #[test]
    fn callback_and_catalog_enqueue_under_the_admission_gate() {
        let (session, _outgoing) = ProviderSession::for_test();
        for frame in [
            ProviderFrame::CatalogChanged {
                key: key(),
                revision: 1,
            },
            ProviderFrame::CallbackRequest {
                id: 1,
                key: key(),
                request: CallbackRequest::OAuthRefresh,
            },
        ] {
            let (control, mut intake) = mpsc::channel(1);
            let wake = Arc::new(ControlWake {
                session: session.clone(),
                locked: AtomicBool::new(false),
            });
            let waker = Waker::from(wake.clone());
            let mut context = Context::from_waker(&waker);
            assert!(intake.poll_recv(&mut context).is_pending());
            session.handle_frame(frame, &control).unwrap();
            assert!(
                wake.locked.load(Ordering::SeqCst),
                "event enqueued outside admission"
            );
            assert!(intake.try_recv().is_ok());
        }
        session.fence(Diagnosis::Cancelled);
        let (control, mut intake) = mpsc::channel(2);
        session
            .handle_frame(
                ProviderFrame::CatalogChanged {
                    key: key(),
                    revision: 2,
                },
                &control,
            )
            .unwrap();
        session
            .handle_frame(
                ProviderFrame::CallbackRequest {
                    id: 2,
                    key: key(),
                    request: CallbackRequest::OAuthRefresh,
                },
                &control,
            )
            .unwrap();
        assert!(matches!(
            intake.try_recv(),
            Err(mpsc::error::TryRecvError::Empty)
        ));
    }

    #[derive(Default)]
    struct BlockAfterPrefix {
        writes: usize,
        writable: bool,
    }

    impl AsyncWrite for BlockAfterPrefix {
        fn poll_write(
            mut self: Pin<&mut Self>,
            _: &mut Context<'_>,
            bytes: &[u8],
        ) -> Poll<io::Result<usize>> {
            if self.writes == 0 || self.writable {
                self.writes += 1;
                Poll::Ready(Ok(bytes.len()))
            } else {
                self.writable = true;
                Poll::Pending
            }
        }

        fn poll_flush(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
        fn poll_shutdown(self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<io::Result<()>> {
            Poll::Ready(Ok(()))
        }
    }

    #[tokio::test]
    async fn retirement_abandons_a_partially_written_old_frame() {
        let (session, _outgoing) = ProviderSession::for_test();
        let frame = CoreFrame::CallbackResponse {
            id: 1,
            key: key(),
            result: Err(rejected(Diagnosis::Cancelled)),
        };
        let mut output = BlockAfterPrefix::default();
        // Make the underlying transport writable again only after admission
        // is closed, with the previous frame's length already in the pipe.
        let intact = {
            let mut write = std::pin::pin!(session.write_admitted(&mut output, &frame));
            poll_fn(|cx| {
                assert!(write.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            session.fence(Diagnosis::Cancelled);
            write.await
        };
        assert!(
            !intact,
            "a partially written frame requires closing the pipe"
        );
        assert_eq!(output.writes, 1, "the old frame wrote after fencing");
    }
}
