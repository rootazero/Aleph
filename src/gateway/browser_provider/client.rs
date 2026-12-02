use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use aleph_browser_provider_ipc::{
    read_frame, write_frame, BulkMessage, ControlEvent, ControlMessage, DispatchDisposition, Reply,
    Request, RequestEnvelope, BULK_FRAME_LIMIT, CONTROL_FRAME_LIMIT, MAX_IN_FLIGHT,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{broadcast, mpsc, oneshot, watch};

use super::artifact::Artifacts;
use super::{BrowserProviderError, EventSink};

const RESPONSE_TIMEOUT: Duration = Duration::from_secs(120);
const BULK_QUEUE: usize = 4;

pub(super) struct Client {
    generation: u64,
    control_out: mpsc::Sender<RequestEnvelope>,
    bulk_out: mpsc::Sender<BulkMessage>,
    control_events: broadcast::Sender<ControlEvent>,
    bulk_events: broadcast::Sender<BulkMessage>,
    closed: watch::Sender<bool>,
    pending: Mutex<Pending>,
    pub(super) artifacts: Mutex<Artifacts>,
}

#[derive(Default)]
struct Pending {
    next_id: u64,
    replies: HashMap<u64, oneshot::Sender<Reply>>,
    provider_demand: bool,
}

pub(super) struct Response {
    client: Arc<Client>,
    id: u64,
    reply: oneshot::Receiver<Reply>,
    settled: bool,
}

impl Client {
    pub(super) fn start(
        generation: u64,
        initial_demand: bool,
        mut input: impl AsyncWrite + Unpin + Send + 'static,
        mut output: impl AsyncRead + Unpin + Send + 'static,
        bulk: TcpStream,
        event_sink: Arc<OnceLock<EventSink>>,
    ) -> Arc<Self> {
        let (control_out, mut control_rx) = mpsc::channel(MAX_IN_FLIGHT);
        let (bulk_out, mut bulk_rx) = mpsc::channel(BULK_QUEUE);
        let client = Arc::new(Self {
            generation,
            control_out,
            bulk_out,
            control_events: broadcast::channel(64).0,
            bulk_events: broadcast::channel(BULK_QUEUE).0,
            closed: watch::channel(false).0,
            pending: Mutex::new(Pending {
                provider_demand: initial_demand,
                ..Pending::default()
            }),
            artifacts: Mutex::new(Artifacts::default()),
        });
        let (mut bulk_reader, mut bulk_writer) = bulk.into_split();
        client.spawn(async move {
            while let Some(request) = control_rx.recv().await {
                write_frame(&mut input, &request, CONTROL_FRAME_LIMIT).await?;
            }
            Ok(())
        });
        let reader = client.clone();
        client.spawn(async move {
            let mut sequence = 0u64;
            while let Some(message) = read_frame(&mut output, CONTROL_FRAME_LIMIT).await? {
                match message {
                    ControlMessage::Reply { reply } if reply.generation == generation => {
                        let mut pending = reader.pending.lock().unwrap_or_else(|e| e.into_inner());
                        if reply.id == 0 || reply.id > pending.next_id {
                            return Err(std::io::Error::other("unissued browser request ID"));
                        }
                        if let Some(waiter) = pending.replies.remove(&reply.id) {
                            let _ = waiter.send(reply.reply);
                        }
                    }
                    ControlMessage::Event { event }
                        if event.generation == generation
                            && sequence.checked_add(1) == Some(event.seq.get()) =>
                    {
                        sequence = event.seq.get();
                        if let Some(sink) = event_sink.get() {
                            sink(&event);
                        }
                        let _ = reader.control_events.send(event);
                    }
                    ControlMessage::Demand {
                        generation: current,
                        active,
                    } if current == generation => {
                        let mut pending = reader.pending.lock().unwrap_or_else(|e| e.into_inner());
                        pending.provider_demand = active;
                    }
                    _ => {
                        return Err(std::io::Error::other(
                            "invalid browser control sequence or generation",
                        ))
                    }
                }
            }
            Ok(())
        });
        let reader = client.clone();
        client.spawn(async move {
            while let Some(message) = read_frame(&mut bulk_reader, BULK_FRAME_LIMIT).await? {
                if bulk_generation(&message) != generation {
                    return Err(std::io::Error::other("invalid browser bulk generation"));
                }
                match message {
                    BulkMessage::Artifact { chunk, .. } => reader.receive_artifact(chunk).await?,
                    frame => {
                        let _ = reader.bulk_events.send(frame);
                    }
                }
            }
            Ok(())
        });
        client.spawn(async move {
            while let Some(message) = bulk_rx.recv().await {
                write_frame(&mut bulk_writer, &message, BULK_FRAME_LIMIT).await?;
            }
            Ok(())
        });
        client
    }

    fn spawn(self: &Arc<Self>, lane: impl Future<Output = std::io::Result<()>> + Send + 'static) {
        let client = self.clone();
        tokio::spawn(async move {
            tokio::select! {
                result = lane => {
                    if let Err(error) = result {
                        tracing::debug!(generation = client.generation, %error, "browser IPC lane closed");
                    }
                    client.close();
                }
                _ = client.wait_closed() => {}
            }
        });
    }

    pub(super) fn submit(
        self: &Arc<Self>,
        request: Request,
    ) -> Result<Response, BrowserProviderError> {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        if *self.closed.borrow() {
            return Err(BrowserProviderError::StaleLease);
        }
        let administrative = matches!(request, Request::Shutdown | Request::ApplyConfig { .. });
        if pending.replies.len() >= MAX_IN_FLIGHT - usize::from(!administrative) {
            return Err(BrowserProviderError::Busy);
        }
        let id = pending
            .next_id
            .checked_add(1)
            .ok_or(BrowserProviderError::Busy)?;
        let generation = self.generation;
        let (sender, reply) = oneshot::channel();
        self.control_out
            .try_send(RequestEnvelope {
                generation,
                id,
                request,
            })
            .map_err(|_| BrowserProviderError::Busy)?;
        pending.next_id = id;
        pending.replies.insert(id, sender);
        Ok(Response {
            client: self.clone(),
            id,
            reply,
            settled: false,
        })
    }

    pub(super) fn send_bulk(&self, message: BulkMessage) -> Result<(), BrowserProviderError> {
        if *self.closed.borrow() || bulk_generation(&message) != self.generation {
            return Err(BrowserProviderError::StaleLease);
        }
        self.bulk_out
            .try_send(message)
            .map_err(|_| BrowserProviderError::Busy)
    }

    pub(super) async fn reserve_bulk(
        &self,
    ) -> Result<mpsc::Permit<'_, BulkMessage>, BrowserProviderError> {
        tokio::select! {
            biased;
            _ = self.wait_closed() => Err(BrowserProviderError::OutcomeUnknown),
            result = self.bulk_out.reserve() => result.map_err(|_| BrowserProviderError::OutcomeUnknown),
        }
    }

    pub(super) fn subscribe_control(&self) -> broadcast::Receiver<ControlEvent> {
        self.control_events.subscribe()
    }

    pub(super) fn subscribe_bulk(&self) -> broadcast::Receiver<BulkMessage> {
        self.bulk_events.subscribe()
    }

    pub(super) fn when_idle<T>(&self, commit: impl FnOnce() -> T) -> Option<T> {
        let pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        (pending.replies.is_empty() && !pending.provider_demand).then(commit)
    }

    pub(super) fn is_closed(&self) -> bool {
        *self.closed.borrow()
    }

    pub(super) fn close(&self) {
        let mut pending = self.pending.lock().unwrap_or_else(|e| e.into_inner());
        self.closed.send_replace(true);
        pending.replies.clear();
    }

    pub(super) async fn wait_closed(&self) {
        let _ = self.closed.subscribe().wait_for(|closed| *closed).await;
    }
}

