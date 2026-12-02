//! Managed (long-lived, owner-held) child execution seam.
//!
//! `Sandbox::execute` is one-shot: it spawns, drains and reaps inside one call,
//! so the child can never be handed to a supervisor. A managed companion needs
//! the opposite - the owner keeps the live `Child` (stdin for the launch
//! secret, stdout for the ready report, `wait` for the real exit). That must
//! NOT become a way around the sandbox, so this seam is deliberately narrow:
//!
//! * [`Sandbox::spawn_managed`](crate::sandbox::Sandbox::spawn_managed) runs the SAME admission pass as
//!   `execute` (hooks, cwd containment, approval request, second cwd
//!   revalidation, proxy/DNS, profile generation) before any spawn;
//! * the OS driver, not the caller, builds the `Command`
//!   ([`OsSandboxDriverTrait::spawn_managed`](crate::sandbox::OsSandboxDriverTrait::spawn_managed));
//! * a managed service is ONE process. The supervisor kills and waits for the
//!   service PID only; there is no process-tree kill, so descendants of a
//!   forked child could outlive a "confirmed" stop. `spawn_managed` therefore
//!   refuses any command whose capabilities allow fork/subprocesses
//!   (`UnsupportedPolicy { feature: "managed_spawn_fork" }`), before approval
//!   and again on the prepared command. Denying fork at the OS level is the
//!   driver's job (macOS seatbelt emits `(deny process-fork)` when
//!   `allow_fork == false`; that denial has not been verified on a real macOS
//!   host from this change). Linux and Windows refuse managed spawns anyway;
//!   this is a single-process contract, not a tree-kill guarantee;
//! * a driver whose wrapper process is not the service process (Windows
//!   `sandbox-init-windows`, Linux bwrap/init) refuses with
//!   `SandboxError::UnsupportedPolicy` instead of reporting a wrapper PID as
//!   the service PID. Disabling the restricted token to dodge that is not an
//!   option.

use std::any::Any;

use async_trait::async_trait;
use tokio::io::{AsyncRead, AsyncWrite};

#[cfg(test)]
use crate::sandbox::command::SandboxError;

/// Owner-side write end of the service's stdin pipe.
pub type ManagedStdin = Box<dyn AsyncWrite + Send + Unpin>;
/// Owner-side read end of the service's stdout / stderr pipe.
pub type ManagedOutput = Box<dyn AsyncRead + Send + Unpin>;

/// The three pipes of a managed service. Each is handed out once.
#[derive(Default)]
pub struct ManagedStdio {
    pub stdin: Option<ManagedStdin>,
    pub stdout: Option<ManagedOutput>,
    pub stderr: Option<ManagedOutput>,
}

/// How the service process ended, as observed by [`ManagedProcess::wait`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ManagedExit {
    /// OS exit code, `None` when the platform reports none (Unix signal).
    pub code: Option<i32>,
}

impl ManagedExit {
    #[must_use]
    pub const fn success(&self) -> bool {
        matches!(self.code, Some(0))
    }
}

/// A live managed service process, independent of how the OS driver spawned
/// it (a `tokio::process::Child` on macOS, a raw process handle inside a Job
/// Object on Windows).
///
/// Contract every implementation keeps:
/// * [`Self::service_pid`] is the PID of the SERVICE process itself - never a
///   wrapper, launcher or shell in between;
/// * [`Self::wait`] returns only after the OS reports that process exited (and,
///   where the driver confines it, after that confinement is torn down), so a
///   caller that marks "reaped" after `wait` returns never lies;
/// * [`Self::start_kill`] only requests termination; the exit is still
///   observed through `wait`.
#[async_trait]
pub trait ManagedProcess: Send {
    fn service_pid(&self) -> u32;
    /// Hand out the pipes. Later calls return empty slots.
    fn take_stdio(&mut self) -> ManagedStdio;
    fn start_kill(&mut self) -> std::io::Result<()>;
    async fn wait(&mut self) -> std::io::Result<ManagedExit>;
}

/// What an OS driver hands back: the live service process.
pub struct ManagedChild {
    /// Live service; its `service_pid()` is the PID the driver vouches for.
    pub process: Box<dyn ManagedProcess>,
    /// Resources that must outlive the child (e.g. profile temp file).
    pub keepalive: Option<Box<dyn Any + Send>>,
}

/// A managed spawn after sandbox admission. `keepalive` holds the driver's
/// resources plus the managed network proxy guard; drop it only after
/// `process.wait()` returned.
pub struct ManagedSpawn {
    pub process: Box<dyn ManagedProcess>,
    pub keepalive: Vec<Box<dyn Any + Send>>,
}

/// [`ManagedProcess`] over a directly spawned `tokio::process::Child`, for
/// drivers whose spawned child IS the service (macOS `sandbox-exec` execs the
/// target in place).
#[cfg(test)]
pub struct TokioManagedProcess {
    child: tokio::process::Child,
    service_pid: u32,
}

#[cfg(test)]
impl TokioManagedProcess {
    /// Fails when the child has no PID (already reaped), so a zero or stale
    /// PID can never be reported as the service PID.
    pub fn new(child: tokio::process::Child) -> Result<Self, SandboxError> {
        let service_pid = child
            .id()
            .ok_or_else(|| SandboxError::ExecutionFailed("spawned child reported no pid".into()))?;
        Ok(Self { child, service_pid })
    }
}

#[cfg(test)]
#[async_trait]
impl ManagedProcess for TokioManagedProcess {
    fn service_pid(&self) -> u32 {
        self.service_pid
    }

    fn take_stdio(&mut self) -> ManagedStdio {
        ManagedStdio {
            stdin: self.child.stdin.take().map(|p| Box::new(p) as ManagedStdin),
            stdout: self
                .child
                .stdout
                .take()
                .map(|p| Box::new(p) as ManagedOutput),
            stderr: self
                .child
                .stderr
                .take()
                .map(|p| Box::new(p) as ManagedOutput),
        }
    }

    fn start_kill(&mut self) -> std::io::Result<()> {
        self.child.start_kill()
    }

    async fn wait(&mut self) -> std::io::Result<ManagedExit> {
        let status = self.child.wait().await?;
        Ok(ManagedExit {
            code: status.code(),
        })
    }
}
