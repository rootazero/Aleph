//! Verified Feishu companion lifecycle. Production mounting follows in Task 7.

use std::{
    io,
    path::Path,
    process::Stdio,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use aleph_feishu_provider_ipc::{
    BindingId, CONTROL_TIMEOUT, Compatibility, CoreRequest, Duplex, Frame, FrameBody,
    HANDSHAKE_LIMIT, Incoming, ProviderReply, RequestId, Role,
    config::{FeishuActivation, FeishuConfigShape},
    read_frame, write_frame,
};
use tokio::{
    process::{Child, ChildStdin, ChildStdout, Command},
    task::JoinHandle,
    time::{Instant, timeout, timeout_at},
};
use tokio_util::sync::CancellationToken;

use crate::gateway::channel::{ChannelError, ChannelResult};
#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
use crate::gateway::pty::provider_install::{InstalledTerminalProvider, resolve_feishu_provider};

pub(crate) struct FeishuArtifact(InstalledTerminalProvider);

impl FeishuArtifact {
    pub(crate) fn resolve(server_exe: &Path, selected: Option<&str>) -> ChannelResult<Self> {
        resolve_feishu_provider(server_exe, selected)
            .map(Self)
            .map_err(|_| failure("could not verify Feishu provider artifact"))
    }

    pub(crate) fn identity(&self) -> FeishuArtifactIdentity {
        FeishuArtifactIdentity {
            revision: self.0.revision.clone(),
            digest: self.0.digest,
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub(crate) struct FeishuArtifactIdentity {
    pub(crate) revision: String,
    pub(crate) digest: [u8; 32],
}

struct PrivatePipes {
    reader: ChildStdout,
    writer: ChildStdin,
}

pub(crate) struct FeishuProcess {
    pub(crate) artifact: FeishuArtifactIdentity,
    binding: BindingId,
    pipes: Option<PrivatePipes>,
    connection: Option<Arc<Duplex>>,
    monitor: Option<JoinHandle<()>>,
    stopping: CancellationToken,
    cleanup_unproved: bool,
    owner: ChildOwner,
}

/// Installed before any asynchronous handshake. Cancellation of a caller or
/// failure to return the process still signals the task responsible for reaping.
struct ChildOwner {
    kill: CancellationToken,
    task: Option<JoinHandle<io::Result<()>>>,
    cleanup_failed: bool,
}

impl ChildOwner {
    async fn finish(&mut self, orderly: bool, deadline: Instant) -> ChannelResult<()> {
        if let Some(task) = &mut self.task {
            let result = if orderly {
                tokio::select! {
                    result = &mut *task => Some(result),
                    _ = tokio::time::sleep_until(deadline) => None,
                }
            } else {
                None
            };
            let result = match result {
                Some(result) => result,
                None => {
                    self.kill.cancel();
                    (&mut *task).await
                }
            };
            self.cleanup_failed = !matches!(result, Ok(Ok(())));
            self.task = None;
        }
        if self.cleanup_failed {
            Err(failure("could not verify Feishu provider exit"))
        } else {
            Ok(())
        }
    }
}

impl Drop for ChildOwner {
    fn drop(&mut self) {
        self.kill.cancel();
    }
}

impl FeishuProcess {
    #[cfg(test)]
    pub(super) fn with_test_owner(task: JoinHandle<io::Result<()>>) -> Self {
        Self {
            artifact: FeishuArtifactIdentity {
                revision: "test".into(),
                digest: [0; 32],
            },
            binding: BindingId::fresh(),
            pipes: None,
            connection: None,
            monitor: None,
            stopping: CancellationToken::new(),
            cleanup_unproved: false,
            owner: ChildOwner {
                kill: CancellationToken::new(),
                task: Some(task),
                cleanup_failed: false,
            },
        }
    }
    pub(crate) async fn prepare(
        artifact: FeishuArtifact,
        shape: FeishuConfigShape,
        staging: Arc<tempfile::TempDir>,
        cleanup_unproved: &mut bool,
        unpublished: Option<Arc<AtomicBool>>,
    ) -> ChannelResult<Self> {
        if !shape.is_valid() {
            return Err(ChannelError::ConfigError(
                "invalid Feishu provider shape".into(),
            ));
        }
        let artifact = artifact.0;
        let identity = FeishuArtifactIdentity {
            revision: artifact.revision.clone(),
            digest: artifact.digest,
        };
        let mut command = Command::new(&artifact.executable);
        command
            .env_clear()
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .kill_on_drop(true);
        // Same loader-only exception as the Galaxy launcher.
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        #[cfg(windows)]
        let job = ManagedJob::new().map_err(launch_error)?;
        artifact.revalidate_feishu().map_err(launch_error)?;
        let mut child = command.spawn().map_err(launch_error)?;
        if let Some(pending) = &unpublished {
            pending.store(true, Ordering::Release);
        }
        drop(artifact);
        #[cfg(not(windows))]
        let assignment: io::Result<()> = Ok(());
        #[cfg(windows)]
        let assignment = child
            .raw_handle()
            .ok_or_else(|| io::Error::other("missing child handle"))
            .and_then(|handle| job.assign(handle));
        let pipes = child
            .stdout
            .take()
            .zip(child.stdin.take())
            .map(|(reader, writer)| PrivatePipes { reader, writer });
        let kill = CancellationToken::new();
        let child_kill = kill.clone();
        let task = tokio::spawn(async move {
            let result = own_child(
                child,
                child_kill,
                #[cfg(windows)]
                job,
            )
            .await;
            if result.is_err() {
                // The directory may still be in use if the OS could not prove exit.
                std::mem::forget(staging);
            } else if let Some(pending) = unpublished {
                pending.store(false, Ordering::Release);
            }
            result
        });
        let mut owner = ChildOwner {
            kill,
            task: Some(task),
            cleanup_failed: false,
        };
        // A dropped preparation future cannot transfer the owner or attest exit.
        *cleanup_unproved = true;
        let pipes = match (assignment, pipes) {
            (Ok(()), Some(pipes)) => pipes,
            _ => {
                owner.finish(false, Instant::now()).await?;
                *cleanup_unproved = false;
                return Err(failure("could not own Feishu provider pipes"));
            }
        };
        let mut process = Self {
            artifact: identity,
            binding: BindingId::fresh(),
            pipes: Some(pipes),
            connection: None,
            monitor: None,
            stopping: CancellationToken::new(),
            cleanup_unproved: false,
            owner,
        };
        let compatibility = Compatibility::local();
        let result = process
            .exchange(
                RequestId(1),
                None,
                CoreRequest::Preflight {
                    compatibility: compatibility.clone(),
                    shape,
                },
                Instant::now() + CONTROL_TIMEOUT,
            )
            .await;
        if !matches!(result, Ok(ProviderReply::Preflight(reply)) if reply == compatibility) {
            process.abort().await?;
            *cleanup_unproved = false;
            return Err(failure("Feishu provider preflight failed"));
        }
        *cleanup_unproved = false;
        Ok(process)
    }

    /// `generation` comes from Core's admitting capture. The owner of the
    /// returned ingress lane must retain that same capture for admission.
    pub(crate) async fn activate(
        &mut self,
        generation: u64,
        activation: FeishuActivation,
        lifecycle_deadline: Instant,
    ) -> ChannelResult<(Arc<Duplex>, Incoming)> {
        if self.pipes.is_none() {
            return Err(failure("Feishu provider is not prepared"));
        }
        if !activation.is_valid() {
            self.abort().await?;
            return Err(ChannelError::ConfigError(
                "invalid Feishu provider activation".into(),
            ));
        }
        // A dropped activation future must retire the child, even while its
        // FeishuProcess remains owned by the caller.
        let cancel_on_drop = self.owner.kill.clone().drop_guard();
        self.cleanup_unproved = true;
        let result = self
            .exchange(
                RequestId(2),
                Some(generation),
                CoreRequest::Activate(activation),
                lifecycle_deadline,
            )
            .await;
        if matches!(result, Ok(ProviderReply::Rejected)) {
            self.cleanup_unproved = false;
        }
        if !matches!(result, Ok(ProviderReply::Activated)) {
            self.abort().await?;
            return Err(failure("Feishu provider activation failed"));
        }
        let pipes = self
            .pipes
            .take()
            .expect("activation consumed prepared pipes");
        let (connection, incoming) = Duplex::start(
            pipes.reader,
            pipes.writer,
            Role::Core,
            self.binding,
            generation,
        );
        let connection = Arc::new(connection);
        let monitored = connection.clone();
        let kill = self.owner.kill.clone();
        let stopping = self.stopping.clone();
        self.monitor = Some(tokio::spawn(async move {
            tokio::select! {
                _ = kill.cancelled() => monitored.close(),
                _ = monitored.closed() => {
                    // The shutdown path waits after an acknowledged Stop.
                    if !stopping.is_cancelled() {
                        kill.cancel();
                    }
                }
            }
        }));
        self.connection = Some(connection.clone());
        cancel_on_drop.disarm();
        Ok((connection, incoming))
    }

    pub(crate) async fn shutdown(&mut self) -> ChannelResult<()> {
        self.shutdown_by(Instant::now() + CONTROL_TIMEOUT).await
    }

    pub(crate) fn is_stopping(&self) -> bool {
        self.stopping.is_cancelled()
    }
    pub(crate) async fn shutdown_by(&mut self, deadline: Instant) -> ChannelResult<()> {
        let cancel_on_drop = self.owner.kill.clone().drop_guard();
        let was_stopping = self.is_stopping();
        self.stopping.cancel();
        let orderly = if was_stopping {
            // A previous stop may already have reached the provider.
            false
        } else if let Some(connection) = &self.connection {
            matches!(
                connection
                    .call(FrameBody::CoreRequest(CoreRequest::Stop), deadline)
                    .await,
                Ok(FrameBody::ProviderReply(ProviderReply::Stopped))
            )
        } else if self.pipes.is_some() {
            matches!(
                self.exchange(RequestId(2), None, CoreRequest::Stop, deadline)
                    .await,
                Ok(ProviderReply::Stopped)
            )
        } else {
            false
        };
        if orderly {
            self.cleanup_unproved = false;
        }
        self.pipes.take();
        let result = self.owner.finish(orderly, deadline).await;
        self.finish_monitor().await;
        cancel_on_drop.disarm();
        result?;
        if self.cleanup_unproved {
            return Err(failure(
                "Feishu provider platform cleanup was not acknowledged",
            ));
        }
        Ok(())
    }

    async fn abort(&mut self) -> ChannelResult<()> {
        self.pipes.take();
        let result = self.owner.finish(false, Instant::now()).await;
        self.finish_monitor().await;
        result
    }

    async fn finish_monitor(&mut self) {
        if let Some(connection) = &self.connection {
            connection.close_and_wait().await;
            self.connection = None;
        }
        if let Some(monitor) = &mut self.monitor {
            let _ = monitor.await;
            self.monitor = None;
        }
    }

    async fn exchange(
        &mut self,
        id: RequestId,
        generation: Option<u64>,
        request: CoreRequest,
        deadline: Instant,
    ) -> io::Result<ProviderReply> {
        let pipes = self
            .pipes
            .as_mut()
            .ok_or_else(|| io::Error::other("missing Feishu provider pipes"))?;
        let frame = Frame {
            binding: self.binding,
            generation,
            id,
            body: FrameBody::CoreRequest(request),
        };
        timeout_at(deadline, async {
            write_frame(&mut pipes.writer, &frame, HANDSHAKE_LIMIT).await?;
            let reply = read_frame(&mut pipes.reader, HANDSHAKE_LIMIT).await?;
            match reply.body {
                FrameBody::ProviderReply(body)
                    if reply.binding == frame.binding
                        && reply.id == id
                        && reply.generation == generation =>
                {
                    Ok(body)
                }
                _ => Err(io::Error::other("invalid Feishu provider handshake reply")),
            }
        })
        .await?
    }
}

async fn own_child(
    mut child: Child,
    kill: CancellationToken,
    #[cfg(windows)] _job: ManagedJob,
) -> io::Result<()> {
    tokio::select! {
        result = child.wait() => {
            if result.is_ok() {
                return Ok(());
            }
        }
        _ = kill.cancelled() => {}
    }
    // A concurrent exit can make the kill fail. Reap and use the wait result
    // as the evidence of termination in that case as well.
    let _ = child.start_kill();
    timeout(CONTROL_TIMEOUT, child.wait()).await??;
    Ok(())
}

fn launch_error(_: impl std::fmt::Display) -> ChannelError {
    failure("could not launch Feishu provider")
}

fn failure(message: &'static str) -> ChannelError {
    ChannelError::Internal(message.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn reaping_cannot_discharge_unproved_platform_cleanup() {
        let mut process = FeishuProcess::with_test_owner(tokio::spawn(async { Ok(()) }));
        process.cleanup_unproved = true;
        for _ in 0..2 {
            let error = process.shutdown().await.unwrap_err();
            assert!(error
                .to_string()
                .contains("platform cleanup was not acknowledged"));
            assert!(process.owner.task.is_none());
            assert!(!process.owner.cleanup_failed);
        }
    }
}
