//! Optional lifecycle control for a one-shot shell command. The platform
//! driver owns the child and records proof; the registry never owns a PID.

#[cfg(target_os = "linux")]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Mutex;

use tokio_util::sync::CancellationToken;

use super::SandboxError;

#[cfg(target_os = "linux")]
use super::shell_input::{ShellEffectResult, ShellInputAction, ShellPipe};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum ShellEffectDenied {
    Busy,
    Stale,
    Expired,
    NotWritable,
    TooLarge,
    Backpressure,
    ReaderGone,
    UnverifiedPolicy,
    PolicyBlocked,
    ApprovalRequired,
    #[cfg(target_os = "linux")]
    JournalUnavailable,
}

#[derive(Default)]
struct ShellFence {
    #[cfg(target_os = "linux")]
    input: Option<ShellPipe>,
    #[cfg(target_os = "linux")]
    retired: bool,
}

impl ShellFence {
    fn discard_input(&mut self) {
        #[cfg(target_os = "linux")]
        {
            self.retired = true;
            drop(self.input.take());
        }
    }
}

const PREPARING: u8 = 0;
const SPAWNED: u8 = 1;
const RUNNING: u8 = 2;
const REAPED: u8 = 3;
const CANCELLED: u8 = 4;

#[derive(Default)]
pub struct ShellLifecycle {
    cancel: CancellationToken,
    spawn_fence: Mutex<ShellFence>,
    phase: AtomicU8,
    #[cfg(target_os = "linux")]
    explicit_eof: AtomicBool,
}

impl ShellLifecycle {
    pub(crate) fn request_cancel(&self) {
        let _fence = self
            .spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        // This token fences both admission and commit. Closing the writer here
        // would let EOF win the native wait before the provider observes Cancel.
        self.cancel.cancel();
    }

    pub(crate) fn with_live_shell<T>(
        &self,
        effect: impl FnOnce() -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        let _fence = self.live_guard()?;
        effect()
    }

