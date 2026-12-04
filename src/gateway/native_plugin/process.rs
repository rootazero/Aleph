use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use anyhow::{anyhow, Context, Result};
use tempfile::TempDir;
use tokio::process::{ChildStdin, ChildStdout, Command};
use tokio::sync::{oneshot, watch};
use tokio::time::{timeout_at, Instant};
use tokio_util::sync::CancellationToken;

use super::super::provider_process::{ManagedProviderProcess, ProcessError, NATIVE_PLUGIN_OWNER};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use crate::extension::native::PreparedNativePackage;
use crate::extension::visibility::PluginInstanceKey;

const STOP_TIMEOUT: Duration = Duration::from_secs(5);
const EXIT_POLL: Duration = Duration::from_millis(100);

type StopResult = std::result::Result<(), String>;

#[cfg(test)]
mod tests;

pub(super) struct NativeProcess {
    pub(super) provider: ProviderHandle,
    pub(super) generation: u64,
    pub(super) pid: u32,
    cancelled: CancellationToken,
    settled: watch::Receiver<Option<StopResult>>,
}

impl NativeProcess {
    pub(super) async fn start(
        owner: &PluginInstanceKey,
        launch_dir: TempDir,
        package: PreparedNativePackage,
        mut command: Command,
        deadline: Instant,
    ) -> Result<(Self, ChildStdin, ChildStdout)> {
        let provider = ProviderHandle::new(ProviderLifecycle::new(
            ProviderId::new(format!("native-plugin:{}", owner.runtime_key()))?,
            ProviderTransport::Bridge,
        ));
        let generation = provider.transition(ProviderState::Starting)?.generation;
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        command.kill_on_drop(true);
        let mut process = ManagedProviderProcess::launch(
            command,
            launch_dir.path(),
            NATIVE_PLUGIN_OWNER,
            deadline,
        )
        .map_err(|error| match error {
            ProcessError::Spawn(error) => anyhow!(error).context("start native plugin host"),
            ProcessError::Ownership(error) => anyhow!(error).context("claim native plugin host"),
        })?;
        let pid = process
            .child
            .id()
            .context("native plugin host PID missing")?;
        let stdin = process.child.stdin.take();
        let stdout = process.child.stdout.take();
        let (started_tx, started_rx) = oneshot::channel();
        let (settled_tx, settled) = watch::channel(None);
        let native = Self {
            provider,
            generation,
            pid,
            cancelled: CancellationToken::new(),
            settled,
        };
        let cancellation = native.cancelled.clone();
        let worker_provider = native.provider.clone();
        tokio::spawn(async move {
            let assignment = async {
                process.assign()?;
                process.wait_guardian_ready(deadline).await
            }
            .await;
            let assigned = assignment.is_ok();
            let caller_interested = started_tx.send(assignment).is_ok();
            if assigned && caller_interested {
                while !cancellation.is_cancelled() {
                    match process.leader_exited() {
                        Ok(false) => {}
                        Ok(true) => break,
                        Err(error) => {
                            tracing::warn!(%error, "native plugin host exit observation failed");
                            break;
                        }
                    }
                    tokio::select! {
                        _ = cancellation.cancelled() => break,
                        _ = tokio::time::sleep(EXIT_POLL) => {}
                    }
                }
            }
            let _ = worker_provider.transition(ProviderState::Stopping);
            cancellation.cancel();
            if let Err(error) = process.stop(Instant::now() + STOP_TIMEOUT).await {
                let snapshot = package.retain();
                let state = launch_dir.keep();
                settled_tx.send_replace(Some(Err(format!(
                    "native host exit unconfirmed: {error}; state at {}, package at {}",
                    state.display(),
                    snapshot.display()
                ))));
                loop {
                    tokio::time::sleep(EXIT_POLL).await;
                    if process.stop(Instant::now() + STOP_TIMEOUT).await.is_ok() {
                        break;
                    }
                }
                for path in [&snapshot, &state] {
                    if let Err(error) = std::fs::remove_dir_all(path) {
                        if error.kind() != std::io::ErrorKind::NotFound {
                            tracing::warn!(%error, path = %path.display(), "failed to remove retired native host state");
                        }
                    }
                }
            } else {
                drop(package);
                drop(launch_dir);
            }
            let _ = worker_provider.transition(ProviderState::Stopped);
            settled_tx.send_replace(Some(Ok(())));
        });
        let start = async {
            timeout_at(deadline, started_rx)
                .await
                .context("native host startup timed out")??
                .context("initialize native host process ownership")?;
            Ok::<_, anyhow::Error>((
                stdin.context("native host stdin missing")?,
                stdout.context("native host stdout missing")?,
            ))
        }
        .await;
        match start {
            Ok((stdin, stdout)) => Ok((native, stdin, stdout)),
            Err(error) => {
                native.stop().await?;
                Err(error)
            }
        }
    }

    pub(super) fn require_ready(&self) -> Result<()> {
        self.provider.acquire_call(self.generation)?;
        Ok(())
    }

    pub(super) fn publish_ready(&self, commit: impl FnOnce() -> Result<()>) -> Result<()> {
        self.provider
            .with_ready_commit(self.generation, |_| commit())
    }

    pub(super) fn cancel(&self) {
        let _ = self.provider.transition(ProviderState::Stopping);
        self.cancelled.cancel();
    }

    pub(super) fn cancellation(&self) -> &CancellationToken {
        &self.cancelled
    }

    pub(super) async fn stop(&self) -> Result<()> {
        self.cancel();
        let mut settled = self.settled.clone();
        let outcome = settled
            .wait_for(Option::is_some)
            .await
            .context("native plugin process supervisor exited before cleanup")?;
        outcome
            .clone()
            .expect("stop outcome verified")
            .map_err(anyhow::Error::msg)
    }
}

impl Drop for NativeProcess {
    fn drop(&mut self) {
        self.cancel();
    }
}

pub(super) struct CancelUnfinished<'a> {
    process: &'a NativeProcess,
    armed: bool,
}

impl<'a> CancelUnfinished<'a> {
    pub(super) fn new(process: &'a NativeProcess) -> Self {
        Self {
            process,
            armed: true,
        }
    }

    pub(super) fn complete(&mut self) {
        self.armed = false;
    }
}

impl Drop for CancelUnfinished<'_> {
    fn drop(&mut self) {
        if self.armed {
            self.process.cancel();
        }
    }
}

pub(super) fn private_command(executable: &Path, state: &Path) -> Result<Command> {
    let home = state.join("home");
    let temp = state.join("tmp");
    std::fs::create_dir(&home)?;
    std::fs::create_dir(&temp)?;
    let mut command = Command::new(executable);
    command
        .env_clear()
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("TMPDIR", &temp)
        .env("TMP", &temp)
        .env("TEMP", &temp)
        .current_dir(state);
    #[cfg(windows)]
    if let Some(system_root) = std::env::var_os("SystemRoot") {
        command.env("SystemRoot", system_root);
    }
    Ok(command)
}
