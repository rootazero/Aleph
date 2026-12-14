use std::io;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aleph_webhook_provider_ipc::{
    encode_frame, read_frame, ReplyEnvelope, RequestEnvelope, WebhookFailure, WebhookReply,
    WebhookRequest, PROTOCOL_VERSION,
};
use tokio::process::{Child, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{timeout, Instant};
use tokio_util::sync::CancellationToken;

use crate::event::global_bus::{current_delivery, LiveDelivery};
use crate::gateway::channel::{ChannelError, ChannelResult};
use crate::gateway::interfaces::queued_write::write_frame;
#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
use crate::gateway::pty::provider_install::{resolve_webhook_provider, InstalledTerminalProvider};

const REQUEST_LIMIT: usize = 32;
const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
const DELIVERY_TIMEOUT: Duration = Duration::from_secs(15);
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

type Reply = ChannelResult<WebhookReply>;

struct Request {
    body: WebhookRequest,
    delivery: Option<LiveDelivery>,
    response: oneshot::Sender<Reply>,
    deadline: Instant,
}

#[derive(Clone)]
pub(super) struct Connection {
    requests: mpsc::Sender<Request>,
    exited: watch::Receiver<bool>,
}

impl Connection {
    pub(super) async fn request(&self, body: WebhookRequest) -> Reply {
        let (response, result) = oneshot::channel();
        let sending = matches!(body, WebhookRequest::Send { .. });
        self.requests
            .try_send(Request {
                delivery: if sending { current_delivery() } else { None },
                body,
                response,
                deadline: Instant::now()
                    + if sending {
                        DELIVERY_TIMEOUT
                    } else {
                        CONTROL_TIMEOUT
                    },
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => {
                    ChannelError::Busy("Webhook provider queue is full".into())
                }
                mpsc::error::TrySendError::Closed(_) => disconnected(),
            })?;
        result
            .await
            .unwrap_or_else(|_| Err(connection_lost(sending)))
    }

    pub(super) fn exited(&self) -> watch::Receiver<bool> {
        self.exited.clone()
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct WebhookArtifact {
    pub(crate) revision: String,
    pub(crate) digest: [u8; 32],
}

pub(super) struct Process {
    pub(super) artifact: WebhookArtifact,
    pub(super) connection: Connection,
    driver: Option<JoinHandle<io::Result<()>>>,
    cancel: CancellationToken,
    cleanup_error: Option<String>,
}

impl Process {
    pub(super) async fn spawn(artifact: InstalledTerminalProvider) -> ChannelResult<Self> {
        let generation = NEXT_GENERATION
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |value| {
                value.checked_add(1)
            })
            .map_err(|_| {
                ChannelError::Internal("Webhook connection generation exhausted".into())
            })?;
        let mut command = Command::new(&artifact.executable);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        let launch_error = |error: io::Error| {
            ChannelError::Internal(format!("could not launch Webhook process: {error}"))
        };
        #[cfg(windows)]
        let job = ManagedJob::new().map_err(launch_error)?;
        artifact
            .revalidate()
            .map_err(|error| launch_error(io::Error::other(error)))?;
        #[allow(unused_mut)]
        let mut child = command.spawn().map_err(launch_error)?;
        let identity = WebhookArtifact {
            revision: artifact.revision.clone(),
            digest: artifact.digest,
        };
        drop(artifact);
        #[cfg(windows)]
        if let Err(error) = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("Webhook child is missing its process handle"))
            .and_then(|handle| job.assign(handle))
        {
            reap(&mut child, false).await.map_err(launch_error)?;
            return Err(launch_error(error));
        }
        let (requests, incoming) = mpsc::channel(REQUEST_LIMIT);
        let (exited, exit) = watch::channel(false);
        let cancel = CancellationToken::new();
        let mut process = Self {
            artifact: identity,
            connection: Connection {
                requests,
                exited: exit,
            },
            driver: Some(tokio::spawn(drive(
                child,
                #[cfg(windows)]
                job,
                generation,
                incoming,
                exited,
                cancel.clone(),
            ))),
            cancel,
            cleanup_error: None,
        };
        if let Err(error) = process.preflight().await {
            process.stop().await?;
            return Err(error);
        }
        Ok(process)
    }

    async fn preflight(&self) -> ChannelResult<()> {
        match self.connection.request(WebhookRequest::Preflight).await? {
            WebhookReply::Prepared => Ok(()),
            _ => Err(ChannelError::Internal(
                "Invalid Webhook preflight reply".into(),
            )),
        }
    }

    pub(super) async fn stop(&mut self) -> ChannelResult<()> {
        if let Some(driver) = self.driver.as_mut() {
            if !*self.connection.exited.borrow() {
                // The driver owns exit observation. An acknowledgement alone
                // cannot establish that the process was reaped.
                if !matches!(
                    self.connection.request(WebhookRequest::Shutdown).await,
                    Ok(WebhookReply::Stopped)
                ) {
                    self.cancel.cancel();
                }
            }
            self.cleanup_error = match driver.await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(error.to_string()),
                Err(error) => Some(error.to_string()),
            };
            self.driver = None;
        }
        self.cleanup_error.as_ref().map_or(Ok(()), |error| {
            Err(ChannelError::Internal(format!(
                "could not verify Webhook process exit: {error}"
            )))
        })
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}

pub(super) async fn resolve_artifact(
    revision: Option<String>,
) -> ChannelResult<InstalledTerminalProvider> {
    tokio::task::spawn_blocking(move || {
        let server =
            std::env::current_exe().map_err(|error| ChannelError::Internal(error.to_string()))?;
        resolve_webhook_provider(&server, revision.as_deref())
            .map_err(|error| ChannelError::ConfigError(error.to_string()))
    })
    .await
    .map_err(|error| ChannelError::Internal(error.to_string()))?
}

async fn drive(
    mut child: Child,
    #[cfg(windows)] job: ManagedJob,
    generation: u64,
    mut incoming: mpsc::Receiver<Request>,
    exited: watch::Sender<bool>,
    cancel: CancellationToken,
) -> io::Result<()> {
    let mut output = child
        .stdin
        .take()
        .ok_or_else(|| io::Error::other("missing Webhook stdin"))?;
    let mut input = child
        .stdout
        .take()
        .ok_or_else(|| io::Error::other("missing Webhook stdout"))?;
    let mut request_id = 1;
    let orderly = loop {
        let request = tokio::select! {
            biased;
            _ = cancel.cancelled() => break false,
            _ = child.wait() => break false,
            request = incoming.recv() => match request {
                Some(request) => request,
                None => break false,
            },
        };
        let Request {
            body,
            delivery,
            mut response,
            deadline,
        } = request;
        if deadline <= Instant::now() {
            let _ = response.send(Err(ChannelError::Busy(
                "Webhook request expired before dispatch".into(),
            )));
            continue;
        }
        let sending = matches!(body, WebhookRequest::Send { .. });
        let shutdown = matches!(body, WebhookRequest::Shutdown);
        let frame = RequestEnvelope {
            version: PROTOCOL_VERSION,
            request_id,
            generation,
            request: body,
        };
        let bytes = match frame
            .validate(generation, request_id)
            .and_then(|()| encode_frame(&frame))
        {
            Ok(bytes) => bytes,
            Err(_) => {
                let _ = response.send(Err(ChannelError::SendFailed(
                    "Webhook request exceeds protocol limits".into(),
                )));
                continue;
            }
        };
        let exchange = async {
            if !write_frame(delivery, &mut response, &bytes, &mut output).await? {
                return Ok(None);
            }
            // A submitted request owns its reply even if the caller has gone away.
            read_reply(&mut input, &frame).await.map(Some)
        };
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = response.send(Err(connection_lost(sending)));
                break false;
            }
            reply = tokio::time::timeout_at(deadline, exchange) => reply,
        };
        let reply = match reply {
            Ok(Ok(Some(reply))) => reply,
            Ok(Ok(None)) => {
                let _ = response.send(Err(ChannelError::SendFailed(
                    "Webhook delivery expired before submission".into(),
                )));
                continue;
            }
            _ => {
                let _ = response.send(Err(connection_lost(sending)));
                break false;
            }
        };
        let _ = response.send(map_reply(reply));
        if shutdown {
            break true;
        }
        let Some(next) = request_id.checked_add(1) else {
            break false;
        };
        request_id = next;
    };
    // Closing and settling the queue precedes waiting for the process. Bound
    // retirement waits for admitted requests before asking the adapter to stop.
    incoming.close();
    while let Ok(request) = incoming.try_recv() {
        let _ = request.response.send(Err(disconnected()));
    }
    exited.send_replace(true);
    drop((input, output));
    reap(&mut child, orderly).await?;
    #[cfg(windows)]
    if job.active_processes()? != 0 {
        job.terminate()?;
        timeout(CONTROL_TIMEOUT, async {
            while job.active_processes()? != 0 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, io::Error>(())
        })
        .await??;
    }
    Ok(())
}

