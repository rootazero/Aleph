//! Sandbox — "where to execute" abstraction, orthogonal to Tools.
//!
//! Exec-class tools hold Arc`&lt;dyn Sandbox&gt;` and call sandbox.execute(cmd)
//! instead of `Command::new`(...). `WorkspaceSandbox` provisions
//! ~/.`aleph/workspaces/{session_id`}/ lazily and drives macOS seatbelt
//! through `OsSandboxDriver`.
//!
//! See: docs/superpowers/specs/2026-04-19-sandbox-workspace-design.md

#[cfg(target_os = "linux")]
use std::sync::Arc;

use async_trait::async_trait;

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod atomic_pipe;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
pub(crate) use atomic_pipe::tests::assert_revocation_blocks_pipe;
pub mod automation_log;
pub mod capabilities;
pub mod command;
pub mod command_policy;
pub mod community;
pub mod config;
pub mod context;
pub mod denial_logger;
pub mod deny_globs;
pub(crate) mod dns;
pub mod driver;
pub mod exec_approval;
pub mod factory;
#[cfg(all(test, target_os = "linux"))]
mod fixed_jsonl_provider_tests;
pub mod hooks;
pub mod live_tail;
pub mod managed;
pub mod policy;
pub mod protected_paths;
pub mod provider;
pub mod proxy;
pub mod rate_limit;
pub mod resource_governor;
pub mod scrub;
pub mod security_kernel_hook;
#[cfg(target_os = "linux")]
pub(crate) mod shell_input;
pub mod shell_lifecycle;
#[cfg(target_os = "linux")]
pub(crate) mod shell_policy;
pub(crate) mod shell_workspace;
pub mod summary;
pub mod workspace;
pub mod worktree;

pub use capabilities::{NetworkPolicy, SandboxCapabilities};
pub use command::{SandboxCommand, SandboxDenialHint, SandboxError, SandboxOutput};
pub use command_policy::{CommandPolicy, CommandPolicyHook};
pub use config::SandboxConfig;
pub use context::{current_justification, current_session};
pub use driver::{ExecutionPolicy, OsSandboxDriverTrait};
pub use factory::{build_sandbox, build_server_sandbox, build_workspace_sandbox, NoopSandbox};
pub use hooks::{SandboxHookContext, SandboxHookResult, SandboxHooks};
pub use live_tail::{LiveSnapshot, LiveStream, LiveTail};
#[cfg(target_os = "linux")]
pub use shell_policy::ShellPolicy;
pub use shell_workspace::ShellWorkspace;

pub use summary::{NetworkState, PolicyTier, SandboxSummary};
pub use worktree::{WorktreeError, WorktreeHandle};

/// Created only by the ordinary foreground tool path. Native defaults are lazy.
pub struct ForegroundCommand<'a> {
    pub(crate) command: SandboxCommand,
    pub(crate) mode: aleph_slot_api::sandbox::Mode,
    pub(crate) pass_env: &'a [String],
}

pub struct ForegroundResult {
    pub(crate) output: Result<SandboxOutput, SandboxError>,
    pub(crate) report: Option<String>,
}

impl From<Result<SandboxOutput, SandboxError>> for ForegroundResult {
    fn from(output: Result<SandboxOutput, SandboxError>) -> Self {
        Self {
            output,
            report: None,
        }
    }
}

