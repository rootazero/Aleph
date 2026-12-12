//! Fixed Git jobs use the existing provider connection and terminal accounting.
use super::super::SandboxProvider;
use super::*;
use crate::builtin_tools::bash_interaction::Exchange;
use crate::sandbox::{
    shell_lifecycle::ShellEffectDenied as Denied, ExecutionPolicy, ShellWorkspace,
};
use aleph_sandbox_provider_ipc::{
    git_workspace::WorkspaceIdentity, packet, DialogueFrame, StreamChunk,
};
use std::pin::Pin;
use std::task::{Context, Poll, Waker};
use tokio::io::AsyncWrite;

pub struct GitLaunch {
    provider: Arc<SandboxProvider>,
    connection: Arc<Connection>,
    policy: ExecutionPolicy,
    deadline: Instant,
}

pub(crate) struct GitJob {
    provider: Arc<SandboxProvider>,
    job: Job,
    sequence: u64,
}

fn submit(wire: &mut (impl AsyncWrite + Unpin), bytes: &[u8]) -> Result<(), Denied> {
    let mut cx = Context::from_waker(Waker::noop());
    match Pin::new(wire).poll_write(&mut cx, bytes) {
        Poll::Ready(Ok(n)) if n == bytes.len() => Ok(()),
        Poll::Pending => Err(Denied::Backpressure),
        _ => Err(Denied::ReaderGone),
    }
}

impl Connection {
    fn submit_packet(&self, wire: &mut Wire, bytes: &[u8]) -> Result<(), Denied> {
        if self.closed.is_cancelled() {
            return Err(Denied::Stale);
        }
        let result = submit(&mut wire.stdin, bytes);
        if result == Err(Denied::ReaderGone) {
            // The next packet must never follow an uncertain or partial frame.
            self.closed.cancel();
        }
        result
    }
}

impl GitLaunch {
    pub(in crate::sandbox::provider) fn prepare(
        provider: Arc<SandboxProvider>,
        policy: ExecutionPolicy,
        timeout: Duration,
    ) -> Result<Self, SandboxError> {
        let connection = provider.connection()?;
        if policy.provider_generation != Some(connection.generation)
            || !aleph_sandbox_provider_ipc::execution_modes()
                .contains(&ExecutionMode::GitObjectType)
        {
            return Err(execution_error("fixed Git provider unavailable"));
        }
        Ok(Self {
            provider,
            connection,
            policy,
            deadline: Instant::now()
                .checked_add(timeout)
                .ok_or_else(|| execution_error("Git timeout out of range"))?,
        })
    }

    pub(crate) fn start(self, workspace: &ShellWorkspace, hex_len: u8) -> Result<GitJob, Denied> {
        let c = &self.connection;
        let identity =
            WorkspaceIdentity::from_file(workspace.directory()).map_err(|_| Denied::Stale)?;
        identity
            .verify(workspace.directory(), workspace.path())
            .map_err(|_| Denied::Stale)?;
        if let Some(paths) = self.policy.dispatch_paths.as_ref() {
            paths.revalidate().map_err(|_| Denied::Stale)?;
        }
        let capacity = c
            .capacity
            .clone()
            .try_acquire_owned()
            .map_err(|_| Denied::Busy)?;
        let mut sequence = c.sequence.try_lock().map_err(|_| Denied::Busy)?;
        let mut wire = c
            .writer
            .as_ref()
            .ok_or(Denied::NotWritable)?
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        if wire.launched != *sequence {
            return Err(Denied::Busy);
        }
        let mut jobs = c.jobs.try_lock().map_err(|_| Denied::Busy)?;
        let owner = self
            .provider
            .owner
            .state
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        self.provider.admitted(&owner).map_err(|_| Denied::Stale)?;
        self.provider
            .handle()
            .acquire_call(c.generation)
            .map_err(|_| Denied::Stale)?;
        let id = ExecutionId {
            generation: c.generation,
            sequence: sequence.checked_add(1).ok_or(Denied::Expired)?,
        };
        let timeout = self.deadline.saturating_duration_since(Instant::now());
        if timeout.is_zero() {
            return Err(Denied::Expired);
        }
        let bytes = packet(&SandboxRequest::ExecuteGitObjectType {
            id,
            root: workspace.path().to_owned(),
            identity,
            object_id_hex_len: hex_len,
            timeout,
            expires_at: std::time::SystemTime::now()
                .checked_add(timeout)
                .ok_or(Denied::Expired)?,
            max_output_bytes: 65536,
        })
        .map_err(|_| Denied::TooLarge)?;
        let (events, rx) = mpsc::channel(8);
        #[cfg(target_os = "linux")]
        c.descriptors
            .send(
                aleph_sandbox_provider_ipc::workspace_fd::RecordKind::Workspace,
                id,
                workspace.directory(),
            )
            .map_err(|_| Denied::ReaderGone)?;
        if let Err(reason) = c.submit_packet(&mut wire, &bytes) {
            #[cfg(target_os = "linux")]
            c.closed.cancel(); // The descriptor stream already advanced.
            return Err(reason);
        }
        *sequence = id.sequence;
        wire.launched = id.sequence;
        jobs.insert(
            id,
            JobRoute {
                events,
                mode: ExecutionMode::GitObjectType,
                eof: [false; 2],
                managed_reaped: false,
                _capacity: capacity,
            },
        );
        Ok(GitJob {
            provider: self.provider.clone(),
            job: Job {
                id,
                events: rx,
                connection: c.clone(),
                pending_ack: None,
                finished: false,
            },
            sequence: 0,
        })
    }
}