async fn reap(child: &mut Child, orderly: bool) -> io::Result<()> {
    if orderly {
        if let Ok(result) = timeout(CONTROL_TIMEOUT, child.wait()).await {
            return result.map(|_| ());
        }
    }
    if child.try_wait()?.is_none() {
        child.start_kill()?;
        timeout(CONTROL_TIMEOUT, child.wait()).await??;
    }
    Ok(())
}

async fn read_reply(
    input: &mut ChildStdout,
    request: &RequestEnvelope,
) -> io::Result<WebhookReply> {
    let reply: ReplyEnvelope = read_frame(input).await?;
    reply.validate(request.generation, request.request_id)?;
    let matches_request = matches!(
        (&request.request, &reply.reply),
        (WebhookRequest::Preflight, WebhookReply::Prepared)
            | (WebhookRequest::Activate { .. }, WebhookReply::Ready)
            | (
                WebhookRequest::ParseInbound { .. },
                WebhookReply::Parsed { .. }
            )
            | (WebhookRequest::Send { .. }, WebhookReply::Delivery { .. })
            | (WebhookRequest::Shutdown, WebhookReply::Stopped)
            | (_, WebhookReply::Error { .. })
    );
    if !matches_request
        || matches!(
            reply.reply,
            WebhookReply::Error {
                failure: WebhookFailure::Protocol,
                ..
            }
        )
    {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "unexpected Webhook reply",
        ));
    }
    Ok(reply.reply)
}

