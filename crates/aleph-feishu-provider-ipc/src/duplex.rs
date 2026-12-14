use super::*;
use std::{
    collections::HashMap,
    pin::Pin,
    sync::{
        atomic::{AtomicBool, AtomicU8, Ordering},
        Arc, Mutex,
    },
    task::Poll,
};
use tokio::{
    sync::{mpsc, oneshot, watch, Semaphore},
    time::{timeout_at, Instant},
};
use tokio_util::{sync::CancellationToken, task::TaskTracker};

pub const APPLICATION_SLOTS: usize = 8;
const CONTROL_SLOTS: usize = 2;
const QUEUED: u8 = 0;
const WRITING: u8 = 1;
const ABANDONED: u8 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CallError {
    Unwritten,
    PossiblyWritten,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Core,
    Provider,
}

/// Synchronously authorize a single poll of the underlying writer.
/// Implementations must release their source guards before returning.
pub trait WriteAdmission: Send + Sync {
    fn submit(&self, write: Box<dyn FnOnce() + '_>);
}

struct GuardedWrite {
    request_id: RequestId,
    admission: Arc<dyn WriteAdmission>,
    cancelled: CancellationToken,
}

struct Write {
    bytes: Vec<u8>,
    status: Option<Arc<AtomicU8>>,
    deadline: Option<Instant>,
    flushed: Option<oneshot::Sender<()>>,
    guarded: Option<GuardedWrite>,
}

struct Pending {
    reply: oneshot::Sender<FrameBody>,
    kind: ReplyKind,
    status: Arc<AtomicU8>,
}

#[derive(Clone, Copy)]
enum ReplyKind {
    Send,
    Open,
    Snapshot,
    Settle,
    Stop,
    Admit,
}

impl ReplyKind {
    fn for_request(body: &FrameBody, sender: Role) -> Option<Self> {
        match (sender, body) {
            (Role::Core, FrameBody::CoreRequest(CoreRequest::Send(_))) => Some(Self::Send),
            (Role::Core, FrameBody::CoreRequest(CoreRequest::OpenStream { .. })) => {
                Some(Self::Open)
            }
            (Role::Core, FrameBody::CoreRequest(CoreRequest::Snapshot { .. })) => {
                Some(Self::Snapshot)
            }
            (Role::Core, FrameBody::CoreRequest(CoreRequest::Settle { .. })) => Some(Self::Settle),
            (Role::Core, FrameBody::CoreRequest(CoreRequest::Stop)) => Some(Self::Stop),
            (Role::Provider, FrameBody::ProviderRequest(ProviderRequest::AdmitInbound(_))) => {
                Some(Self::Admit)
            }
            _ => None,
        }
    }

    fn accepts(self, body: &FrameBody) -> bool {
        match (self, body) {
            (Self::Admit, FrameBody::CoreReply(CoreReply::Admission(_))) => true,
            (Self::Admit, _) => false,
            (_, FrameBody::ProviderReply(ProviderReply::Rejected | ProviderReply::Busy)) => true,
            (Self::Send, FrameBody::ProviderReply(ProviderReply::Sent(_)))
            | (Self::Open, FrameBody::ProviderReply(ProviderReply::Opened(_)))
            | (Self::Snapshot, FrameBody::ProviderReply(ProviderReply::Snapshot(_)))
            | (Self::Settle, FrameBody::ProviderReply(ProviderReply::Settled(_)))
            | (Self::Stop, FrameBody::ProviderReply(ProviderReply::Stopped)) => true,
            _ => false,
        }
    }

    fn timeout(self) -> Duration {
        match self {
            Self::Send | Self::Snapshot | Self::Settle => DELIVERY_TIMEOUT,
            Self::Open | Self::Stop | Self::Admit => CONTROL_TIMEOUT,
        }
    }

