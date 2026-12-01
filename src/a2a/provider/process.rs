use std::io;
use std::path::Path;
use std::process::Stdio;
use std::sync::Arc;
use std::time::Duration;

use aleph_protocol::a2a_provider::{
    A2A_PROVIDER_PROTOCOL, Generation, HostFrame, MAX_FRAME_BYTES, OutboundRequest, ProviderFrame,
    RequestId, encode_frame,
};
use aleph_protocol::framing::{HEADER_BYTES, decode_header};
use serde::{Serialize, de::DeserializeOwned};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

use crate::gateway::pty::provider::BASELINE_ENV;
use crate::gateway::pty::provider_install::resolve_a2a_provider;

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;

use super::{Connection, START_TIMEOUT, STOP_TIMEOUT};

const FORCE_REAP_RESERVE: Duration = Duration::from_secs(1);

pub(super) struct Process {
    owned: OwnedChild,
    input: ChildStdin,
    output: ChildStdout,
}

struct OwnedChild {
    child: Child,
    #[cfg(unix)]
    group: Option<i32>,
    #[cfg(windows)]
    job: ManagedJob,
}

impl OwnedChild {
    fn force_stop(&mut self) {
        #[cfg(unix)]
        if let Some(group) = self.group.take() {
            // The child owns its group, including any descendants.
            unsafe { libc::kill(-group, libc::SIGKILL) };
        }
        #[cfg(windows)]
        let _ = self.job.terminate();
        let _ = self.child.start_kill();
    }
}

impl Drop for OwnedChild {
    fn drop(&mut self) {
        self.force_stop();
    }
}

pub(super) async fn start(
    server_exe: &Path,
    generation: Generation,
    closing: &CancellationToken,
) -> io::Result<Process> {
    let deadline = tokio::time::Instant::now() + START_TIMEOUT;
    let server_exe = server_exe.to_owned();
    let resolve = tokio::task::spawn_blocking(move || resolve_a2a_provider(&server_exe));
    let installation = tokio::select! {
        _ = closing.cancelled() => return Err(io::Error::other("A2A provider start cancelled")),
        result = tokio::time::timeout_at(deadline, resolve) => result,
    }
    .map_err(io::Error::other)?
    .map_err(io::Error::other)?
    .map_err(io::Error::other)?;
    let mut command = Command::new(&installation.executable);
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
        .kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    let job = ManagedJob::new()?;
    installation.revalidate().map_err(io::Error::other)?;
    if closing.is_cancelled() {
        return Err(io::Error::other("A2A provider start cancelled"));
    }
    let child = command.spawn()?;
    let mut owned = OwnedChild {
        #[cfg(unix)]
        group: child.id().and_then(|id| i32::try_from(id).ok()),
        child,
        #[cfg(windows)]
        job,
    };
    let established = async {
        #[cfg(windows)]
        owned.job.assign(
            owned
                .child
                .raw_handle()
                .ok_or_else(|| io::Error::other("A2A provider has no process handle"))?,
        )?;
        let mut input = owned
            .child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("A2A provider stdin unavailable"))?;
        let mut output = owned
            .child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("A2A provider stdout unavailable"))?;
        let nonce: [u8; 16] = rand::random();
        write_frame(
            &mut input,
            &HostFrame::Hello {
                protocol: A2A_PROVIDER_PROTOCOL,
                generation,
                nonce,
            },
        )
        .await?;
        match read_frame(&mut output).await? {
            ProviderFrame::Hello {
                protocol,
                generation: echoed,
                nonce: echoed_nonce,
                release_revision,
            } if protocol == A2A_PROVIDER_PROTOCOL
                && echoed == generation
                && echoed_nonce == nonce
                && release_revision == installation.revision =>
            {
                Ok((input, output))
            }
            _ => Err(io::Error::other(
                "A2A provider hello does not match the installed release",
            )),
        }
    };
    let result = tokio::select! {
        _ = closing.cancelled() => Err(io::Error::other("A2A provider start cancelled")),
        result = tokio::time::timeout_at(deadline, established) => result.map_err(io::Error::other).and_then(|result| result),
    };
    match result {
        Ok((input, output)) => Ok(Process {
            owned,
            input,
            output,
        }),
        Err(error) => {
            owned.force_stop();
            let _ = owned.child.wait().await;
            Err(error)
        }
    }
}