fn map_reply(reply: WebhookReply) -> Reply {
    match reply {
        WebhookReply::Error { failure, message } => Err(match failure {
            WebhookFailure::InvalidPayload => ChannelError::ReceiveFailed(message),
            WebhookFailure::DefinitelyNotSent => ChannelError::SendFailed(message),
            WebhookFailure::RateLimited { retry_after_ms } => ChannelError::RateLimited {
                retry_after_secs: retry_after_ms.div_ceil(1000),
            },
            WebhookFailure::DeliveryIndeterminate => ChannelError::DeliveryIndeterminate,
            WebhookFailure::Protocol => ChannelError::Internal("Webhook protocol mismatch".into()),
        }),
        reply => Ok(reply),
    }
}

fn connection_lost(sending: bool) -> ChannelError {
    if sending {
        ChannelError::DeliveryIndeterminate
    } else {
        disconnected()
    }
}

fn disconnected() -> ChannelError {
    ChannelError::NotConnected("Webhook provider is disconnected".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::event::global_bus::DeliveryGuard;
    use crate::gateway::channel::OutboundMessage;
    use std::future::Future;
    use std::sync::{atomic::AtomicBool, Arc};

    struct Source(AtomicBool);

    impl DeliveryGuard for Source {
        fn submit(&self, write: Box<dyn FnOnce() + '_>) {
            if self.0.load(Ordering::SeqCst) {
                write();
            }
        }
    }

    #[tokio::test]
    async fn shell_queue_webhook_consumes_late_reply_after_cancellation() {
        exercise_child(false).await;
    }

    #[tokio::test]
    async fn shell_queue_webhook_retires_blocked_pipe_before_next_frame() {
        exercise_child(true).await;
    }

    async fn exercise_child(blocked: bool) {
        use std::os::fd::OwnedFd;
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let (mut signal, peer) = tokio::net::UnixStream::pair().unwrap();
        let peer = peer.into_std().unwrap();
        peer.set_nonblocking(false).unwrap();
        // A private socket on fd 2 synchronizes with the child without sleeps.
        let child = Command::new("python3")
            .args([
                "-I",
                "-B",
                "-c",
                r#"import json, os, struct, sys
stream = sys.stdin.buffer
def receive():
    size, = struct.unpack('>I', stream.read(4))
    if sys.argv[1] == 'blocked':
        os.write(2, b'B')
        os.read(2, 1)
        sys.exit(1)
    return json.loads(stream.read(size))
def respond(frame, reply):
    frame.pop('request')
    data = json.dumps(dict(frame, reply=reply)).encode()
    sys.stdout.buffer.write(struct.pack('>I', len(data)) + data)
    sys.stdout.buffer.flush()
first = receive()
assert first['request_id'] == 1 and first['request']['kind'] == 'send'
os.write(2, b'S')
assert os.read(2, 1) == b'R'
respond(first, {'kind':'error', 'failure':{'kind':'definitely_not_sent'}, 'message':'first'})
second = receive()
assert second['request_id'] == 2 and second['request']['kind'] == 'shutdown'
respond(second, {'kind':'stopped'})"#,
                if blocked { "blocked" } else { "late" },
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(OwnedFd::from(peer)))
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let source = Arc::new(Source(AtomicBool::new(true)));
        let (requests, incoming) = mpsc::channel(2);
        let (exited, state) = watch::channel(false);
        let enqueue = |body, delivery| {
            let (response, reply) = oneshot::channel();
            requests
                .try_send(Request {
                    body,
                    delivery,
                    response,
                    deadline: Instant::now() + DELIVERY_TIMEOUT,
                })
                .unwrap();
            reply
        };
        let text = if blocked {
            "x".repeat(2 * 1024 * 1024)
        } else {
            "probe".into()
        };
        let first = enqueue(
            WebhookRequest::Send {
                message: Box::new(OutboundMessage::text("room", text)),
            },
            Some(LiveDelivery::new(source.clone())),
        );
        let next = enqueue(WebhookRequest::Shutdown, None);
        let worker = tokio::spawn(drive(child, 1, incoming, exited, CancellationToken::new()));
        let marker = timeout(CONTROL_TIMEOUT, signal.read_u8())
            .await
            .unwrap()
            .unwrap();
        if blocked {
            assert_eq!(marker, b'B');
            source.0.store(false, Ordering::SeqCst);
            assert!(matches!(
                timeout(CONTROL_TIMEOUT, first).await.unwrap().unwrap(),
                Err(ChannelError::DeliveryIndeterminate)
            ));
            assert!(matches!(
                next.await.unwrap(),
                Err(ChannelError::NotConnected(_))
            ));
        } else {
            assert_eq!(marker, b'S');
            drop(first);
            signal.write_all(b"R").await.unwrap();
            assert!(matches!(next.await.unwrap(), Ok(WebhookReply::Stopped)));
        }
        worker.await.unwrap().unwrap();
        assert!(*state.borrow());
    }

    #[tokio::test]
    async fn shell_queue_revocation_skips_webhook_send_before_child_dispatch() {
        let source = Arc::new(Source(AtomicBool::new(true)));
        let delivery = LiveDelivery::new(source.clone());
        let (requests, incoming) = mpsc::channel(2);
        let (exited, exit) = watch::channel(false);
        let connection = Connection {
            requests,
            exited: exit,
        };
        let request = WebhookRequest::Send {
            message: Box::new(OutboundMessage::text("room", "local probe")),
        };
        // Keep the caller alive so cancellation cannot hide a missing source check.
        let mut pending = std::pin::pin!(delivery.run(connection.request(request)));
        std::future::poll_fn(|cx| {
            assert!(pending.as_mut().poll(cx).is_pending());
            std::task::Poll::Ready(())
        })
        .await;
        assert_eq!(incoming.len(), 1);
        source.0.store(false, Ordering::SeqCst);
        let child = Command::new("python3")
            .args([
                "-I",
                "-B",
                "-c",
                r#"import json, struct, sys
stream = sys.stdin.buffer
size, = struct.unpack('>I', stream.read(4))
frame = json.loads(stream.read(size))
if frame.pop('request') != {'kind': 'shutdown'} or frame['request_id'] != 1:
    sys.exit(1)
frame['reply'] = {'kind': 'stopped'}
reply = json.dumps(frame).encode()
sys.stdout.buffer.write(struct.pack('>I', len(reply)) + reply)"#,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let worker = tokio::spawn(drive(child, 1, incoming, exited, CancellationToken::new()));
        let reply = connection.request(WebhookRequest::Shutdown).await;
        worker.await.unwrap().unwrap();
        assert!(matches!(reply, Ok(WebhookReply::Stopped)));
    }
}