    fn unavailable(self) -> FrameBody {
        match self {
            Self::Admit => FrameBody::CoreReply(CoreReply::Admission(Admission::Retry)),
            _ => FrameBody::ProviderReply(ProviderReply::Busy),
        }
    }
}

struct State {
    next_id: u64,
    pending: HashMap<RequestId, Pending>,
    closed: bool,
}

struct Shared {
    role: Role,
    binding: BindingId,
    generation: u64,
    stop: CancellationToken,
    state: Mutex<State>,
    application: mpsc::Sender<Write>,
    control: mpsc::Sender<Write>,
    responses: mpsc::Sender<Write>,
    admission_revoked: AtomicBool,
    application_slots: Semaphore,
    control_slots: Semaphore,
    health: watch::Sender<Option<Health>>,
}

impl Shared {
    fn close(&self) {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return;
        }
        state.closed = true;
        for pending in state.pending.values() {
            let _ = pending.status.compare_exchange(
                QUEUED,
                ABANDONED,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
        state.pending.clear();
        self.stop.cancel();
    }

    fn encode(&self, id: RequestId, body: FrameBody) -> io::Result<Vec<u8>> {
        encode(
            &Frame {
                binding: self.binding,
                generation: Some(self.generation),
                id,
                body,
            },
            FRAME_LIMIT,
        )
    }

    fn respond(
        &self,
        id: RequestId,
        body: FrameBody,
        kind: ReplyKind,
        flushed: Option<oneshot::Sender<()>>,
    ) -> io::Result<()> {
        let queue = if matches!(kind, ReplyKind::Stop) {
            &self.control
        } else {
            &self.responses
        };
        let result = self.encode(id, body).and_then(|bytes| {
            queue
                .try_send(Write {
                    bytes,
                    status: None,
                    deadline: None,
                    flushed,
                    guarded: None,
                })
                .map_err(|_| invalid_frame())
        });
        if result.is_err() {
            self.close();
        }
        result
    }
}

pub struct Duplex(Arc<Shared>, TaskTracker);

pub struct Incoming {
    control: mpsc::Receiver<(Frame, Responder)>,
    application: mpsc::Receiver<(Frame, Responder)>,
    shared: Arc<Shared>,
}

impl Incoming {
    pub async fn recv(&mut self) -> Option<(Frame, Responder)> {
        loop {
            tokio::select! {
                biased;
                _ = self.shared.stop.cancelled() => return None,
                frame = self.control.recv() => return frame,
                frame = self.application.recv() => {
                    let (frame, responder) = frame?;
                    if !self.shared.admission_revoked.load(Ordering::Acquire) {
                        return Some((frame, responder));
                    }
                    let reply = responder.kind.unavailable();
                    responder.reply(reply).ok()?;
                }
            }
        }
    }
}

pub struct Responder {
    shared: Arc<Shared>,
    id: RequestId,
    kind: ReplyKind,
    _slot: tokio::sync::OwnedSemaphorePermit,
}

impl Responder {
    pub fn reply(self, body: FrameBody) -> io::Result<()> {
        if !self.kind.accepts(&body) {
            self.shared.close();
            return Err(invalid_frame());
        }
        self.shared.respond(self.id, body, self.kind, None)
    }

    pub async fn reply_and_flush(self, body: FrameBody, deadline: Instant) -> io::Result<()> {
        if !self.kind.accepts(&body) {
            self.shared.close();
            return Err(invalid_frame());
        }
        let (sent, wait) = oneshot::channel();
        self.shared.respond(self.id, body, self.kind, Some(sent))?;
        match timeout_at(deadline, wait).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(io::Error::other("Feishu IPC reply did not flush")),
        }
    }
}

struct CallGuard<'a> {
    shared: &'a Shared,
    id: RequestId,
    status: Arc<AtomicU8>,
    writer_cancellation: Option<CancellationToken>,
}

impl CallGuard<'_> {
    fn failure(&self) -> CallError {
        // A guarded write keeps its first-byte classification under this lock.
        let _state = self
            .writer_cancellation
            .as_ref()
            .map(|_| self.shared.state.lock().unwrap());
        // Only the writer may cross the boundary from QUEUED to WRITING.
        // A cancelled queue entry stays cancelled even if dequeued later.
        if self
            .status
            .compare_exchange(QUEUED, ABANDONED, Ordering::AcqRel, Ordering::Acquire)
            == Err(WRITING)
        {
            CallError::PossiblyWritten
        } else {
            CallError::Unwritten
        }
    }
}

impl Drop for CallGuard<'_> {
    fn drop(&mut self) {
        self.failure();
        let mut state = self.shared.state.lock().unwrap();
        state.pending.remove(&self.id);
        if let Some(cancelled) = &self.writer_cancellation {
            cancelled.cancel();
        }
    }
}