impl Response {
    pub(super) async fn wait(mut self) -> Result<Reply, BrowserProviderError> {
        match tokio::time::timeout(RESPONSE_TIMEOUT, &mut self.reply).await {
            Ok(Ok(reply)) => {
                self.settled = true;
                match reply {
                    Reply::Failed {
                        disposition: DispatchDisposition::OutcomeUnknown,
                        ..
                    } => Err(BrowserProviderError::OutcomeUnknown),
                    other => Ok(other),
                }
            }
            _ => Err(BrowserProviderError::OutcomeUnknown),
        }
    }
}

impl Drop for Response {
    fn drop(&mut self) {
        if self.settled {
            return;
        }
        let mut pending = self
            .client
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if !pending.replies.contains_key(&self.id) {
            return;
        }
        if let Some(id) = pending.next_id.checked_add(1) {
            let cancel = RequestEnvelope {
                generation: self.client.generation,
                id,
                request: Request::Cancel {
                    request_id: self.id,
                },
            };
            if self.client.control_out.try_send(cancel).is_ok() {
                pending.next_id = id;
                return;
            }
        }
        drop(pending);
        self.client.close();
    }
}

fn bulk_generation(message: &BulkMessage) -> u64 {
    match message {
        BulkMessage::Artifact { generation, .. } => *generation,
        BulkMessage::Frame { frame } => frame.attachment.generation,
    }
}