    fn try_fence(&self) -> Result<std::sync::MutexGuard<'_, ShellFence>, ShellEffectDenied> {
        self.spawn_fence.try_lock().map_err(|_| {
            // Retirement may hold the fence after cancellation has returned.
            if self.cancellation_requested() {
                ShellEffectDenied::Stale
            } else {
                ShellEffectDenied::Busy
            }
        })
    }

    pub(crate) fn live_guard(&self) -> Result<impl Sized + '_, ShellEffectDenied> {
        let fence = self.try_fence()?;
        if self.cancellation_requested()
            || !matches!(self.phase.load(Ordering::Acquire), PREPARING | RUNNING)
        {
            return Err(ShellEffectDenied::Stale);
        }
        Ok(fence)
    }

    pub(crate) fn cancellation_requested(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub(crate) async fn cancelled(&self) {
        self.cancel.cancelled().await;
    }

    /// The transport accepted a launch. Until the provider answers, assume
    /// the launch may own a child even if readiness was never reported.
    pub(crate) fn dispatched_to_provider(&self) {
        self.phase.store(SPAWNED, Ordering::Release);
    }

    pub(crate) fn provider_refused_before_spawn(&self, cancelled: bool) {
        self.phase.store(
            if cancelled { CANCELLED } else { PREPARING },
            Ordering::Release,
        );
    }

    /// Order cancellation against the actual, synchronous OS spawn. Admission,
    /// native setup after spawn, and reaping must stay outside this fence.
    #[cfg(test)]
    pub(crate) fn spawn<T>(
        &self,
        spawn: impl FnOnce() -> Result<T, SandboxError>,
    ) -> Result<T, SandboxError> {
        let _fence = self
            .spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if self.cancellation_requested() {
            return Err(self.cancel_before_spawn());
        }
        let child = spawn()?;
        self.phase.store(SPAWNED, Ordering::Release);
        Ok(child)
    }

    /// Called when cancellation prevented launch, including during admission.
    pub(crate) fn cancel_before_spawn(&self) -> SandboxError {
        self.phase.store(CANCELLED, Ordering::Release);
        SandboxError::ExecutionFailed("shell launch cancelled".into())
    }

    pub(crate) fn ready(&self) {
        self.phase.store(RUNNING, Ordering::Release);
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn ready_with_input(&self, writer: std::fs::File) -> std::io::Result<()> {
        let input = ShellPipe::new(writer)?;
        let mut fence = self
            .spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if self.phase.load(Ordering::Acquire) != SPAWNED || fence.retired || fence.input.is_some() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::Interrupted,
                "shell not starting",
            ));
        }
        // A late descriptor must survive until retirement without reopening admission.
        fence.input = Some(input);
        if self.cancellation_requested() {
            return Err(std::io::ErrorKind::Interrupted.into());
        }
        self.ready();
        Ok(())
    }

    #[cfg(target_os = "linux")]
    pub(super) fn input_snapshot(&self) -> Result<(Vec<u8>, bool), ShellEffectDenied> {
        self.with_input(|input| Ok((input.prefix().to_vec(), input.is_closed())))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_pending_input<T>(
        &self,
        prefix_bytes: usize,
        publish: impl FnOnce() -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        self.with_input(|input| {
            // Frames are nonempty and the prefix only grows. EOF never changes its length.
            if input.is_closed() || input.prefix().len() != prefix_bytes {
                return Err(ShellEffectDenied::Stale);
            }
            publish()
        })
    }

    #[cfg(target_os = "linux")]
    fn with_input<T>(
        &self,
        inspect: impl FnOnce(&ShellPipe) -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        let fence = self.try_fence()?;
        if self.cancellation_requested() || self.phase.load(Ordering::Acquire) != RUNNING {
            return Err(ShellEffectDenied::Stale);
        }
        inspect(fence.input.as_ref().ok_or(ShellEffectDenied::NotWritable)?)
    }

    #[cfg(all(test, target_os = "linux"))]
    pub(crate) fn input_progress_for_test(&self) -> Result<(usize, bool), ShellEffectDenied> {
        self.input_snapshot()
            .map(|(prefix, closed)| (prefix.len(), closed))
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn has_explicit_eof(&self) -> bool {
        self.explicit_eof.load(Ordering::Acquire)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn commit_input(
        &self,
        prefix_bytes: usize,
        deadline: std::time::Instant,
        account_expiry: Option<std::time::SystemTime>,
        attempt_cancel: &CancellationToken,
        action: ShellInputAction,
    ) -> Result<ShellEffectResult, ShellEffectDenied> {
        let mut fence = self.try_fence()?;
        if attempt_cancel.is_cancelled()
            || std::time::Instant::now() >= deadline
            || account_expiry.is_some_and(|expiry| std::time::SystemTime::now() >= expiry)
        {
            return Err(ShellEffectDenied::Expired);
        }
        if matches!(action, ShellInputAction::ObserveClosed) && self.has_explicit_eof() {
            return Ok(ShellEffectResult::AlreadyClosed);
        }
        if self.cancellation_requested() || self.phase.load(Ordering::Acquire) != RUNNING {
            return Err(ShellEffectDenied::Stale);
        }
        let input = fence.input.as_mut().ok_or(ShellEffectDenied::NotWritable)?;
        if input.prefix().len() != prefix_bytes {
            return Err(ShellEffectDenied::Stale);
        }
        let effect = input.apply(action)?;
        if effect == ShellEffectResult::Closed {
            self.explicit_eof.store(true, Ordering::Release);
        }
        if effect == ShellEffectResult::Ambiguous {
            self.cancel.cancel();
            fence.discard_input();
        }
        Ok(effect)
    }

    /// Retire input when the native wait ends, without yet publishing a
    /// terminal state. Strict jobs still owe proof that the group is empty.
    #[cfg(target_os = "linux")]
    pub(crate) fn retire_input(&self) {
        self.spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .discard_input();
    }

    /// Called only after the driver has observed exit and completed its
    /// teardown contract (direct child or, for the strict profile, the group).
    pub(crate) fn reaped(&self, cancelled: bool) {
        let mut fence = self
            .spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if matches!(self.phase.load(Ordering::Acquire), REAPED | CANCELLED) {
            return;
        }
        fence.discard_input();
        let phase = if cancelled { CANCELLED } else { REAPED };
        self.phase.store(phase, Ordering::Release);
    }

    pub(crate) fn started(&self) -> bool {
        matches!(self.phase.load(Ordering::Acquire), RUNNING | REAPED)
    }

    pub(crate) fn settled(&self) -> bool {
        matches!(
            self.phase.load(Ordering::Acquire),
            PREPARING | REAPED | CANCELLED
        )
    }

    pub(crate) fn stopped(&self) -> bool {
        self.phase.load(Ordering::Acquire) == CANCELLED
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use crate::sandbox::shell_input::{nonblocking_test_pipe, JsonlFrame};
    use std::io::{ErrorKind, Read};
    use std::time::{Duration, Instant};

    #[test]
    fn retired_input_rejects_first_late_descriptor() {
        let (mut reader, writer) = nonblocking_test_pipe();
        let job = ShellLifecycle::default();
        job.spawn(|| Ok(())).unwrap();
        job.retire_input();
        assert_eq!(
            job.ready_with_input(writer).unwrap_err().kind(),
            ErrorKind::Interrupted
        );
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
        assert!(job.input_snapshot().is_err());
        assert!(!job.settled());
    }

    #[test]
    fn cancel_fences_before_close() {
        let (mut reader, writer) = nonblocking_test_pipe();
        let job = ShellLifecycle::default();
        job.spawn(|| Ok(())).unwrap();
        job.ready_with_input(writer).unwrap();
        let (prefix, _) = job.input_snapshot().unwrap();
        let queued =
            ShellInputAction::Write(JsonlFrame::from_record(&serde_json::Value::Null).unwrap());
        job.request_cancel();
        job.request_cancel();
        assert_eq!(job.input_snapshot(), Err(ShellEffectDenied::Stale));
        // Retirement may still hold the fence after cancellation has returned.
        let retirement = job.spawn_fence.lock().unwrap();
        assert!(matches!(job.live_guard(), Err(ShellEffectDenied::Stale)));
        assert_eq!(job.input_snapshot(), Err(ShellEffectDenied::Stale));
        for action in [queued, ShellInputAction::Close] {
            assert_eq!(
                job.commit_input(
                    prefix.len(),
                    Instant::now() + Duration::from_secs(5),
                    None,
                    &CancellationToken::new(),
                    action
                ),
                Err(ShellEffectDenied::Stale)
            );
        }
        drop(retirement);
        assert_eq!(
            reader.read(&mut [0]).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        job.retire_input();
        job.retire_input();
        assert_eq!(reader.read(&mut [0]).unwrap(), 0);
        assert!(!job.settled());
        job.reaped(true);
        job.reaped(false);
        assert!(job.stopped());

        let (mut late, writer) = nonblocking_test_pipe();
        let job = ShellLifecycle::default();
        job.dispatched_to_provider();
        job.request_cancel();
        assert_eq!(
            job.ready_with_input(writer).unwrap_err().kind(),
            ErrorKind::Interrupted
        );
        assert_eq!(job.input_snapshot(), Err(ShellEffectDenied::Stale));
        assert_eq!(
            late.read(&mut [0]).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        job.retire_input();
        assert_eq!(late.read(&mut [0]).unwrap(), 0);
    }
}