impl Duplex {
    pub fn start(
        reader: impl AsyncRead + Unpin + Send + 'static,
        writer: impl AsyncWrite + Unpin + Send + 'static,
        role: Role,
        binding: BindingId,
        generation: u64,
    ) -> (Self, Incoming) {
        let (application, app_writes) = mpsc::channel(APPLICATION_SLOTS);
        let (control, ctl_writes) = mpsc::channel(CONTROL_SLOTS);
        let (responses, reply_writes) = mpsc::channel(APPLICATION_SLOTS + CONTROL_SLOTS);
        let (app_in, application_in) = mpsc::channel(APPLICATION_SLOTS);
        let (ctl_in, control_in) = mpsc::channel(CONTROL_SLOTS);
        let (health, _) = watch::channel(None);
        let shared = Arc::new(Shared {
            role,
            binding,
            generation,
            stop: CancellationToken::new(),
            state: Mutex::new(State {
                next_id: 3,
                pending: HashMap::new(),
                closed: false,
            }),
            application,
            control,
            responses,
            health,
            admission_revoked: AtomicBool::new(false),
            application_slots: Semaphore::new(APPLICATION_SLOTS),
            control_slots: Semaphore::new(CONTROL_SLOTS),
        });
        let workers = TaskTracker::new();
        workers.spawn(read_loop(reader, shared.clone(), app_in, ctl_in));
        workers.spawn(write_loop(
            writer,
            shared.clone(),
            app_writes,
            ctl_writes,
            reply_writes,
        ));
        workers.close();
        let incoming = Incoming {
            control: control_in,
            application: application_in,
            shared: shared.clone(),
        };
        (Self(shared, workers), incoming)
    }

    /// The last sanitized report. Observe `closed()` for connection loss and
    /// release the watch borrow before awaiting more work.
    pub fn health(&self) -> watch::Receiver<Option<Health>> {
        self.0.health.subscribe()
    }

    pub fn publish_health(&self, notice: ProviderNotice) -> io::Result<()> {
        if self.0.role != Role::Provider || self.0.stop.is_cancelled() {
            return Err(invalid_frame());
        }
        let bytes = self
            .0
            .encode(RequestId(0), FrameBody::ProviderNotice(notice))?;
        self.0
            .application
            .try_send(Write {
                bytes,
                status: None,
                deadline: None,
                flushed: None,
                guarded: None,
            })
            .map_err(|_| invalid_frame())
    }

    pub async fn closed(&self) {
        self.0.stop.cancelled().await;
    }

    pub fn close(&self) {
        self.0.close();
    }

    pub async fn close_and_wait(&self) {
        self.close();
        self.1.wait().await;
    }

    pub fn revoke_application(&self) {
        self.0.admission_revoked.store(true, Ordering::Release);
    }

    pub async fn call_guarded_send(
        &self,
        send: FeishuSend,
        deadline: Instant,
        admission: Arc<dyn WriteAdmission>,
    ) -> Result<FrameBody, CallError> {
        self.call_guarded_reply(CoreRequest::Send(send), deadline, admission)
            .await
    }

    pub async fn call_guarded_reply(
        &self,
        request: CoreRequest,
        deadline: Instant,
        admission: Arc<dyn WriteAdmission>,
    ) -> Result<FrameBody, CallError> {
        if matches!(request, CoreRequest::Stop) {
            return Err(CallError::Unwritten);
        }
        self.call_inner(FrameBody::CoreRequest(request), deadline, Some(admission))
            .await
    }

    pub async fn call(&self, body: FrameBody, deadline: Instant) -> Result<FrameBody, CallError> {
        self.call_inner(body, deadline, None).await
    }

