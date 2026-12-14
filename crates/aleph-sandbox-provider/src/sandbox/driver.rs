//! `OsSandboxDriverTrait` — the seam between `WorkspaceSandbox` and OS-level seatbelt.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use aleph_sandbox_provider_ipc::{ExecutionMode, PreflightBlocker, PreflightOutcome};
use async_trait::async_trait;

use crate::sandbox::capabilities::SandboxCapabilities;
use crate::sandbox::command::{SandboxError, SandboxOutput};

/// OS-specific seatbelt / sandbox-exec profile bytes or handle.
///
/// `contents` carries the platform-native policy text (SBPL on macOS,
/// bwrap arg list on Linux, key=value lines on Windows).
///
/// `max_memory_mb`, when `Some`, is honored by the driver's `run` method:
/// - macOS / Linux: `setrlimit(RLIMIT_AS)` via `pre_exec` before spawn.
/// - Windows: `JOBOBJECT_EXTENDED_LIMIT_INFORMATION.ProcessMemoryLimit`.
///   Threaded through the profile (rather than re-parsed from `contents`)
///   so the run path does not depend on text round-tripping.
#[derive(Debug, Clone)]
pub struct OsSandboxProfile {
    pub contents: String,
    pub max_memory_mb: Option<u64>,
    /// SP-2 (Linux only): when `Some(json)`, the driver wraps the target
    /// program with `aleph-sandbox-provider sandbox-init --policy <json> --`
    /// inside the bwrap namespace, applying landlock + seccomp before
    /// the target executes. macOS / Windows leave as `None`.
    #[doc(hidden)]
    pub linux_init_policy: Option<String>,
    /// SP-3a (Windows only): when `Some(json)`, the driver wraps the
    /// target program with `aleph-sandbox-provider sandbox-init-windows --policy
    /// <json> --`, which applies a Chrome-pattern restricted token + Low
    /// integrity level before launching the target via
    /// `CreateProcessAsUserW`. Linux / macOS leave as `None`.
    #[doc(hidden)]
    pub windows_init_policy: Option<String>,
}

