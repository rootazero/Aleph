//! The spawned owner outlives its caller so even a dropped future can cancel
//! the external job, reap the local peer and persist the final disposition.
use super::{
    request::Prepared,
    transport::{self, Capture, Terminal},
    CommunityRegistry, CommunityRequest, Dispatch, Selection,
};
use crate::sandbox::{SandboxError, SandboxOutput};
use aleph_slot_api::sandbox::{Cleanup, CoreFrame, FailureReason, RejectionReason, Status};
use std::{num::NonZeroU64, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncReadExt, BufReader},
    process::{Child, Command},
    time::{sleep_until, timeout, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// Same terminal and reaping budgets as sandbox/provider/transport.rs.
const STOP_WAIT: Duration = Duration::from_secs(3);
const CHILD_WAIT: Duration = Duration::from_secs(2);

/// A third-party report. No native evidence or denial hints are inferred.
#[derive(Debug)]
pub struct CommunityReceipt {
    pub adapter_id: String,
    pub execution_id: Uuid,
    pub output: SandboxOutput,
}

#[derive(Debug, thiserror::Error)]
pub enum CommunityError {
    #[error(transparent)]
    Sandbox(#[from] SandboxError),
    #[error("community sandbox selection unavailable or withdrawn")]
    Unavailable,
    #[error("community sandbox adapter failed to launch")]
    Launch,
    #[error("invalid community sandbox protocol or adapter exit")]
    Protocol,
    #[error("community sandbox rejected execution: {0:?}")]
    Rejected(RejectionReason),
    #[error("community sandbox failed: {0:?}")]
    Failed(FailureReason),
    #[error("community sandbox cancelled")]
    Cancelled,
    #[error("community sandbox timed out")]
    TimedOut,
    #[error("community sandbox cleanup unconfirmed")]
    CleanupUnconfirmed,
    #[error("community sandbox output blocked")]
    OutputBlocked,
}
use CommunityError::*;
type Result<T> = std::result::Result<T, CommunityError>;

impl CommunityRegistry {
    /// Call only after normal workspace admission and approval, with the
    /// original selection. Any error terminates this attempt without fallback.
    pub async fn execute(
        &self,
        selection: &Selection,
        mut req: CommunityRequest,
        cancel: CancellationToken,
        shutdown: CancellationToken,
    ) -> Result<CommunityReceipt> {
        let started = Instant::now();
        let budget = req
            .command
            .timeout
            .or_else(|| {
                req.command
                    .capabilities
                    .timeout_secs
                    .map(Duration::from_secs)
            })
            .unwrap_or(Duration::from_secs(req.config.default_timeout_seconds));
        if let Some(end) = started.checked_add(budget) {
            req.deadline = req.deadline.min(end);
        }
        let cancel = cancel.child_token();
        let _on_drop = cancel.clone().drop_guard();
        let registry = self.clone();
        let selection = selection.clone();
        tokio::spawn(async move {
            let (job, prepared, req) = tokio::task::spawn_blocking(move || {
                let prepared = selection.prepare(&req)?;
                let job = registry.begin(&selection).map_err(|_| Unavailable)?;
                Ok::<_, CommunityError>((job, prepared, req))
            })
            .await
            .map_err(|_| Unavailable)??;
            let mut cleanup = Cleanup::Confirmed;
            let result = run(
                &job,
                prepared,
                &req,
                started,
                cancel,
                shutdown,
                &mut cleanup,
            )
            .await;
            tokio::task::spawn_blocking(move || job.finish(cleanup))
                .await
                .map_err(|_| CleanupUnconfirmed)?
                .map_err(|_| CleanupUnconfirmed)?;
            result
        })
        .await
        .map_err(|_| CleanupUnconfirmed)?
    }
}

fn launch(job: &Dispatch) -> Result<Child> {
    let mut cmd = Command::new(job.entry());
    cmd.current_dir(job.entry().parent().ok_or(Launch)?)
        .env_clear()
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(unix)]
    {
        // Keep the standard library's exec-error pipe usable until exec. Only
        // async-signal-safe calls are permitted in the forked child.
        let limit = unsafe { libc::getdtablesize() };
        if limit < 3 {
            return Err(Launch);
        }
        unsafe {
            cmd.pre_exec(move || {
                #[cfg(target_os = "linux")]
                if libc::syscall(
                    libc::SYS_close_range,
                    3u32,
                    u32::MAX,
                    libc::CLOSE_RANGE_CLOEXEC,
                ) == 0
                {
                    return Ok(());
                }
                for fd in 3..limit {
                    if libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) == -1 {
                        let err = std::io::Error::last_os_error();
                        if err.raw_os_error() != Some(libc::EBADF) {
                            return Err(err);
                        }
                    }
                }
                Ok(())
            });
        }
    }
    cmd.spawn().map_err(|_| Launch)
}