    async fn call_inner(
        &self,
        body: FrameBody,
        deadline: Instant,
        admission: Option<Arc<dyn WriteAdmission>>,
    ) -> Result<FrameBody, CallError> {
        let shared = &self.0;
        let kind = ReplyKind::for_request(&body, shared.role).ok_or(CallError::Unwritten)?;
        let deadline = deadline.min(Instant::now() + kind.timeout());
        let (slots, queue) = if matches!(kind, ReplyKind::Stop) {
            (&shared.control_slots, &shared.control)
        } else {
            (&shared.application_slots, &shared.application)
        };
        if matches!(kind, ReplyKind::Stop) {
            self.revoke_application();
        } else if shared.admission_revoked.load(Ordering::Acquire) {
            return Err(CallError::Unwritten);
        }
        let _slot = slots.try_acquire().map_err(|_| CallError::Unwritten)?;
        let (reply, wait) = oneshot::channel();
        let status = Arc::new(AtomicU8::new(QUEUED));
        let id = {
            let mut state = shared.state.lock().unwrap();
            if state.closed || Instant::now() >= deadline {
                return Err(CallError::Unwritten);
            }
            let id = RequestId(state.next_id);
            state.next_id = state.next_id.checked_add(1).ok_or(CallError::Unwritten)?;
            state.pending.insert(
                id,
                Pending {
                    reply,
                    kind,
                    status: status.clone(),
                },
            );
            id
        };
        let guarded = admission.map(|admission| GuardedWrite {
            request_id: id,
            admission,
            cancelled: CancellationToken::new(),
        });
        let mut guard = CallGuard {
            shared,
            id,
            status: status.clone(),
            writer_cancellation: guarded.as_ref().map(|write| write.cancelled.clone()),
        };
        let bytes = shared.encode(id, body).map_err(|_| CallError::Unwritten)?;
        queue
            .try_send(Write {
                bytes,
                status: Some(status),
                deadline: Some(deadline),
                flushed: None,
                guarded,
            })
            .map_err(|_| CallError::Unwritten)?;
        match timeout_at(deadline, wait).await {
            Ok(Ok(body)) => {
                guard.writer_cancellation.take();
                Ok(body)
            }
            _ => Err(guard.failure()),
        }
    }
}

impl Drop for Duplex {
    fn drop(&mut self) {
        self.close();
    }
}

async fn read_loop(
    mut reader: impl AsyncRead + Unpin,
    shared: Arc<Shared>,
    application: mpsc::Sender<(Frame, Responder)>,
    control: mpsc::Sender<(Frame, Responder)>,
) {
    let app_slots = Arc::new(Semaphore::new(APPLICATION_SLOTS));
    let control_slots = Arc::new(Semaphore::new(CONTROL_SLOTS));
    let peer = match shared.role {
        Role::Core => Role::Provider,
        Role::Provider => Role::Core,
    };
    loop {
        let frame = tokio::select! {
            biased;
            _ = shared.stop.cancelled() => break,
            result = read_frame(&mut reader, FRAME_LIMIT) => match result {
                Ok(frame) => frame,
                Err(_) => break,
            },
        };
        if frame.binding != shared.binding || frame.generation != Some(shared.generation) {
            break;
        }
        if let Some(kind) = ReplyKind::for_request(&frame.body, peer) {
            if frame.id.0 < 3 {
                break;
            }
            let (queue, slots) = if matches!(kind, ReplyKind::Stop) {
                (&control, &control_slots)
            } else {
                (&application, &app_slots)
            };
            if matches!(kind, ReplyKind::Stop) {
                shared.admission_revoked.store(true, Ordering::Release);
            } else if shared.admission_revoked.load(Ordering::Acquire) {
                if shared
                    .respond(frame.id, kind.unavailable(), kind, None)
                    .is_err()
                {
                    break;
                }
                continue;
            }
            match slots.clone().try_acquire_owned() {
                Ok(slot) => {
                    let responder = Responder {
                        shared: shared.clone(),
                        id: frame.id,
                        kind,
                        _slot: slot,
                    };
                    if queue.try_send((frame, responder)).is_err() {
                        break;
                    }
                }
                Err(_) => {
                    if shared
                        .respond(frame.id, kind.unavailable(), kind, None)
                        .is_err()
                    {
                        break;
                    }
                }
            }
            continue;
        }
        match (shared.role, frame.body) {
            (Role::Core, FrameBody::ProviderNotice(ProviderNotice::Health(health)))
                if frame.id == RequestId(0) =>
            {
                shared.health.send_replace(Some(health));
            }
            (Role::Core, body @ FrameBody::ProviderReply(_))
            | (Role::Provider, body @ FrameBody::CoreReply(_)) => {
                let mut state = shared.state.lock().unwrap();
                if frame.id.0 < 3 || frame.id.0 >= state.next_id {
                    break;
                }
                if let Some(pending) = state.pending.remove(&frame.id) {
                    if pending.status.load(Ordering::Acquire) != WRITING
                        || !pending.kind.accepts(&body)
                    {
                        break;
                    }
                    let _ = pending.reply.send(body);
                }
            }
            _ => break,
        }
    }
    shared.close();
}

