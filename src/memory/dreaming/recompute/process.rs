use std::io;
use std::process::Stdio;
use std::time::Duration;

use aleph_graph_provider_ipc::{
    decode_payload, encode_frame, frame_length, Request, Response, REQUEST_LIMIT, RESPONSE_LIMIT,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
use crate::gateway::pty::provider_install::InstalledTerminalProvider;

pub(super) const CONTROL_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const JOB_TIMEOUT: Duration = Duration::from_secs(45);

#[derive(Debug, thiserror::Error)]
pub(super) enum ProviderError {
    #[error("graph provider installation: {0}")]
    Artifact(String),
    #[error("graph provider I/O: {0}")]
    Io(#[from] io::Error),
    #[error("graph provider timed out")]
    Timeout,
    #[error("graph provider was cancelled")]
    Cancelled,
    #[error("graph provider exited with {0}")]
    Exit(std::process::ExitStatus),
    #[error("could not confirm graph provider exit: {0}")]
    Reap(io::Error),
}

pub(super) async fn exchange(
    artifact: &InstalledTerminalProvider,
    request: &Request,
    cancel: &CancellationToken,
    deadline: Duration,
) -> Result<Response, ProviderError> {
    let frame = encode_frame(request, REQUEST_LIMIT)?;
    let mut command = Command::new(&artifact.executable);
    command.env_clear();
    #[cfg(windows)]
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    artifact
        .revalidate()
        .map_err(|error| ProviderError::Artifact(error.to_string()))?;
    run(&mut command, frame, cancel, deadline).await
}

async fn run(
    command: &mut Command,
    frame: Vec<u8>,
    cancel: &CancellationToken,
    deadline: Duration,
) -> Result<Response, ProviderError> {
    if cancel.is_cancelled() {
        return Err(ProviderError::Cancelled);
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    let job = ManagedJob::new()?;
    let mut child = command.spawn()?;
    #[cfg(windows)]
    if let Err(error) = child
        .raw_handle()
        .ok_or_else(|| io::Error::other("graph child has no process handle"))
        .and_then(|handle| job.assign(handle))
    {
        kill_and_reap(&mut child).await?;
        return Err(error.into());
    }

    let exchange = async {
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| io::Error::other("missing graph provider stdin"))?;
        let mut stdout = child
            .stdout
            .take()
            .ok_or_else(|| io::Error::other("missing graph provider stdout"))?;
        let send = async move { stdin.write_all(&frame).await };
        let receive = async move {
            let mut header = [0; 4];
            stdout.read_exact(&mut header).await?;
            let mut body = vec![0; frame_length(header, RESPONSE_LIMIT)?];
            stdout.read_exact(&mut body).await?;
            if stdout.read(&mut [0]).await? != 0 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "trailing graph IPC data",
                ));
            }
            decode_payload(&body)
        };
        let (_, response) = tokio::try_join!(send, receive)?;
        let status = child.wait().await.map_err(ProviderError::Reap)?;
        if !status.success() {
            return Err(ProviderError::Exit(status));
        }
        Ok(response)
    };
    let result = tokio::select! {
        biased;
        () = cancel.cancelled() => Err(ProviderError::Cancelled),
        result = tokio::time::timeout(deadline, exchange) => result.unwrap_or(Err(ProviderError::Timeout)),
    };
    if result.is_err() {
        kill_and_reap(&mut child).await?;
    }
    result
}

async fn kill_and_reap(child: &mut Child) -> Result<(), ProviderError> {
    // start_kill can race a normal exit. wait is the cleanup authority.
    let _ = child.start_kill();
    child.wait().await.map_err(ProviderError::Reap)?;
    Ok(())
}
