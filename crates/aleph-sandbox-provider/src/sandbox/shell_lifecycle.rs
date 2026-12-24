use std::sync::{
    atomic::{AtomicU8, Ordering},
    Mutex, OnceLock,
};

use aleph_sandbox_provider_ipc::{
    queue::Outbound, ExecutionId, NativeExecutionEvidence, SandboxEvent,
};
use tokio_util::sync::CancellationToken;

use super::SandboxError;

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod launch_tests;

const PREPARING: u8 = 0;
const SPAWNED: u8 = 1;
const RUNNING: u8 = 2;
const REAPED: u8 = 3;
const CANCELLED: u8 = 4;
const CANCELLED_BEFORE_SPAWN: u8 = 5;

pub struct Reports {
    pub id: ExecutionId,
    pub deadline: tokio::time::Instant,
    pub observe_native: bool,
    pub out: Outbound<SandboxEvent>,
    pub disconnected: CancellationToken,
    #[cfg(target_os = "linux")]
    pub descriptors: std::sync::Arc<
        tokio::sync::Mutex<
            std::sync::Arc<aleph_sandbox_provider_ipc::workspace_fd::DescriptorSocket>,
        >,
    >,
}

#[derive(Default)]
pub struct ShellLifecycle {
    cancel: CancellationToken,
    spawn_fence: Mutex<()>,
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    confirmation: OnceLock<Mutex<Option<std::os::unix::net::UnixStream>>>,
    phase: AtomicU8,
    reports: Option<Reports>,
    native: OnceLock<NativeExecutionEvidence>,
    #[cfg(target_os = "linux")]
    input_closed: CancellationToken,
}

impl ShellLifecycle {
    pub fn reporting(reports: Reports) -> Self {
        Self {
            reports: Some(reports),
            ..Self::default()
        }
    }

    pub fn observes_native(&self) -> bool {
        self.reports
            .as_ref()
            .is_some_and(|reports| reports.observe_native)
    }

    pub fn observe_native(&self, evidence: NativeExecutionEvidence) {
        if self.observes_native() {
            let _ = self.native.set(evidence);
        }
    }

    pub fn native_evidence(&self) -> Option<NativeExecutionEvidence> {
        self.native.get().copied()
    }

