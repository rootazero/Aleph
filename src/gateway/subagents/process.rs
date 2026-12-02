use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use aleph_protocol::subagents_provider::GenerationId;
use aleph_subagents_provider_ipc::{connect_core, CoreConnection};
use tokio::process::{Child, Command};
#[cfg(windows)]
use tokio::time::sleep;
use tokio::time::timeout;
use tokio_util::sync::CancellationToken;

#[cfg(windows)]
use crate::gateway::pty::provider::windows_job::ManagedJob;
use crate::gateway::pty::provider_install::{
    resolve_subagents_provider, InstalledTerminalProvider,
};

pub(super) fn resolve(
    server: &Path,
    revision: Option<&str>,
) -> io::Result<InstalledTerminalProvider> {
    resolve_subagents_provider(server, revision).map_err(io::Error::other)
}

const START_TIMEOUT: Duration = Duration::from_secs(10);
const REAP_TIMEOUT: Duration = Duration::from_secs(3);

pub(super) enum StartError {
    Rejected(io::Error),
    ReapUnconfirmed(io::Error),
}

impl From<io::Error> for StartError {
    fn from(error: io::Error) -> Self {
        Self::Rejected(error)
    }
}

pub(super) struct WorkerProcess {
    child: Child,
    #[cfg(windows)]
    job: ManagedJob,
}

impl WorkerProcess {
    pub(super) async fn start(
        server: &Path,
        revision: Option<&str>,
        generation: GenerationId,
        stop: &CancellationToken,
    ) -> Result<(Self, CoreConnection), StartError> {
        let server = server.to_owned();
        let revision = revision.map(str::to_owned);
        let artifact = tokio::task::spawn_blocking(move || resolve(&server, revision.as_deref()))
            .await
            .map_err(io::Error::other)??;
        if stop.is_cancelled() {
            return Err(stopped().into());
        }
        let mut worker = Self::launch(&artifact).await?;
        let result = match (worker.child.stdout.take(), worker.child.stdin.take()) {
            (Some(output), Some(input)) => tokio::select! {
                biased;
                _ = stop.cancelled() => Err(stopped()),
                result = connect_core(output, input, generation, START_TIMEOUT) => result,
            },
            _ => Err(io::Error::other("Subagents companion pipes are missing")),
        };
        match result {
            Ok(connection) => Ok((worker, connection)),
            Err(error) => {
                worker
                    .reap(false)
                    .await
                    .map_err(StartError::ReapUnconfirmed)?;
                Err(error.into())
            }
        }
    }

    async fn launch(artifact: &InstalledTerminalProvider) -> Result<Self, StartError> {
        let mut command = Command::new(&artifact.executable);
        command
            .env_clear()
            .envs(
                ["SystemRoot", "WINDIR", "TMP", "TEMP", "TMPDIR"]
                    .into_iter()
                    .filter_map(|name| std::env::var_os(name).map(|value| (name, value))),
            )
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .kill_on_drop(true);
        artifact.revalidate().map_err(io::Error::other)?;
        #[cfg(windows)]
        let job = ManagedJob::new()?;
        #[cfg(windows)]
        let mut child = command.spawn()?;
        #[cfg(not(windows))]
        let child = command.spawn()?;
        #[cfg(windows)]
        {
            let assigned = child
                .raw_handle()
                .ok_or_else(|| io::Error::other("Subagents child handle missing"))
                .and_then(|handle| job.assign(handle));
            if let Err(error) = assigned {
                kill_child(&mut child)
                    .await
                    .map_err(StartError::ReapUnconfirmed)?;
                return Err(error.into());
            }
        }
        Ok(Self {
            child,
            #[cfg(windows)]
            job,
        })
    }

    pub(super) async fn reap(&mut self, graceful: bool) -> io::Result<()> {
        let exited = if graceful {
            match timeout(REAP_TIMEOUT, self.child.wait()).await {
                Ok(status) => {
                    status?;
                    true
                }
                Err(_) => false,
            }
        } else {
            false
        };
        if !exited {
            #[cfg(windows)]
            if self.job.active_processes()? != 0 {
                self.job.terminate()?;
            }
            kill_child(&mut self.child).await?;
        }
        #[cfg(windows)]
        {
            // The worker's effect ports cannot spawn children. The job also
            // rejects a graceful exit with an orphaned process.
            timeout(REAP_TIMEOUT, async {
                if self.job.active_processes()? != 0 {
                    self.job.terminate()?;
                }
                while self.job.active_processes()? != 0 {
                    sleep(Duration::from_millis(25)).await;
                }
                Ok::<(), io::Error>(())
            })
            .await
            .map_err(|_| unconfirmed())??;
        }
        Ok(())
    }
}

async fn kill_child(child: &mut Child) -> io::Result<()> {
    if child.try_wait()?.is_none() {
        child.start_kill()?;
        timeout(REAP_TIMEOUT, child.wait())
            .await
            .map_err(|_| unconfirmed())??;
    }
    Ok(())
}

fn stopped() -> io::Error {
    io::Error::new(
        io::ErrorKind::Interrupted,
        "Subagents generation was revoked",
    )
}

fn unconfirmed() -> io::Error {
    io::Error::new(
        io::ErrorKind::TimedOut,
        "Subagents process exit is unconfirmed",
    )
}