impl Process {
    pub(super) async fn run(
        self,
        connection: Arc<Connection>,
        commands: mpsc::Receiver<(RequestId, OutboundRequest)>,
    ) {
        let Self {
            mut owned,
            input,
            output,
        } = self;
        {
            let drive = async {
                tokio::select! {
                    biased;
                    result = read_events(output, &connection) => result,
                    result = write_requests(input, &connection, commands) => result,
                }
            };
            tokio::pin!(drive);
            let result = tokio::select! {
                result = &mut drive => Some(result),
                _ = connection.stopped.cancelled() => {
                    tokio::time::timeout(STOP_TIMEOUT - FORCE_REAP_RESERVE, &mut drive).await.ok()
                }
            };
            if let Some(Err(error)) = result {
                tracing::debug!(%error, "A2A outbound pipe closed");
            }
        }
        connection.fail_all();
        owned.force_stop();
        let _ = owned.child.wait().await;
    }
}

async fn read_events(mut output: ChildStdout, connection: &Connection) -> io::Result<()> {
    loop {
        match read_frame(&mut output).await? {
            ProviderFrame::Event {
                generation,
                request_id,
                event,
            } if generation == connection.generation => {
                connection.on_event(request_id, event);
            }
            _ => {
                return Err(io::Error::other(
                    "unexpected A2A outbound generation or frame",
                ));
            }
        }
    }
}

async fn write_requests(
    mut input: ChildStdin,
    connection: &Connection,
    mut commands: mpsc::Receiver<(RequestId, OutboundRequest)>,
) -> io::Result<()> {
    let generation = connection.generation;
    loop {
        if connection.stopped.is_cancelled() {
            write_frame(&mut input, &HostFrame::Shutdown { generation }).await?;
            input.shutdown().await?;
            return std::future::pending().await;
        }
        if let Some(control) = connection.next_control() {
            write_frame(&mut input, &control).await?;
            continue;
        }
        tokio::select! {
            biased;
            _ = connection.stopped.cancelled() => {},
            _ = connection.controls.notified() => {},
            Some((id, request)) = commands.recv() => {
                let frame = HostFrame::Request { generation, request_id: id, request: Box::new(request) };
                let bytes = match frame_bytes(&frame) {
                    Ok(bytes) => bytes,
                    Err(error) => {
                        connection.complete(id, Err(super::not_sent("invalid_request_frame", error.to_string())));
                        continue;
                    }
                };
                if connection.start_write(id) {
                    input.write_all(&bytes).await?;
                    input.flush().await?;
                }
            }
        }
    }
}

fn frame_bytes(frame: &impl Serialize) -> io::Result<Vec<u8>> {
    encode_frame(frame).map_err(|_| io::Error::other("invalid or oversized A2A frame"))
}

async fn write_frame(
    output: &mut (impl AsyncWrite + Unpin),
    frame: &impl Serialize,
) -> io::Result<()> {
    output.write_all(&frame_bytes(frame)?).await?;
    output.flush().await
}

async fn read_frame<T: DeserializeOwned>(input: &mut (impl AsyncRead + Unpin)) -> io::Result<T> {
    let mut header = [0; HEADER_BYTES];
    input.read_exact(&mut header).await?;
    let len = decode_header(header, MAX_FRAME_BYTES)
        .map_err(|_| io::Error::other("invalid A2A frame length"))?;
    let mut payload = vec![0; len as usize];
    input.read_exact(&mut payload).await?;
    serde_json::from_slice(&payload).map_err(|_| io::Error::other("invalid A2A frame body"))
}
