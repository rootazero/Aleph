//! `OsSandboxDriverTrait` — the seam between `WorkspaceSandbox` and OS-level seatbelt.

use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

use async_trait::async_trait;

use crate::sandbox::capabilities::SandboxCapabilities;
use crate::sandbox::command::{SandboxError, SandboxOutput};

/// Effective policy approved and finalized by Core before native execution.
#[derive(Debug, Clone)]
pub struct ExecutionPolicy {
    pub(crate) capabilities: SandboxCapabilities,
    pub(crate) root: std::path::PathBuf,
    pub(crate) dispatch_paths: Option<super::workspace::DispatchPaths>,
    pub(crate) provider_generation: Option<u64>,
}

impl ExecutionPolicy {
    /// Return the effective capabilities Core approved for this execution.
    pub fn capabilities(&self) -> &SandboxCapabilities {
        &self.capabilities
    }
}

#[async_trait]
pub trait OsSandboxDriverTrait: Send + Sync + 'static {
    /// Platform identifier in the form `"os/mechanism"` (e.g. `"macos/seatbelt"`,
    /// `"linux/bwrap"`, `"windows/token"`).
    fn platform(&self) -> &'static str;

    /// Whether the sandbox mechanism is available on the current host.
    fn is_supported(&self) -> bool;

    /// Read the driver's admission gate without preparing the backend.
    fn check_admission(&self) -> Result<(), SandboxError> {
        Ok(())
    }

    /// Reject known missing prerequisites; success does not certify native launch.
    fn execution_preflight(&self) -> Result<(), SandboxError> {
        self.check_admission()?;
        if self.is_supported() {
            Ok(())
        } else {
            Err(SandboxError::BackendUnavailable {
                platform: self.platform(),
                reason: "required platform or sandbox executable was not found".into(),
            })
        }
    }

    /// Wait for the owned backend after approval and before final path revalidation.
    async fn prepare_execution(&self) -> Result<Option<u64>, SandboxError> {
        Ok(None)
    }

    fn execution_policy(
        &self,
        capabilities: &SandboxCapabilities,
        cwd: &Path,
    ) -> Result<ExecutionPolicy, SandboxError> {
        Ok(ExecutionPolicy {
            capabilities: capabilities.clone(),
            root: cwd.to_owned(),
            dispatch_paths: None,
            provider_generation: None,
        })
    }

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
        _profile: &ExecutionPolicy,
        _timeout: Duration,
    ) -> Result<crate::sandbox::managed::ManagedChild, SandboxError> {
        self.managed_spawn_preflight()?;
        Err(SandboxError::Other(
            "driver advertises managed spawn but does not implement it".into(),
        ))
    }

    /// Cheap, side-effect-free answer to "can this driver ever hand the live
    /// service child to an owner?" - asked BEFORE any approval card is raised.
    fn terminal_adapters(&self) -> Vec<aleph_sandbox_provider_ipc::capabilities::TerminalAdapter> {
        Vec::new()
    }

    fn can_run_git(&self, _root: &std::path::Path) -> bool {
        false
    }

    fn prepare_git(
        self: std::sync::Arc<Self>,
        _policy: ExecutionPolicy,
        _timeout: Duration,
    ) -> Result<super::provider::GitLaunch, SandboxError> {
        Err(SandboxError::Disabled)
    }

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
        _profile: &ExecutionPolicy,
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
        profile: &ExecutionPolicy,
        timeout: Duration,
        max_output_bytes: usize,
        lifecycle: Option<&super::shell_lifecycle::ShellLifecycle>,
    ) -> Result<SandboxOutput, SandboxError>;
}