async fn run(
    job: &Dispatch,
    mut prepared: Prepared,
    req: &CommunityRequest,
    started: Instant,
    cancel: CancellationToken,
    shutdown: CancellationToken,
    cleanup: &mut Cleanup,
) -> Result<CommunityReceipt> {
    let current = || {
        if cancel.is_cancelled() || shutdown.is_cancelled() {
            return Err(Cancelled);
        }
        if Instant::now() >= req.deadline {
            return Err(TimedOut);
        }
        job.check_current().map_err(|_| Unavailable)?;
        if req.paths()? != prepared.paths {
            return Err(Unavailable);
        }
        Ok(())
    };
    current()?;
    let mut child = launch(job)?;
    let mut capture = Capture::new(req.config.max_output_bytes);
    let interrupted = async {
        tokio::select! {
            _ = cancel.cancelled() => Cancelled,
            _ = shutdown.cancelled() => Cancelled,
            _ = sleep_until(req.deadline) => TimedOut,
            _ = job.revoked() => Unavailable,
        }
    };
    tokio::pin!(interrupted);
    let id = job.execution_id().to_string();
    let result = async {
        let mut input = child.stdin.take().ok_or(Launch)?;
        let mut output = BufReader::new(child.stdout.take().ok_or(Launch)?);
        let manifest = job.selection().manifest();
        tokio::select! {
            biased;
            error = &mut interrupted => return Err(error),
            ready = transport::handshake(&mut input, &mut output, manifest) => ready?,
        }
        current()?;
        let CoreFrame::Execute(execution) = &mut prepared.frame else {
            return Err(Protocol);
        };
        execution.execution_id = id.clone();
        let remaining = req.deadline.saturating_duration_since(Instant::now());
        execution.remaining_ms = NonZeroU64::new(remaining.as_millis().try_into().unwrap_or(u64::MAX))
            .ok_or(TimedOut)?;
        // A cancelled pipe write may already have reached the adapter.
        *cleanup = Cleanup::Unconfirmed;
        tokio::select! {
            biased;
            error = &mut interrupted => return Err(error),
            sent = transport::send(&mut input, &prepared.frame) => sent?,
        }
        let (terminal, stop, until) = {
            let replies = transport::collect(&mut output, &id, &mut capture);
            tokio::pin!(replies);
            tokio::select! {
                biased;
                error = &mut interrupted => {
                    let until = Instant::now() + STOP_WAIT;
                    let terminal = timeout_at(until, async {
                        transport::send(&mut input, &CoreFrame::Cancel { execution_id: id.clone() }).await?;
                        replies.await
                    }).await.map_err(|_| CleanupUnconfirmed)??;
                    (terminal, Some(error), until)
                }
                reply = &mut replies => (reply?, None, Instant::now() + STOP_WAIT),
            }
        };
        drop(input);
        // A valid terminal must be unique and followed by a clean peer exit.
        timeout_at(until, async {
            if output.read(&mut [0]).await.map_err(|_| Protocol)? != 0
                || !child.wait().await.map_err(|_| Protocol)?.success() {
                return Err(Protocol);
            }
            Ok(())
        }).await.map_err(|_| CleanupUnconfirmed)??;
        *cleanup = match &terminal {
            Terminal::Rejected(_) => Cleanup::Confirmed,
            Terminal::Finished(_, reported) => *reported,
        };
        if *cleanup != Cleanup::Confirmed { return Err(CleanupUnconfirmed); }
        if let Some(error) = stop { return Err(error); }
        current()?;
        match terminal {
            Terminal::Rejected(reason) => Err(Rejected(reason)),
            Terminal::Finished(status, _) => Ok(status),
        }
    }.await;
    if child.id().is_some() {
        let _ = child.start_kill();
        if !matches!(timeout(CHILD_WAIT, child.wait()).await, Ok(Ok(_))) {
            *cleanup = Cleanup::Unconfirmed;
            return Err(CleanupUnconfirmed);
        }
    }
    let status = match result {
        Ok(status) => status,
        Err(TimedOut) => Status::TimedOut {},
        Err(error) => return Err(error),
    };
    let elapsed_ms = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
    let mut output = capture.finish(elapsed_ms)?;
    match status {
        Status::Exited { exit_code } => output.exit_code = Some(exit_code),
        Status::Signalled { signal } => output.signal = Some(signal),
        Status::Cancelled {} => return Err(Cancelled),
        Status::TimedOut {} => {
            return Err(SandboxError::Timeout {
                elapsed_ms,
                partial_stdout: output.stdout,
                partial_stderr: output.stderr,
                drain_incomplete: output.drain_incomplete,
            }
            .into())
        }
        Status::Failed { reason } => return Err(Failed(reason)),
    }
    Ok(CommunityReceipt {
        adapter_id: job.selection().manifest().id.clone(),
        execution_id: job.execution_id(),
        output,
    })
}
