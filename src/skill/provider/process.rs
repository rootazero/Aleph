use std::io;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use aleph_skills_provider_ipc::{
    decode_frame_body, encode_frame_body, frame_len, ProviderReply, ProviderRequest,
    PROTOCOL_VERSION, PROVIDER_ID,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::process::{Child, ChildStdin, ChildStdout, Command};
use tokio::time::{timeout_at, Instant};

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
use crate::gateway::pty::provider_install::InstalledTerminalProvider;

use super::SkillProviderError;

pub(super) const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);
pub(super) const OPERATION_TIMEOUT: Duration = Duration::from_secs(10);
pub(super) const RESTART_BACKOFF: Duration = Duration::from_secs(1);

pub(super) struct Process {
    child: Child,
    stdin: ChildStdin,
    stdout: ChildStdout,
    #[cfg(windows)]
    _job: ManagedJob,
}

impl Process {
    pub(super) async fn launch(
        artifact: &InstalledTerminalProvider,
        deadline: Instant,
    ) -> Result<Self, SkillProviderError> {
        artifact.revalidate()?;
        let mut command = Command::new(&artifact.executable);
        command.env_clear();
        #[cfg(windows)]
        if let Some(system_root) = std::env::var_os("SystemRoot") {
            command.env("SystemRoot", system_root);
        }
        Self::start(command, deadline).await
    }

    async fn start(mut command: Command, deadline: Instant) -> Result<Self, SkillProviderError> {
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
            .ok_or_else(|| io::Error::other("missing Skills process handle"))
            .and_then(|handle| job.assign(handle))
        {
            kill_and_reap(&mut child).await?;
            return Err(error.into());
        }
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            kill_and_reap(&mut child).await?;
            return Err(io::Error::other("missing Skills IPC streams").into());
        };
        let mut process = Self {
            child,
            stdin,
            stdout,
            #[cfg(windows)]
            _job: job,
        };
        let hello = ProviderRequest::Hello {
            protocol_version: PROTOCOL_VERSION,
        };
        let response = process
            .exchange(&hello, deadline.min(Instant::now() + CONTROL_TIMEOUT))
            .await;
        match response {
            Ok(ProviderReply::Hello {
                protocol_version: PROTOCOL_VERSION,
                provider,
            }) if provider == PROVIDER_ID => Ok(process),
            response => {
                process.kill().await?;
                response.and(Err(SkillProviderError::Protocol))
            }
        }
    }

    pub(super) async fn exchange(
        &mut self,
        request: &ProviderRequest,
        deadline: Instant,
    ) -> Result<ProviderReply, SkillProviderError> {
        let frame = encode_frame_body(request)?;
        timeout_at(deadline, async {
            self.stdin
                .write_all(&(frame.len() as u32).to_le_bytes())
                .await?;
            self.stdin.write_all(&frame).await?;
            self.stdin.flush().await?;
            let mut prefix = [0; 4];
            self.stdout.read_exact(&mut prefix).await?;
            let mut body = vec![0; frame_len(prefix)?];
            self.stdout.read_exact(&mut body).await?;
            Ok(decode_frame_body(&body)?)
        })
        .await
        .map_err(|_| SkillProviderError::Timeout)?
    }

    pub(super) async fn wait(&mut self) -> io::Result<ExitStatus> {
        self.child.wait().await
    }

    pub(super) async fn kill(&mut self) -> Result<(), SkillProviderError> {
        kill_and_reap(&mut self.child).await
    }

    pub(super) async fn retire(&mut self) -> Result<(), SkillProviderError> {
        let deadline = Instant::now() + CONTROL_TIMEOUT;
        if matches!(
            self.exchange(&ProviderRequest::Shutdown, deadline).await,
            Ok(ProviderReply::Shutdown)
        ) && matches!(timeout_at(deadline, self.wait()).await, Ok(Ok(_)))
        {
            return Ok(());
        }
        self.kill().await
    }
}

async fn kill_and_reap(child: &mut Child) -> Result<(), SkillProviderError> {
    // A normal exit can race start_kill. Waiting on the owned child confirms exit.
    let kill = child.start_kill();
    match child.try_wait().map_err(SkillProviderError::Reap)? {
        Some(_) => Ok(()),
        None => {
            kill.map_err(SkillProviderError::Reap)?;
            child.wait().await.map_err(SkillProviderError::Reap)?;
            Ok(())
        }
    }
}