impl GitJob {
    pub(crate) fn send(&mut self, bytes: Option<Vec<u8>>) -> Result<(), Denied> {
        let id = self.job.id;
        let sequence = self.sequence.checked_add(1).ok_or(Denied::Expired)?;
        let frame = match bytes {
            Some(bytes) => DialogueFrame::Data {
                chunk: StreamChunk::new(bytes).map_err(|_| Denied::TooLarge)?,
            },
            None => DialogueFrame::Eof,
        };
        let bytes = packet(&SandboxRequest::DialogueInput {
            id,
            sequence,
            frame,
        })
        .map_err(|_| Denied::TooLarge)?;
        let c = &self.job.connection;
        let mut wire = c
            .writer
            .as_ref()
            .ok_or(Denied::NotWritable)?
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        let jobs = c.jobs.try_lock().map_err(|_| Denied::Busy)?;
        let owner = self
            .provider
            .owner
            .state
            .try_lock()
            .map_err(|_| Denied::Busy)?;
        self.provider.admitted(&owner).map_err(|_| Denied::Stale)?;
        self.provider
            .handle()
            .acquire_call(id.generation)
            .map_err(|_| Denied::Stale)?;
        if !jobs.contains_key(&id) {
            return Err(Denied::ReaderGone);
        }
        c.submit_packet(&mut wire, &bytes)?;
        self.sequence = sequence;
        Ok(())
    }

    pub(crate) async fn stop(&mut self) -> bool {
        if self.job.finished {
            return true;
        }
        let id = self.job.id;
        let drain = async {
            self.job
                .connection
                .out
                .control
                .send(SandboxRequest::Cancel { id })
                .await
                .ok()?;
            loop {
                match self.job.next().await.ok()?.event {
                    SandboxEvent::Output { stream, .. } => self
                        .job
                        .acknowledge(SandboxRequest::OutputCredit { id, stream })
                        .await
                        .ok()?,
                    SandboxEvent::Finished { completion, .. } => {
                        self.job.finish();
                        return Some(!completion.spawned || completion.reaped);
                    }
                    _ => (),
                }
            }
        };
        matches!(time::timeout(STOP_WAIT, drain).await, Ok(Some(true)))
    }

    pub(crate) async fn ready(&mut self) -> Result<(), Denied> {
        match self.job.next().await.map_err(|_| Denied::ReaderGone)?.event {
            SandboxEvent::Ready {
                service_pid: None, ..
            } => Ok(()),
            _ => Err(Denied::NotWritable),
        }
    }

    pub(crate) async fn reply(&mut self, close: bool) -> Result<Option<&'static str>, Denied> {
        let mut exchange = Exchange::new(self.sequence);
        let mut closed = false;
        loop {
            match self.job.next().await.map_err(|_| Denied::ReaderGone)?.event {
                SandboxEvent::DialogueInputWritten { sequence, .. } => {
                    exchange.written(sequence).map_err(|_| Denied::Stale)?;
                    closed = close;
                }
                SandboxEvent::Output {
                    id,
                    stream: OutputStream::Stdout,
                    chunk,
                } if !close => {
                    exchange
                        .output(&chunk.into_bytes())
                        .map_err(|_| Denied::Stale)?;
                    self.job
                        .acknowledge(SandboxRequest::OutputCredit {
                            id,
                            stream: OutputStream::Stdout,
                        })
                        .await
                        .map_err(|_| Denied::ReaderGone)?;
                }
                SandboxEvent::OutputEof { .. } if close => (),
                SandboxEvent::Finished { completion, .. } => {
                    self.job.finish();
                    return if closed
                        && completion.spawned
                        && completion.reaped
                        && !completion.stopped
                        && completion.error.is_none()
                        && !completion.drain_incomplete
                        && completion.exit_code == Some(0)
                    {
                        Ok(None)
                    } else {
                        Err(Denied::ReaderGone)
                    };
                }
                _ => return Err(Denied::Stale),
            }
            if let Some(result) = exchange.result() {
                return Ok(Some(result));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn bash_interaction_never_queues_or_retries_a_partial_packet() {
        use tokio::io::AsyncReadExt;
        let (mut writer, mut reader) = tokio::io::duplex(4);
        assert_eq!(submit(&mut writer, b"12345"), Err(Denied::ReaderGone));
        assert_eq!(submit(&mut writer, b"test"), Err(Denied::Backpressure));
        drop(writer);
        let mut data = Vec::new();
        reader.read_to_end(&mut data).await.unwrap();
        assert_eq!(data, b"1234");
    }
}