#[async_trait]
pub trait Sandbox: Send + Sync + 'static {
    async fn execute(&self, command: SandboxCommand) -> Result<SandboxOutput, SandboxError>;

    async fn execute_foreground(&self, request: ForegroundCommand<'_>) -> ForegroundResult {
        self.execute(request.into_native()).await.into()
    }

    fn check_native_mode(&self, _mode: &'static str) -> Result<(), SandboxError> {
        Ok(())
    }

    /// Reserve a new explicit automation log in the current authorized workspace.
    async fn open_automation_log(
        &self,
        _path: std::path::PathBuf,
    ) -> Result<automation_log::AutomationLog, SandboxError> {
        Err(SandboxError::CapabilityDenied {
            reason: "secure automation logs are unavailable in this sandbox".into(),
        })
    }

    /// A sandbox must opt in rather than silently ignore a cancellation contract.
    async fn execute_controlled(
        &self,
        _command: SandboxCommand,
        _lifecycle: &shell_lifecycle::ShellLifecycle,
    ) -> Result<SandboxOutput, SandboxError> {
        Err(SandboxError::UnsupportedPolicy {
            platform: "sandbox",
            feature: "shell_lifecycle".into(),
            reason: "this sandbox cannot supervise a continuable shell command".into(),
        })
    }

    /// Codex-inspired prompt surfacing — returns the active sandbox posture
    /// for injection into the LLM system prompt. Default `None` keeps
    /// mock / no-op implementations silent. See [`SandboxSummary`].
    fn summary(&self) -> Option<SandboxSummary> {
        None
    }

    /// Check whether the configured fixed JSONL route can be offered.
    #[cfg(target_os = "linux")]
    fn can_run_fixed_jsonl(&self, _config: &crate::Config) -> bool {
        false
    }

    /// Capture the compiled input policy for this fixed JSONL route.
    #[cfg(target_os = "linux")]
    fn fixed_jsonl_policy(&self) -> Option<Arc<ShellPolicy>> {
        None
    }

    #[cfg(target_os = "linux")]
    async fn execute_fixed_jsonl(
        &self,
        _command: SandboxCommand,
        _workspace: &ShellWorkspace,
        _control: &shell_lifecycle::ShellLifecycle,
        _deadline: tokio::time::Instant,
    ) -> Result<SandboxOutput, SandboxError> {
        Err(SandboxError::CapabilityDenied {
            reason: "fixed JSONL sandbox is unavailable".into(),
        })
    }

    /// Check managed execution support before requesting any approval.
    fn terminal_adapters(&self) -> Vec<aleph_sandbox_provider_ipc::capabilities::TerminalAdapter> {
        Vec::new()
    }

    fn can_run_git(&self, _root: &std::path::Path) -> bool {
        false
    }

    async fn prepare_git(
        &self,
        _workspace: &ShellWorkspace,
        _session: crate::session::service::SessionId,
        _timeout: std::time::Duration,
    ) -> Result<workspace::PreparedGit, SandboxError> {
        Err(SandboxError::Disabled)
    }

    fn managed_preflight(&self) -> Result<(), SandboxError> {
        Err(managed_spawn_unsupported())
    }

    /// Admit the command and return the live child to its supervisor.
    /// The supervisor supplies stdin through the returned pipe.
    async fn spawn_managed(
        &self,
        _command: SandboxCommand,
    ) -> Result<managed::ManagedSpawn, SandboxError> {
        Err(managed_spawn_unsupported())
    }
}

fn managed_spawn_unsupported() -> SandboxError {
    SandboxError::UnsupportedPolicy {
        platform: "sandbox",
        feature: "managed_spawn".into(),
        reason: "this sandbox has no managed spawn".into(),
    }
}

/// Test helpers exposed under `#[cfg(test)]` so unit tests across the crate
/// can stand up lightweight `Arc<dyn Sandbox>` fixtures without wiring the
/// real `WorkspaceSandbox` + OS driver stack. Task 8 consumers use
/// `MockSandbox` to verify exec-class tools route through the sandbox seam.
#[cfg(test)]
pub mod test_util {
    use std::sync::Arc;

    use tokio::sync::Mutex;

    use super::*;

    /// Records every `SandboxCommand` it receives and returns a canned
    /// `SandboxOutput`. `calls` is exposed for assertions; `response` is
    /// immutable once constructed.
    pub struct MockSandbox {
        pub calls: Mutex<Vec<SandboxCommand>>,
        pub response: SandboxOutput,
    }

    impl MockSandbox {
        pub fn new(response: SandboxOutput) -> Arc<Self> {
            Arc::new(Self {
                calls: Mutex::new(Vec::new()),
                response,
            })
        }
    }

    #[async_trait]
    impl Sandbox for MockSandbox {
        async fn execute(&self, cmd: SandboxCommand) -> Result<SandboxOutput, SandboxError> {
            self.calls.lock().await.push(cmd);
            Ok(self.response.clone())
        }

        async fn execute_controlled(
            &self,
            cmd: SandboxCommand,
            control: &shell_lifecycle::ShellLifecycle,
        ) -> Result<SandboxOutput, SandboxError> {
            if control.cancellation_requested() {
                return Err(control.cancel_before_spawn());
            }
            self.execute(cmd).await
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;

    #[test]
    fn sandbox_trait_is_object_safe() {
        // Exercises trait object assembly via the shared NoopSandbox stub
        // exported from `factory`. Task 6 provides the real WorkspaceSandbox.
        let _sandbox: Arc<dyn Sandbox> = Arc::new(NoopSandbox);
    }
}