    pub fn request_cancel(&self) {
        let _fence = self
            .spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        self.cancel.cancel();
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub(crate) fn terminal_write(
        &self,
        write: impl FnOnce() -> std::io::Result<usize>,
    ) -> std::io::Result<usize> {
        let _fence = self
            .spawn_fence
            .try_lock()
            .map_err(|_| std::io::Error::other("terminal unavailable"))?;
        if self.phase.load(Ordering::Acquire) != RUNNING
            || self.cancellation_requested()
            || self.reports.as_ref().is_some_and(|r| {
                r.disconnected.is_cancelled() || tokio::time::Instant::now() >= r.deadline
            })
        {
            return Err(std::io::Error::other("terminal retired"));
        }
        write()
    }

    pub fn cancellation_requested(&self) -> bool {
        self.cancel.is_cancelled()
    }

    pub async fn cancelled(&self) {
        self.cancel.cancelled().await;
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    pub fn require_spawn_confirmation(&self, endpoint: std::os::unix::net::UnixStream) {
        self.confirmation
            .set(Mutex::new(Some(endpoint)))
            .expect("one endpoint per lifecycle");
    }

    pub fn spawn<T>(
        &self,
        spawn: impl FnOnce() -> Result<T, SandboxError>,
    ) -> Result<T, SandboxError> {
        if self.cancellation_requested() {
            return Err(self.cancel_before_spawn());
        }
        if self
            .reports
            .as_ref()
            .is_some_and(|reports| reports.deadline <= tokio::time::Instant::now())
        {
            return Err(SandboxError::Timeout {
                elapsed_ms: 0,
                partial_stdout: Vec::new(),
                partial_stderr: Vec::new(),
                drain_incomplete: false,
            });
        }
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        let mut confirmation = if let Some(slot) = self.confirmation.get() {
            let denied = || SandboxError::CapabilityDenied {
                reason: "live Shell source did not confirm process creation".into(),
            };
            let mut endpoint = slot
                .lock()
                .map_err(|_| denied())?
                .take()
                .ok_or_else(denied)?;
            let remaining = self
                .remaining(aleph_sandbox_provider_ipc::workspace_fd::SPAWN_CONFIRMATION_TIMEOUT);
            let expires = std::time::Instant::now() + remaining;
            if !aleph_sandbox_provider_ipc::workspace_fd::request_spawn(&mut endpoint, remaining) {
                return Err(denied());
            }
            Some((endpoint, expires))
        } else {
            None
        };
        // Cancellation may win while Core checks the live source. Acknowledge
        // even a cancelled attempt so the connection can serve the next job.
        let _fence = self
            .spawn_fence
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some((endpoint, expires)) = &mut confirmation {
            use std::io::Read;
            // A grant can expire or its issuer can disappear while we wait
            // for the fence. Only a live, otherwise silent socket is valid.
            if endpoint.set_nonblocking(true).is_err()
                || !matches!(endpoint.read(&mut [0]), Err(e) if e.kind() == std::io::ErrorKind::WouldBlock)
                || std::time::Instant::now() >= *expires
            {
                return Err(SandboxError::CapabilityDenied {
                    reason: "live Shell confirmation retired before process creation".into(),
                });
            }
        }
        let result = if self.cancellation_requested()
            || self.reports.as_ref().is_some_and(|r| {
                r.disconnected.is_cancelled() || tokio::time::Instant::now() >= r.deadline
            }) {
            Err(self.cancel_before_spawn())
        } else {
            spawn()
        };
        #[cfg(any(target_os = "linux", target_os = "macos"))]
        if let Some((mut endpoint, _)) = confirmation {
            // An acknowledgement failure must never drop a successfully created child.
            use std::io::Write;
            let _ = endpoint.write_all(b"D");
        }
        let child = result?;
        self.phase.store(SPAWNED, Ordering::Release);
        Ok(child)
    }

    pub fn remaining(&self, timeout: std::time::Duration) -> std::time::Duration {
        self.reports.as_ref().map_or(timeout, |reports| {
            timeout.min(
                reports
                    .deadline
                    .saturating_duration_since(tokio::time::Instant::now()),
            )
        })
    }

    pub fn cancel_before_spawn(&self) -> SandboxError {
        self.phase.store(CANCELLED_BEFORE_SPAWN, Ordering::Release);
        SandboxError::ExecutionFailed("shell launch cancelled".into())
    }

    pub async fn ready(&self) {
        self.phase.store(RUNNING, Ordering::Release);
        if let Some(reports) = &self.reports {
            tokio::select! {
                _ = self.cancelled() => {},
                _ = reports.disconnected.cancelled() => {},
                _ = tokio::time::sleep_until(reports.deadline) => {},
                _ = reports.out.control.send(SandboxEvent::Ready { id: reports.id, service_pid: None }) => {},
            }
        }
    }

    #[cfg(target_os = "linux")]
    pub async fn ready_with_input(&self, writer: std::fs::File) -> std::io::Result<()> {
        use aleph_sandbox_provider_ipc::workspace_fd::RecordKind;
        let interrupted =
            || std::io::Error::new(std::io::ErrorKind::Interrupted, "shell not starting");
        let reports = self
            .reports
            .as_ref()
            .ok_or_else(|| std::io::Error::other("missing fixed stdin descriptor route"))?;
        let send = async {
            let descriptors = reports.descriptors.lock().await;
            let permit = reports
                .out
                .control
                .reserve()
                .await
                .map_err(std::io::Error::other)?;
            let _fence = self
                .spawn_fence
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            if self.cancellation_requested() || self.phase.load(Ordering::Acquire) != SPAWNED {
                return Err(interrupted());
            }
            descriptors.send(RecordKind::FixedStdin, reports.id, &writer)?;
            drop(writer);
            self.phase.store(RUNNING, Ordering::Release);
            permit.send(SandboxEvent::Ready {
                id: reports.id,
                service_pid: None,
            });
            Ok(())
        };
        tokio::select! {
            biased;
            _ = self.cancelled() => Err(interrupted()),
            _ = reports.disconnected.cancelled() => Err(interrupted()),
            _ = tokio::time::sleep_until(reports.deadline) => Err(std::io::Error::new(std::io::ErrorKind::TimedOut, "fixed stdin readiness deadline elapsed")),
            result = send => result,
        }
    }

    #[cfg(target_os = "linux")]
    pub fn acknowledge_input_closed(&self) {
        self.input_closed.cancel();
    }

    #[cfg(target_os = "linux")]
    pub async fn retire_input(&self) {
        let Some(reports) = &self.reports else {
            return;
        };
        let retirement = async {
            reports
                .out
                .control
                .send(SandboxEvent::InputRetired { id: reports.id })
                .await
                .map_err(std::io::Error::other)?;
            tokio::time::timeout(
                std::time::Duration::from_millis(500),
                self.input_closed.cancelled(),
            )
            .await
            .map_err(std::io::Error::other)
        };
        tokio::select! {
            _ = reports.disconnected.cancelled() => {},
            receipt = retirement => {
                if receipt.is_err() { reports.disconnected.cancel(); }
            }
        }
    }

    pub fn reaped(&self, cancelled: bool) {
        self.phase.store(
            if cancelled { CANCELLED } else { REAPED },
            Ordering::Release,
        );
    }

    #[cfg(test)]
    pub fn started(&self) -> bool {
        matches!(self.phase.load(Ordering::Acquire), RUNNING | REAPED)
    }

    pub fn settled(&self) -> bool {
        matches!(
            self.phase.load(Ordering::Acquire),
            PREPARING | REAPED | CANCELLED | CANCELLED_BEFORE_SPAWN
        )
    }

    pub fn was_spawned(&self) -> bool {
        matches!(
            self.phase.load(Ordering::Acquire),
            SPAWNED | RUNNING | REAPED | CANCELLED
        )
    }

    pub fn was_reaped(&self) -> bool {
        matches!(self.phase.load(Ordering::Acquire), REAPED | CANCELLED)
    }

    pub fn stopped(&self) -> bool {
        matches!(
            self.phase.load(Ordering::Acquire),
            CANCELLED | CANCELLED_BEFORE_SPAWN
        )
    }
}