#[async_trait]
pub trait OsSandboxDriverTrait: Send + Sync + 'static {
    /// Platform identifier in the form `"os/mechanism"` (e.g. `"macos/seatbelt"`,
    /// `"linux/bwrap"`, `"windows/token"`).
    fn platform(&self) -> &'static str;

    /// Whether the sandbox mechanism is available on the current host.
    fn is_supported(&self) -> bool;

    /// Reject known missing prerequisites; success does not certify native launch.
    fn execution_preflight(&self) -> Result<(), SandboxError> {
        if self.is_supported() {
            Ok(())
        } else {
            Err(SandboxError::BackendUnavailable {
                platform: self.platform(),
                reason: "required platform or sandbox executable was not found".into(),
            })
        }
    }

    fn configured_policy_blocker(&self) -> Option<PreflightBlocker> {
        None
    }

    fn mode_preflight(&self, mode: ExecutionMode) -> PreflightOutcome {
        if let Some(blocker) = self.configured_policy_blocker() {
            return PreflightOutcome::Blocked(blocker);
        }
        if self.execution_preflight().is_err() {
            return PreflightOutcome::Blocked(PreflightBlocker::BackendUnavailable);
        }
        match mode {
            ExecutionMode::GitObjectType if !self.git_object_type_preflight() => {
                PreflightOutcome::Blocked(PreflightBlocker::GitObjectTypePrerequisites)
            }
            ExecutionMode::Managed if self.managed_spawn_preflight().is_err() => {
                PreflightOutcome::Blocked(PreflightBlocker::ManagedPrerequisites)
            }
            #[cfg(target_os = "linux")]
            ExecutionMode::FixedJsonl if !self.can_run_fixed_jsonl() => {
                PreflightOutcome::Blocked(PreflightBlocker::FixedJsonlPrerequisites)
            }
            _ => PreflightOutcome::PreconditionsChecked,
        }
    }

    fn git_object_type_preflight(&self) -> bool {
        false
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    fn spawn_git_object_type(
        &self,
        _root: &Path,
        _repository: &std::fs::File,
        _stdin: std::fs::File,
        _terminal: bool,
        _lifecycle: &super::shell_lifecycle::ShellLifecycle,
    ) -> Result<super::managed::ManagedChild, SandboxError> {
        Err(SandboxError::UnsupportedPolicy {
            platform: self.platform(),
            feature: "git_object_type".into(),
            reason: "fixed Git isolation is unavailable".into(),
        })
    }

    fn profile_for(
        &self,
        capabilities: &SandboxCapabilities,
        cwd: &Path,
    ) -> Result<OsSandboxProfile, SandboxError>;

    /// Substrings **this backend and only this backend** writes into a
    /// sandboxed process's stderr when *it* refused an effect: EPERM's
    /// "Operation not permitted" under seatbelt, EACCES / EROFS under
    /// bwrap + landlock, "Access is denied" under a restricted token.
    ///
    /// Never a union across backends: a union lets a consumer report a denial
    /// in a dialect the running backend cannot produce. Declare entries
    /// lowercase — [`crate::sandbox::command::SandboxDenialHint::detect`]
    /// matches case-insensitively and quotes the entry verbatim.
    ///
    /// Defaulted to `&[]` so a driver with no dialect to declare — every test
    /// double, and any future backend before its dialect is observed — stays
    /// silent instead of guessing.
    fn denial_signatures(&self) -> &'static [&'static str] {
        &[]
    }

    /// Spawn a long-lived child the caller keeps ownership of (managed
    /// companion). Default: unsupported. A driver may only implement this when
    /// the process it spawns IS the service process; a wrapper/init process in
    /// between (Windows `sandbox-init-windows`, Linux bwrap) must refuse.
    ///
    /// Single-process contract: the owner reaps the service PID only and no
    /// process-tree kill exists, so the profile reaching here has
    /// `process.allow_fork == false` (`Sandbox::spawn_managed` refuses
    /// otherwise) and the driver must not let the service fork around it.
    async fn spawn_managed(
        &self,
        _program: &str,
        _args: &[String],
        _env: &HashMap<String, String>,
        _cwd: &Path,
        _profile: &OsSandboxProfile,
        _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
    ) -> Result<crate::sandbox::managed::ManagedChild, SandboxError> {
        self.managed_spawn_preflight()?;
        Err(SandboxError::Other(
            "driver advertises managed spawn but does not implement it".into(),
        ))
    }

    /// Cheap, side-effect-free answer to "can this driver ever hand the live
    /// service child to an owner?" - asked BEFORE any approval card is raised.
    fn managed_spawn_preflight(&self) -> Result<(), SandboxError> {
        Err(SandboxError::UnsupportedPolicy {
            platform: self.platform(),
            feature: "managed_spawn".into(),
            reason: "this sandbox driver cannot hand the live service child to an owner".into(),
        })
    }

    /// Drivers opt in only if they report spawn and reaping on the `run` path.
    fn supports_shell_lifecycle(&self) -> bool {
        false
    }

    #[cfg(target_os = "linux")]
    #[doc(hidden)]
    fn can_run_fixed_jsonl(&self) -> bool {
        false
    }

    /// Separate native contract for the fixed record consumer. A driver must
    /// not emulate this through ordinary stdin or downgrade its process scope.
    #[cfg(target_os = "linux")]
    #[doc(hidden)]
    async fn run_fixed_jsonl(
        &self,
        _workspace: &std::fs::File,
        _profile: &OsSandboxProfile,
        _timeout: Duration,
        _max_output_bytes: usize,
        _lifecycle: &super::shell_lifecycle::ShellLifecycle,
    ) -> Result<SandboxOutput, SandboxError> {
        Err(SandboxError::UnsupportedPolicy {
            platform: self.platform(),
            feature: "jsonl_inspect".into(),
            reason: "this driver cannot prove a dedicated consumer and group teardown".into(),
        })
    }

    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<&[u8]>,
        cwd: &Path,
        profile: &OsSandboxProfile,
        timeout: Duration,
        max_output_bytes: usize,
        lifecycle: Option<&super::shell_lifecycle::ShellLifecycle>,
    ) -> Result<SandboxOutput, SandboxError>;
}
