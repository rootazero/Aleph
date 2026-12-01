use std::io;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use aleph_webhook_provider_ipc::{
    encode_frame, read_frame, ReplyEnvelope, RequestEnvelope, WebhookFailure, WebhookReply,
    WebhookRequest, PROTOCOL_VERSION,
};
use tokio::io::AsyncWriteExt;
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::{Instant, timeout};
use tokio_util::sync::CancellationToken;

use crate::gateway::channel::{ChannelError, ChannelResult};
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
            response,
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
        let reply = tokio::select! {
            biased;
            _ = cancel.cancelled() => {
                let _ = response.send(Err(connection_lost(sending)));
                break false;
            }
            reply = tokio::time::timeout_at(deadline, exchange(&mut output, &mut input, &frame, &bytes)) => reply,
        };
        let reply = match reply {
            Ok(Ok(reply)) => reply,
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

async fn exchange(
    output: &mut ChildStdin,
    input: &mut ChildStdout,
    request: &RequestEnvelope,
    bytes: &[u8],
) -> io::Result<WebhookReply> {
    output.write_all(bytes).await?;
    output.flush().await?;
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
