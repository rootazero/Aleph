//! The spawned owner outlives its caller so even a dropped future can cancel
//! the external job, reap the local peer and persist the final disposition.
#[cfg(windows)]
use super::windows::{Child, ChildStdin};
use super::{
    request::Prepared,
    transport::{self, Capture, Terminal},
    CommunityRegistry, CommunityRequest, Directory, Dispatch, Selection,
};
use crate::sandbox::{SandboxError, SandboxOutput};
use aleph_slot_api::sandbox::{Cleanup, CoreFrame, FailureReason, RejectionReason, Status};
#[cfg(not(windows))]
use std::process::Stdio;
use std::{future::Future, num::NonZeroU64, time::Duration};
#[cfg(not(windows))]
use tokio::process::{Child, ChildStdin, Command};
use tokio::{
    io::{AsyncReadExt, BufReader},
    time::{sleep_until, timeout, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

// Same terminal and reaping budgets as sandbox/provider/transport.rs.
pub(super) const STOP_WAIT: Duration = Duration::from_secs(3);
pub(super) const CHILD_WAIT: Duration = Duration::from_secs(2);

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

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn first_write_requires_at_least_one_whole_millisecond_at_submission() {
    let guard = Control {
        submission: None,
        cancel: CancellationToken::new(),
        shutdown: CancellationToken::new(),
        deadline: Instant::now() + Duration::from_millis(1),
    };
    assert_eq!(guard.remaining_ms().unwrap().get(), 1);
    tokio::time::advance(Duration::from_nanos(1)).await;
    assert!(Instant::now() < guard.deadline);
    assert!(matches!(
        guard.submit_write(|| panic!("unexpected write")),
        Err(TimedOut)
    ));
}

#[derive(Clone)]
struct Control {
    submission: Option<std::sync::Arc<dyn crate::sandbox::context::ShellSubmission>>,
    cancel: CancellationToken,
    shutdown: CancellationToken,
    deadline: Instant,
}

impl Control {
    fn submit<T>(&self, effect: impl FnOnce() -> Result<T>) -> Result<T> {
        let Some(source) = self.submission.as_ref() else {
            return effect();
        };
        let mut committed = None;
        source.submit(Box::new(|| committed = Some(effect())));
        committed.unwrap_or(Err(Unavailable))
    }

    fn check(&self) -> Result<()> {
        if self.cancel.is_cancelled() || self.shutdown.is_cancelled() {
            return Err(Cancelled);
        }
        if Instant::now() >= self.deadline {
            return Err(TimedOut);
        }
        Ok(())
    }

    fn remaining_ms(&self) -> Result<NonZeroU64> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        NonZeroU64::new(remaining.as_millis().try_into().unwrap_or(u64::MAX)).ok_or(TimedOut)
    }

    fn submit_write<T>(&self, write: impl FnOnce() -> T) -> Result<T> {
        self.submit(|| {
            self.check()?;
            self.remaining_ms()?;
            Ok(write())
        })
    }

    async fn interrupted(&self) -> CommunityError {
        tokio::select! {
            _ = self.cancel.cancelled() => Cancelled,
            _ = self.shutdown.cancelled() => Cancelled,
            _ = sleep_until(self.deadline) => TimedOut,
        }
    }

    async fn stopped(&self, job: &Dispatch) -> CommunityError {
        tokio::select! {
            biased;
            error = self.interrupted() => error,
            _ = job.revoked() => Unavailable,
        }
    }

    async fn active<T>(&self, operation: impl Future<Output = anyhow::Result<T>>) -> Result<T> {
        tokio::select! {
            biased;
            error = self.interrupted() => Err(error),
            result = operation => {
                self.check()?;
                result.map_err(|_| Unavailable)
            }
        }
    }
}

struct Finalization {
    cleanup: Cleanup,
    until: Option<Instant>,
}

impl Finalization {
    fn record_write(&mut self, result: std::io::Result<usize>) -> Result<Option<usize>> {
        match result {
            Ok(0) => Err(Protocol),
            Ok(written) => {
                self.cleanup = Cleanup::Unconfirmed;
                Ok(Some(written))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(None),
            Err(_) => Err(Protocol),
        }
    }

    async fn send_execution(
        &mut self,
        job: &Dispatch,
        control: &Control,
        mut input: ChildStdin,
        mut prepared: Prepared,
    ) -> Result<ChildStdin> {
        loop {
            let active = control.clone();
            let guard = control.clone();
            // Do not race this await against cancellation. The owner must
            // account for a completed write even when the caller drops out.
            let attempt = job
                .with_current(
                    move || active.check().is_ok(),
                    move || {
                        // Both the lock wait and a retry after WouldBlock can
                        // invalidate the paths and consume the adapter budget.
                        guard.check()?;
                        let CoreFrame::Execute(execution) = &mut prepared.frame else {
                            return Err(Protocol);
                        };
                        execution.remaining_ms = guard.remaining_ms()?;
                        let line = transport::encode(&prepared.frame)?;
                        check_paths(&prepared.paths)?;
                        guard.check()?;
                        let result =
                            guard.submit_write(|| transport::try_write(&mut input, &line))?;
                        Ok((input, prepared, line, result))
                    },
                )
                .await;
            #[cfg(all(test, any(unix, windows)))]
            if attempt.is_err() && super::tests::process::EXIT_AFTER_REVOKE.take() {
                // The refused operation has closed stdin. Force the owner to
                // observe the resulting peer exit before mapping the error.
                timeout(Duration::from_secs(5), control.cancel.cancelled())
                    .await
                    .unwrap();
            }
            // Interruption belongs to the lock wait only if the predicate
            // actually stopped it. A refused operation also closes stdin and
            // may trigger peer-exit cancellation before this task resumes.
            let attempt = attempt.map_err(|error| {
                if error.is::<super::state::WaitInterrupted>() {
                    control.check().err().unwrap_or(Unavailable)
                } else {
                    Unavailable
                }
            })??;
            let (line, progress);
            (input, prepared, line, progress) = attempt;
            let Some(written) = self.record_write(progress)? else {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            };
            if written < line.len() {
                tokio::select! {
                    biased;
                    error = control.stopped(job) => return Err(error),
                    sent = transport::write_remaining(&mut input, &line[written..]) => sent?,
                }
            }
            return Ok(input);
        }
    }

    fn deadline(&mut self) -> Instant {
        *self.until.get_or_insert_with(|| Instant::now() + STOP_WAIT)
    }
}

impl CommunityRegistry {
    /// Call only after normal workspace admission and approval, with the
    /// original selection. Any error terminates this attempt without fallback.
    pub async fn execute(
        &self,
        selection: &Selection,
        req: CommunityRequest,
        cancel: CancellationToken,
        shutdown: CancellationToken,
    ) -> Result<CommunityReceipt> {
        self.execute_owned(selection, req, cancel, shutdown, None, Instant::now())
            .await
    }

    pub(in crate::sandbox) async fn execute_owned(
        &self,
        selection: &Selection,
        mut req: CommunityRequest,
        cancel: CancellationToken,
        shutdown: CancellationToken,
        runtime: Option<&super::catalog::CommunityRuntime>,
        started: Instant,
    ) -> Result<CommunityReceipt> {
        let tracked = runtime
            .map(|owner| owner.track(self, selection))
            .transpose()?;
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
        let submission = crate::sandbox::context::shell_submission();
        let registry = self.clone();
        let selection = selection.clone();
        tokio::spawn(async move {
            let control = Control {
                submission,
                cancel,
                shutdown,
                deadline: req.deadline,
            };
            let (selection, prepared, req) = tokio::task::spawn_blocking(move || {
                let prepared = selection.prepare(&req)?;
                Ok::<_, CommunityError>((selection, prepared, req))
            })
            .await
            .map_err(|_| Unavailable)??;
            // Once an authorized mutation starts it must yield its owner to us,
            // even if cancellation arrives while the snapshot is being copied.
            let guard = control.clone();
            let job = registry
                .with_lock(
                    move || guard.check().is_ok(),
                    move |store, locked| store.begin_locked(&selection, locked),
                )
                .await
                .map_err(|_| control.check().err().unwrap_or(Unavailable))?;
            let mut finish = Finalization {
                cleanup: Cleanup::Confirmed,
                until: None,
            };
            let adapter = tracked.as_ref().map(|tracked| tracked.adapter.as_ref());
            if let Some(owner) = adapter {
                owner.start(
                    &job,
                    control.cancel.clone(),
                    control.shutdown.clone(),
                    control.deadline,
                );
            }
            let result = run(&job, prepared, &req, started, control, &mut finish, adapter).await;
            if let Some(owner) = adapter {
                owner.stop(
                    job.execution_id(),
                    matches!(
                        result,
                        Err(Launch | Protocol | Failed(_) | CleanupUnconfirmed)
                    ),
                );
            }
            // On expiry, dropping the owner preserves the durable lost-job
            // record. Recovery and acknowledgement stay with the registry.
            let until = finish.deadline();
            registry
                .with_lock(
                    move || Instant::now() < until,
                    move |_, locked| job.finish_locked(finish.cleanup, locked),
                )
                .await
                .map_err(|_| CleanupUnconfirmed)?;
            result
        })
        .await
        .map_err(|_| CleanupUnconfirmed)?
        .map_err(|error| match error {
            TimedOut => SandboxError::Timeout {
                elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
                partial_stdout: Vec::new(),
                partial_stderr: Vec::new(),
                drain_incomplete: false,
            }
            .into(),
            other => other,
        })
    }
}

#[cfg(windows)]
fn launch(entry: &std::path::Path) -> Result<Child> {
    super::windows::launch(entry).map_err(|_| Launch)
}

#[cfg(not(windows))]
fn launch(entry: &std::path::Path) -> Result<Child> {
    let mut cmd = Command::new(entry);
    cmd.current_dir(entry.parent().ok_or(Launch)?)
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

fn check_paths(paths: &[Directory; 2]) -> Result<()> {
    for expected in paths {
        if Directory::read(&expected.path).map_err(|_| Unavailable)? != *expected {
            return Err(Unavailable);
        }
    }
    Ok(())
}

// Await the primary peer independently of EOF. Tokio caches a reaped Unix
// exit status. On Windows the final wait must still drain the whole job.
async fn peer_exit(child: &mut Child) -> Result<()> {
    #[cfg(windows)]
    let status = child.wait_for_exit().await;
    #[cfg(not(windows))]
    let status = child.wait().await;
    if status.map_err(|_| Protocol)?.success() {
        Ok(())
    } else {
        Err(Protocol)
    }
}

async fn run(
    job: &Dispatch,
    mut prepared: Prepared,
    req: &CommunityRequest,
    started: Instant,
    control: Control,
    finish: &mut Finalization,
    adapter: Option<&super::catalog::Adapter>,
) -> Result<CommunityReceipt> {
    let paths = prepared.paths.clone();
    let current = async || {
        control.active(job.check_current_async()).await?;
        if req.paths()? != paths {
            return Err(Unavailable);
        }
        control.check()
    };
    let turn = crate::sandbox::context::panel_shell_turn(
        control.submission.as_deref(),
        control.deadline,
        &control.cancel,
    );
    let turn = tokio::select! {
        biased;
        error = control.stopped(job) => return Err(error),
        turn = turn => turn.map_err(|_|Unavailable)?,
    };
    // Queueing grants no execution authority. Order the actual spawn against
    // revocation under the same registry lock as the first write. The blocking
    // closure owns no async waits, and we always collect a spawned child.
    let active = control.clone();
    let guard = control.clone();
    let entry = job.entry().to_owned();
    let approved = paths.clone();
    let mut child = job
        .with_current(
            move || active.check().is_ok(),
            move || {
                guard.check()?;
                check_paths(&approved)?;
                guard.submit(|| {
                    guard.check()?;
                    launch(&entry)
                })
            },
        )
        .await
        .map_err(|_| control.check().err().unwrap_or(Unavailable))??;
    let mut capture = Capture::new(req.config.max_output_bytes);
    let id = job.execution_id().to_string();
    let retire = || {
        if let Some(owner) = adapter {
            owner.retire(job.execution_id());
        }
    };
    let result = async {
        let mut input = child.stdin.take().ok_or(Launch)?;
        let mut output = BufReader::new(child.stdout.take().ok_or(Launch)?);
        let manifest = job.selection().manifest();
        tokio::select! {
            biased;
            error = control.stopped(job) => return Err(error),
            ready = transport::handshake(&mut input, &mut output, manifest) => ready?,
        }
        let checked = current().await;
        #[cfg(all(test, any(unix, windows)))]
        super::tests::process::pause_after_check().await;
        checked?;
        if let Some(owner) = adapter { owner.ready(job.execution_id()); }
        let CoreFrame::Execute(execution) = &mut prepared.frame else {
            return Err(Protocol);
        };
        execution.execution_id = id.clone();
        let (mut input, exited) = {
            let writing = Control { cancel: control.cancel.child_token(), ..control.clone() };
            let send = finish.send_execution(job, &writing, input, prepared);
            #[cfg(all(test, unix))]
            let send = super::tests::process::order_first_write(&mut child, send).await;
            tokio::pin!(send);
            tokio::select! {
                biased;
                exit = peer_exit(&mut child) => {
                    retire();
                    // Stop pending writes to an inherited stdin, but collect any
                    // committed first write for the cleanup record.
                    writing.cancel.cancel();
                    let sent = send.await;
                    // A failed path check drops stdin. The resulting EOF can
                    // make exit ready first without being the cause of failure.
                    if let Err(error @ (Unavailable | TimedOut)) = sent {
                        return Err(error);
                    }
                    exit?;
                    (sent.map_err(|_| control.check().err().unwrap_or(Protocol))?, true)
                }
                sent = &mut send => (sent?, false),
            }
        };
        drop(turn);
        let (terminal, stop, until) = {
            let replies = transport::collect(&mut output, &id, &mut capture);
            tokio::pin!(replies);
            tokio::select! {
                biased;
                error = control.stopped(job) => {
                    retire();
                    let until = finish.deadline();
                    let terminal = timeout_at(until, async {
                        transport::send(&mut input, &CoreFrame::Cancel { execution_id: id.clone() }).await?;
                        replies.await
                    }).await.map_err(|_| CleanupUnconfirmed)??;
                    (terminal, Some(error), until)
                }
                exit = async { if exited { Ok(()) } else { peer_exit(&mut child).await } } => {
                    retire();
                    exit?;
                    // The terminal may already be buffered. Keep the same reader
                    // and partially consumed frame, bounded by the cleanup budget.
                    let until = finish.deadline();
                    let terminal = timeout_at(until, replies).await.map_err(|_| CleanupUnconfirmed)??;
                    (terminal, None, until)
                }
                reply = &mut replies => (reply?, None, finish.deadline()),
            }
        };
        retire();
        drop(input);
        // A valid terminal must be unique and followed by a clean peer exit.
        timeout_at(until, async {
            if output.read(&mut [0]).await.map_err(|_| Protocol)? != 0
                || !child.wait().await.map_err(|_| Protocol)?.success() {
                return Err(Protocol);
            }
            Ok(())
        }).await.map_err(|_| CleanupUnconfirmed)??;
        finish.cleanup = match &terminal {
            Terminal::Rejected(_) => Cleanup::Confirmed,
            Terminal::Finished(_, reported) => *reported,
        };
        if finish.cleanup != Cleanup::Confirmed { return Err(CleanupUnconfirmed); }
        if let Some(error) = stop { return Err(error); }
        timeout_at(until, current()).await.map_err(|_| CleanupUnconfirmed)??;
        match terminal {
            Terminal::Rejected(reason) => Err(Rejected(reason)),
            Terminal::Finished(status, _) => Ok(status),
        }
    }.await;
    // Every early protocol error must revoke the lease before waiting to reap.
    retire();
    finish.deadline();
    if child.id().is_some() {
        let _ = child.start_kill();
        if !matches!(timeout(CHILD_WAIT, child.wait()).await, Ok(Ok(_))) {
            finish.cleanup = Cleanup::Unconfirmed;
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

#[cfg(test)]
#[test]
fn execute_write_marks_cleanup_uncertain_only_after_progress() {
    let mut finish = Finalization {
        cleanup: Cleanup::Confirmed,
        until: None,
    };
    assert!(finish
        .record_write(Err(std::io::ErrorKind::WouldBlock.into()))
        .unwrap()
        .is_none());
    assert!(matches!(finish.record_write(Ok(0)), Err(Protocol)));
    assert_eq!(finish.cleanup, Cleanup::Confirmed);
    assert_eq!(finish.record_write(Ok(1)).unwrap(), Some(1));
    assert_eq!(finish.cleanup, Cleanup::Unconfirmed);
}