async fn write_loop(
    mut writer: impl AsyncWrite + Unpin,
    shared: Arc<Shared>,
    mut application: mpsc::Receiver<Write>,
    mut control: mpsc::Receiver<Write>,
    mut responses: mpsc::Receiver<Write>,
) {
    loop {
        let write = tokio::select! {
            biased;
            _ = shared.stop.cancelled() => break,
            write = control.recv() => write,
            write = responses.recv() => write,
            write = application.recv() => write,
        };
        let Some(write) = write else { break };
        // A blocked frame cannot hold the control lane indefinitely. Closing
        // after the write deadline also avoids resuming a partial frame.
        let operation = async {
            match &write.guarded {
                Some(guarded) => tokio::select! {
                    biased;
                    // Wake promptly when the caller leaves a parked write or flush.
                    _ = guarded.cancelled.cancelled() => {
                        if write.status.as_ref().expect("guarded call has write status")
                            .load(Ordering::Acquire) == WRITING
                        {
                            Err(io::Error::other("Feishu write was cancelled after submission began"))
                        } else {
                            Ok(())
                        }
                    }
                    result = write_guarded(&mut writer, &write, guarded, &shared) => result,
                },
                None => write_bytes(&mut writer, &write).await,
            }
        };
        let result = tokio::select! {
            biased;
            _ = shared.stop.cancelled() => break,
            result = tokio::time::timeout(CONTROL_TIMEOUT, operation) => result,
        };
        if !matches!(result, Ok(Ok(()))) {
            break;
        }
        if let Some(flushed) = write.flushed {
            let _ = flushed.send(());
        }
    }
    shared.close();
}

async fn write_bytes(writer: &mut (impl AsyncWrite + Unpin), write: &Write) -> io::Result<()> {
    if let Some(status) = &write.status {
        if write
            .deadline
            .is_some_and(|deadline| Instant::now() >= deadline)
            || status
                .compare_exchange(QUEUED, WRITING, Ordering::AcqRel, Ordering::Acquire)
                .is_err()
        {
            return Ok(());
        }
    }
    let mut written = 0;
    while written < write.bytes.len() {
        let error = match writer.write(&write.bytes[written..]).await {
            Ok(0) => io::Error::new(
                io::ErrorKind::WriteZero,
                "Feishu IPC write made no progress",
            ),
            Ok(count) => {
                written += count;
                continue;
            }
            Err(error) => error,
        };
        if written == 0 {
            if let Some(status) = &write.status {
                status.store(ABANDONED, Ordering::Release);
            }
        }
        return Err(error);
    }
    writer.flush().await
}

async fn write_guarded(
    writer: &mut (impl AsyncWrite + Unpin),
    write: &Write,
    guarded: &GuardedWrite,
    shared: &Shared,
) -> io::Result<()> {
    let status = write
        .status
        .as_ref()
        .expect("guarded call has write status");
    let mut written = 0;
    while written < write.bytes.len() {
        let outcome = std::future::poll_fn(|cx| {
            let mut outcome = Poll::Ready(None);
            guarded.admission.submit(Box::new(|| {
                let state = shared.state.lock().unwrap();
                if state.closed
                    || guarded.cancelled.is_cancelled()
                    || !state.pending.contains_key(&guarded.request_id)
                    || status.load(Ordering::Acquire) == ABANDONED
                    || write
                        .deadline
                        .is_some_and(|deadline| Instant::now() >= deadline)
                {
                    return;
                }
                let result = Pin::new(&mut *writer).poll_write(cx, &write.bytes[written..]);
                if matches!(result, Poll::Ready(Ok(count)) if count > 0) {
                    status.store(WRITING, Ordering::Release);
                }
                outcome = result.map(Some);
            }));
            outcome
        })
        .await;
        match outcome {
            Some(Ok(count)) if count > 0 => written += count,
            Some(Ok(_)) => return Err(io::ErrorKind::WriteZero.into()),
            Some(Err(error)) => return Err(error),
            None if written == 0 => {
                status.store(ABANDONED, Ordering::Release);
                shared
                    .state
                    .lock()
                    .unwrap()
                    .pending
                    .remove(&guarded.request_id);
                return Ok(());
            }
            None => {
                return Err(io::Error::other(
                    "Feishu write authorization ended after partial submission",
                ));
            }
        }
    }
    std::future::poll_fn(|cx| {
        let mut outcome = Poll::Ready(Err(io::Error::other(
            "Feishu write authorization ended before flush",
        )));
        guarded.admission.submit(Box::new(|| {
            let state = shared.state.lock().unwrap();
            if !state.closed && !guarded.cancelled.is_cancelled() {
                outcome = Pin::new(&mut *writer).poll_flush(cx);
            }
        }));
        outcome
    })
    .await
}

#[cfg(test)]
mod tests;
