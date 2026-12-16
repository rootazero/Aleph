//! `WorkspaceSandbox` — lazy per-session workspace directory + capability enforcement.
//!
//! Implements the `Sandbox` trait by materializing the session's workspace
//! directory on first exec-class call and routing commands through the 6-step
//! pipeline:
//! 1. resolve session workspace (lazy create dir)
//! 2. validate cwd (None → workspace root; Some(p) must live under root)
//! 3. capability check: within baseline → pass; else consult granted cache then
//!    `ApprovalGate::request_approval_for_action`
//! 4. `OsSandboxDriverTrait::execution_policy`
//! 5. `OsSandboxDriverTrait::run`, then label the result with
//!    `SandboxDenialHint` if the driver's own denial dialect appears in stderr
//! 6. emit `capability_ledger` tracing audit record
//!
//! Step 2 is **two-phase**, not one-shot. Its verdict is only as fresh as the
//! instant it ran, and step 3's approval wait is unbounded and human-paced — a
//! sibling command writing in the same session workspace can swap a component
//! of the approved path for a symlink while the card sits on someone's screen.
//! So if — and only if — step 3 actually awaited a human, containment is
//! re-established by `revalidate_cwd_containment` before step 4 uses the
//! path.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::RwLock;

use crate::sandbox::capabilities::{NetworkPolicy, SandboxCapabilities};
use crate::sandbox::command::{SandboxCommand, SandboxDenialHint, SandboxError, SandboxOutput};
use crate::sandbox::dns;
use crate::sandbox::driver::OsSandboxDriverTrait;
use crate::sandbox::exec_approval::denial_ledger;
use crate::sandbox::exec_approval::gate::{ApprovalGate, ApprovalOutcome};
use crate::sandbox::hooks::{SandboxHookContext, SandboxHookResult, SandboxHooks};
use crate::sandbox::Sandbox;
use crate::session::service::SessionId;

mod approval;
mod env;
mod path;
mod proxy;

pub use path::session_workspace_dir;

pub(crate) use approval::{format_capability_request, format_capability_summary};
pub(crate) use env::sandbox_env_tag;
pub(crate) use path::{normalize_path, session_key_to_filename};
use proxy::maybe_spawn_proxy;
pub(crate) use proxy::ActiveProxy;

/// Lazy per-session workspace + capability-aware sandbox implementation.
pub struct WorkspaceSandbox {
    workspace_root: PathBuf,
    sessions: Arc<RwLock<HashMap<(SessionId, PathBuf), Arc<SessionWorkspace>>>>,
    os_driver: Arc<dyn OsSandboxDriverTrait>,
    approval_gate: Arc<ApprovalGate>,
    default_timeout: Duration,
    max_output_bytes: usize,
    hooks: SandboxHooks,
    #[cfg(target_os = "linux")]
    shell_policy: Option<Arc<super::shell_policy::ShellPolicy>>,
}

/// Per-session workspace state: cwd on disk plus the capability baseline and
/// the cache of elevations the user already approved this session.
struct SessionWorkspace {
    cwd: PathBuf,
    baseline: SandboxCapabilities,
    granted_elevations: RwLock<HashSet<SandboxCapabilities>>,
}

impl WorkspaceSandbox {
    /// Construct a new `WorkspaceSandbox`. The `workspace_root` is the parent
    /// directory under which per-session workspaces are materialised lazily.
    pub fn new(
        workspace_root: PathBuf,
        os_driver: Arc<dyn OsSandboxDriverTrait>,
        approval_gate: Arc<ApprovalGate>,
        hooks: SandboxHooks,
    ) -> Self {
        Self {
            workspace_root,
            sessions: Arc::new(RwLock::new(HashMap::new())),
            os_driver,
            approval_gate,
            default_timeout: Duration::from_secs(60),
            max_output_bytes: 1024 * 1024, // 1 MB total budget (512 KB per stream)
            hooks,
            #[cfg(target_os = "linux")]
            shell_policy: None,
        }
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_shell_policy(
        mut self,
        policy: Option<super::shell_policy::ShellPolicy>,
    ) -> Self {
        self.shell_policy = policy.map(Arc::new);
        self
    }

    /// Override the default 60s per-command timeout.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.default_timeout = timeout;
        self
    }

    /// Override the default 1 MB combined stdout+stderr truncation budget.
    #[must_use]
    pub const fn with_max_output_bytes(mut self, max_output_bytes: usize) -> Self {
        self.max_output_bytes = max_output_bytes;
        self
    }

    /// The jail root for the calling context: the workspace THIS run was
    /// authorised to work in, else this session's own scratch directory.
    ///
    /// A gateway run publishes its effective workspace (project override, else
    /// the agent's `~/.aleph/workspaces/{agent_id}`) on
    /// [`EXEC_WORKSPACE`](crate::sandbox::context::EXEC_WORKSPACE), and it is
    /// the single answer to "where does a shell call land" — the same value the
    /// prompt advertises as `cwd=` and `RuntimeContext.working_dir` documents.
    /// The two used to disagree: the gateway injected its answer into the
    /// tool's `working_dir` argument while this jail was anchored on
    /// `workspaces/<hash(session)>`, and since a 32-hex directory is never an
    /// agent id — nor a project path — every shell call that omitted
    /// `working_dir` was refused "cwd outside workspace root".
    ///
    /// Absence keeps the historical hash directory, which is what every caller
    /// outside a run (cluster node file commands, direct callers, tests) gets.
    fn jail_root_for(
        &self,
        sid: &SessionId,
        workspace: Option<&super::context::ExecWorkspace>,
    ) -> PathBuf {
        workspace.map_or_else(
            || self.workspace_root.join(session_key_to_filename(sid)),
            |binding| binding.root().to_path_buf(),
        )
    }

    /// Resolve the per-session workspace, creating ordinary directories on first call.
    /// Idempotent — subsequent calls return the cached `Arc<SessionWorkspace>`.
    ///
    /// Keyed by `(session, root)`, not by session alone: one session can run
    /// under different authorised roots over its life (the operator repoints
    /// the project folder mid-conversation), and `granted_elevations` — the
    /// cache of capability escalations a human already approved — describes a
    /// root, not a session. Keying by session alone would hand a grant made for
    /// project A to a command running in project B, and would also pin the
    /// first root the session ever saw for the whole process lifetime.
    async fn for_session(
        &self,
        sid: &SessionId,
        cwd: PathBuf,
        owned: bool,
    ) -> Result<Arc<SessionWorkspace>, SandboxError> {
        // rust-doctor-disable-next-line excessive-clone
        let key = (sid.clone(), cwd.clone());

        // Fast path — already provisioned.
        if let Some(ws) = self.sessions.read().await.get(&key).cloned() {
            return Ok(ws);
        }

        // Slow path — take write lock, double-check, then create.
        let mut sessions = self.sessions.write().await;
        if let Some(ws) = sessions.get(&key).cloned() {
            return Ok(ws);
        }

        if !owned {
            tokio::fs::create_dir_all(&cwd)
                .await
                .map_err(|e| SandboxError::Io(format!("create workspace dir: {e}")))?;
        }

        let ws = Arc::new(SessionWorkspace {
            cwd,
            baseline: SandboxCapabilities::session_baseline(),
            granted_elevations: RwLock::new(HashSet::new()),
        });
        sessions.insert(
            key,
            // rust-doctor-disable-next-line excessive-clone
            ws.clone(),
        );
        Ok(ws)
    }
}

#[async_trait]
impl Sandbox for WorkspaceSandbox {
    fn summary(&self) -> Option<crate::sandbox::summary::SandboxSummary> {
        use crate::sandbox::summary::{NetworkState, PolicyTier, SandboxPosture, SandboxSummary};

        self.os_driver.check_admission().ok()?;
        let workspace = super::context::current_exec_workspace_binding();
        let root = match workspace.as_ref() {
            Some(binding) if binding.is_owned_worktree() => resolve_owned_root(binding.root()).ok(),
            Some(binding) => Some(binding.root().to_path_buf()),
            None => super::context::current_session().map(|sid| self.jail_root_for(&sid, None)),
        };
        Some(SandboxSummary {
            backend: self.os_driver.platform(),
            posture: SandboxPosture::Configured {
                tier: PolicyTier::WorkspaceWrite,
                network: NetworkState::from_policy(
                    &SandboxCapabilities::session_baseline().network,
                ),
            },
            writable_roots: root.into_iter().collect(),
            max_memory_mb: None,
            permission_profile_id: None,
        })
    }

    async fn execute(&self, cmd: SandboxCommand) -> Result<SandboxOutput, SandboxError> {
        self.execute_in_mode(cmd, WorkspaceExecution::Foreground)
            .await
    }

    async fn open_automation_log(
        &self,
        path: PathBuf,
    ) -> Result<super::automation_log::AutomationLog, SandboxError> {
        self.os_driver.check_admission()?;
        let session =
            super::context::current_session().ok_or_else(|| SandboxError::CapabilityDenied {
                reason: "automation log requires an active session".into(),
            })?;
        let workspace = super::context::current_exec_workspace_binding();
        if workspace
            .as_ref()
            .is_some_and(|binding| binding.is_owned_worktree())
        {
            return Err(SandboxError::CapabilityDenied {
                reason: "automation log cannot outlive an owned worktree".into(),
            });
        }
        let root = self.jail_root_for(&session, workspace.as_ref());
        self.for_session(&session, root.clone(), false).await?;
        super::automation_log::open(root, path)
            .await
            .map_err(|error| SandboxError::CapabilityDenied {
                reason: format!("automation log could not be created: {}", error.kind()),
            })
    }

    async fn execute_controlled(
        &self,
        cmd: SandboxCommand,
        lifecycle: &super::shell_lifecycle::ShellLifecycle,
    ) -> Result<SandboxOutput, SandboxError> {
        if !self.os_driver.supports_shell_lifecycle() {
            return Err(SandboxError::UnsupportedPolicy {
                platform: self.os_driver.platform(),
                feature: "shell_lifecycle".into(),
                reason: "this driver cannot supervise a continuable shell command".into(),
            });
        }
        self.execute_in_mode(cmd, WorkspaceExecution::Controlled(lifecycle))
            .await
    }

    #[cfg(target_os = "linux")]
    fn fixed_jsonl_policy(&self) -> Option<Arc<super::shell_policy::ShellPolicy>> {
        self.shell_policy.clone()
    }

    #[cfg(target_os = "linux")]
    fn can_run_fixed_jsonl(&self, config: &crate::Config) -> bool {
        self.shell_policy
            .as_ref()
            .is_some_and(|policy| policy.matches_config(config))
            && self.os_driver.can_run_fixed_jsonl()
    }

    #[cfg(target_os = "linux")]
    async fn execute_fixed_jsonl(
        &self,
        cmd: SandboxCommand,
        workspace: &super::shell_workspace::ShellWorkspace,
        control: &super::shell_lifecycle::ShellLifecycle,
        deadline: tokio::time::Instant,
    ) -> Result<SandboxOutput, SandboxError> {
        use super::shell_input::{JSONL_ARGS, JSONL_PROGRAM};

        if tokio::time::Instant::now() >= deadline {
            return Err(fixed_jsonl_startup_expired());
        }
        let workspace_binding = super::context::current_exec_workspace_binding();
        if self.shell_policy.is_none()
            || cmd.program != JSONL_PROGRAM
            || !cmd.args.iter().map(String::as_str).eq(JSONL_ARGS)
            || cmd.tool_name != "bash"
            || cmd.stdin.is_some()
            || !cmd.env.is_empty()
            || cmd.capabilities.spawn_subprocess
            || !cmd.capabilities.fs_read.is_empty()
            || !cmd.capabilities.fs_write.is_empty()
            || !matches!(cmd.capabilities.network, NetworkPolicy::None)
            || cmd.cwd.as_deref() != Some(workspace.path())
            || !workspace_binding.is_some_and(|binding| {
                !binding.is_owned_worktree()
                    && workspace.is_current(binding.root()).unwrap_or(false)
            })
        {
            return Err(SandboxError::CapabilityDenied {
                reason: "not the eligible fixed JSONL launch".into(),
            });
        }
        self.execute_in_mode(
            cmd,
            WorkspaceExecution::FixedJsonl {
                control,
                workspace,
                deadline,
            },
        )
        .await
    }

    fn terminal_adapters(&self) -> Vec<aleph_sandbox_provider_ipc::capabilities::TerminalAdapter> {
        self.os_driver.terminal_adapters()
    }

    fn can_run_git(&self, root: &std::path::Path) -> bool {
        self.os_driver.can_run_git(root)
    }

    async fn prepare_git(
        &self,
        workspace: &super::ShellWorkspace,
        session_id: crate::session::service::SessionId,
        timeout: std::time::Duration,
    ) -> Result<PreparedGit, SandboxError> {
        if !self.can_run_git(workspace.path())
            || !super::context::current_exec_workspace_binding().is_some_and(|binding| {
                !binding.is_owned_worktree()
                    && workspace.is_current(binding.root()).unwrap_or(false)
            })
        {
            return Err(SandboxError::CapabilityDenied {
                reason: "Git workspace binding or isolation policy changed".into(),
            });
        }
        let command = SandboxCommand {
            session_id,
            tool_name: "bash".into(),
            program: "git".into(),
            args: [
                "--no-replace-objects",
                "cat-file",
                "--batch-check=%(objecttype)",
            ]
            .map(String::from)
            .to_vec(),
            env: Default::default(),
            stdin: None,
            cwd: Some(workspace.path().to_owned()),
            capabilities: Default::default(),
            timeout: Some(timeout),
        };
        let mut confirmation = None;
        let prepared = self
            .prepare_command(command, None, Admission::FixedGit(&mut confirmation))
            .await?;
        if prepared.active_proxy.is_some()
            || !workspace.is_current(&prepared.cwd).unwrap_or(false)
            || !matches!(prepared.profile.capabilities.network, NetworkPolicy::None)
        {
            return Err(SandboxError::CapabilityDenied {
                reason: "fixed Git requires a pinned offline workspace".into(),
            });
        }
        if !self.can_run_git(workspace.path()) {
            return Err(SandboxError::Disabled);
        }
        let launch = self
            .os_driver
            .clone()
            .prepare_git(prepared.profile, prepared.timeout)?;
        Ok(PreparedGit {
            launch,
            confirmation: confirmation.map(|reason| GitConfirmation {
                gate: self.approval_gate.clone(),
                cmd: prepared.cmd,
                cwd: prepared.cwd,
                reason,
            }),
        })
    }

    fn managed_preflight(&self) -> Result<(), SandboxError> {
        self.os_driver.managed_spawn_preflight()
    }

    /// Same admission as `execute` (`prepare_command`: hooks, cwd containment,
    /// approval request, second cwd revalidation, proxy/DNS, profile), then the
    /// OS driver spawns and the live child is returned to the owner instead of
    /// being drained. The proxy guard rides along in `keepalive`.
    async fn spawn_managed(
        &self,
        cmd: SandboxCommand,
    ) -> Result<crate::sandbox::managed::ManagedSpawn, SandboxError> {
        if cmd.stdin.is_some() {
            return Err(SandboxError::Other(
                "managed spawn takes no pre-baked stdin: the owner writes the launch secret".into(),
            ));
        }
        // Single-process contract: nothing here can prove that forked
        // descendants die with the service (no tree kill exists), so a
        // managed request that permits fork is refused BEFORE approval is
        // even asked, and again on the prepared command below.
        self.refuse_managed_fork(&cmd)?;
        // Fail closed BEFORE admission: a driver that can never hand over the
        // live service child must not make the user approve an elevation card
        // for a spawn that is then refused. Callers also preflight, but this
        // seam must not depend on that.
        self.managed_preflight()?;
        let PreparedCommand {
            cmd,
            cwd,
            profile,
            timeout,
            active_proxy,
        } = self.prepare_command(cmd, None, Admission::Managed).await?;
        let spawned = self
            .os_driver
            .spawn_managed(&cmd.program, &cmd.args, &cmd.env, &cwd, &profile, timeout)
            .await?;
        let mut keepalive: Vec<Box<dyn std::any::Any + Send>> = Vec::new();
        if let Some(driver_keep) = spawned.keepalive {
            keepalive.push(driver_keep);
        }
        if let Some(proxy) = active_proxy {
            keepalive.push(Box::new(proxy));
        }
        Ok(crate::sandbox::managed::ManagedSpawn {
            process: spawned.process,
            keepalive,
        })
    }
}

#[derive(Clone, Copy)]
enum WorkspaceExecution<'a> {
    Foreground,
    Controlled(&'a super::shell_lifecycle::ShellLifecycle),
    #[cfg(target_os = "linux")]
    FixedJsonl {
        control: &'a super::shell_lifecycle::ShellLifecycle,
        workspace: &'a super::shell_workspace::ShellWorkspace,
        deadline: tokio::time::Instant,
    },
}

#[cfg(target_os = "linux")]
fn fixed_jsonl_startup_expired() -> SandboxError {
    SandboxError::ExecutionFailed("fixed JSONL startup deadline elapsed".into())
}

impl WorkspaceSandbox {
    // rust-doctor-disable-next-line high-cyclomatic-complexity
    async fn execute_in_mode(
        &self,
        cmd: SandboxCommand,
        mode: WorkspaceExecution<'_>,
    ) -> Result<SandboxOutput, SandboxError> {
        let lifecycle = match mode {
            WorkspaceExecution::Foreground => None,
            WorkspaceExecution::Controlled(control) => Some(control),
            #[cfg(target_os = "linux")]
            WorkspaceExecution::FixedJsonl { control, .. } => Some(control),
        };
        self.os_driver.execution_preflight()?;
        // Only admission is safe to drop. Once in `run`, the driver must
        // retain ownership until it can confirm cleanup.
        let prepare = async {
            #[cfg(target_os = "linux")]
            if let WorkspaceExecution::FixedJsonl { deadline, .. } = mode {
                return tokio::time::timeout_at(
                    deadline,
                    self.prepare_command(cmd, Some(deadline), Admission::Ordinary),
                )
                .await
                .map_err(|_| fixed_jsonl_startup_expired())?;
            }
            self.prepare_command(cmd, None, Admission::Ordinary).await
        };
        let prepared = if let Some(control) = lifecycle {
            tokio::select! {
                biased;
                _ = control.cancelled() => return Err(control.cancel_before_spawn()),
                prepared = prepare => prepared?,
            }
        } else {
            prepare.await?
        };
        let PreparedCommand {
            cmd,
            cwd,
            profile,
            timeout,
            active_proxy,
        } = prepared;
        let mut output = match mode {
            #[cfg(target_os = "linux")]
            WorkspaceExecution::FixedJsonl {
                control,
                workspace,
                deadline,
            } => {
                if !workspace.is_current(&cwd).unwrap_or(false) {
                    return Err(SandboxError::CapabilityDenied {
                        reason: "fixed JSONL workspace changed during admission".into(),
                    });
                }
                let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
                if remaining.is_zero() {
                    return Err(fixed_jsonl_startup_expired());
                }
                self.os_driver
                    .run_fixed_jsonl(
                        workspace.directory(),
                        &profile,
                        timeout.min(remaining),
                        self.max_output_bytes,
                        control,
                    )
                    .await
            }
            WorkspaceExecution::Foreground | WorkspaceExecution::Controlled(_) => {
                self.os_driver
                    .run(
                        &cmd.program,
                        &cmd.args,
                        &cmd.env,
                        cmd.stdin.as_deref(),
                        &cwd,
                        &profile,
                        timeout,
                        self.max_output_bytes,
                        lifecycle,
                    )
                    .await
            }
        };

        // Keep the managed proxy (and Linux host bridge) alive across the OS
        // driver `run` and only shut it down here (drop = shutdown + UDS dir
        // cleanup). Explicit binding is required because `active_proxy` is
        // declared early in the function for scope but not consumed by any
        // sub-call.
        drop(active_proxy);

        // Label a possible OS-level denial while the driver that produced the
        // bytes is still in hand — downstream every consumer holds a plain
        // `SandboxOutput` and cannot tell which backend ran, so a denial in
        // seatbelt's dialect would be indistinguishable from one in bwrap's.
        // Advisory only: `SandboxDenialHint` is evidence, not a verdict, and
        // nothing in this pipeline branches on it.
        if let Ok(ref mut out) = output {
            out.denial_hint = SandboxDenialHint::detect(
                self.os_driver.platform(),
                self.os_driver.denial_signatures(),
                &out.stderr,
            );
        }

        // Command-output content floor (secret redaction + block-class gate +
        // invisible/bidi neutralization) before any downstream consumer touches
        // stdout/stderr. Ordinary and owned-worktree commands share this floor.
        let output_blocked: Vec<&'static str> = if let Ok(ref mut out) = output {
            crate::sandbox::scrub::scrub_and_gate_output(out)
        } else {
            Vec::new()
        };

        // Block-class secret floor: a catastrophic secret (e.g. a PEM private
        // key) in command output is never legitimate — fail closed rather than
        // return the already-redacted output to the model. Shell-output analogue
        // of clawshell's `DlpAction::Block`, mirroring the always-on hard-filter
        // posture of the default command policy.
        if !output_blocked.is_empty() {
            tracing::warn!(
                target: "shell_security",
                session_id = ?cmd.session_id,
                program = %cmd.program,
                blocked = ?output_blocked,
                "command output blocked: catastrophic secret material detected"
            );
            output = Err(SandboxError::Other(format!(
                "command output blocked: catastrophic secret material detected ({})",
                output_blocked.join(", ")
            )));
        }

        match &output {
            Ok(out) => {
                tracing::info!(
                    target: "capability_ledger",
                    session_id = ?cmd.session_id,
                    program = %cmd.program,
                    caps = ?cmd.capabilities,
                    exit = ?out.exit_code,
                    signal = ?out.signal,
                    duration_ms = out.duration_ms,
                    "sandbox.execute"
                );
            }
            Err(e) => {
                tracing::warn!(
                    target: "capability_ledger",
                    session_id = ?cmd.session_id,
                    program = %cmd.program,
                    caps = ?cmd.capabilities,
                    error = %e,
                    "sandbox.execute failed"
                );
            }
        }

        output
    }
}

#[derive(Debug, Clone)]
pub(crate) struct DispatchPaths {
    workspace_root: PathBuf,
    requested_cwd: PathBuf,
    approved_cwd: PathBuf,
    owned_root: Option<(PathBuf, PathBuf)>,
}

impl DispatchPaths {
    pub(crate) fn revalidate(&self) -> Result<PathBuf, SandboxError> {
        if let Some((path, root)) = &self.owned_root {
            if resolve_owned_root(path)? != *root {
                return Err(SandboxError::CapabilityDenied {
                    reason: "owned worktree root changed while preparing execution".into(),
                });
            }
        }
        revalidate_cwd_containment(
            &self.workspace_root,
            &self.requested_cwd,
            &self.approved_cwd,
        )
    }
}

enum Admission<'a> {
    Ordinary,
    Managed,
    FixedGit(&'a mut Option<String>),
}

struct GitConfirmation {
    gate: Arc<ApprovalGate>,
    cmd: SandboxCommand,
    cwd: PathBuf,
    reason: String,
}

/// The caller checks live authority after preflight and before confirmation.
pub struct PreparedGit {
    launch: super::provider::GitLaunch,
    confirmation: Option<GitConfirmation>,
}

struct GitRulePublication<'a> {
    caller: &'a dyn crate::sandbox::exec_approval::gate::ApprovalPublication,
    launch: &'a super::provider::GitLaunch,
}

#[async_trait::async_trait]
impl crate::sandbox::exec_approval::gate::ApprovalPublication for GitRulePublication<'_> {
    async fn publish<'a>(&'a self, send: Box<dyn FnOnce() + Send + 'a>) {
        self.caller
            .publish(Box::new(move || {
                if let Ok(_provider) = self.launch.approval_guard() {
                    send();
                }
            }))
            .await;
    }
}

impl PreparedGit {
    pub(crate) async fn confirm(
        self,
        caller: &dyn crate::sandbox::exec_approval::gate::ApprovalPublication,
    ) -> Result<super::provider::GitLaunch, SandboxError> {
        if let Some(card) = self.confirmation {
            let publication = GitRulePublication {
                caller,
                launch: &self.launch,
            };
            approval::confirm_command(
                &card.gate,
                &card.cmd,
                &card.cwd,
                card.reason,
                Some(&publication),
            )
            .await?;
        }
        self.launch.check_admission()?;
        Ok(self.launch)
    }
}

/// Everything `execute` / `spawn_managed` need after the one shared admission
/// pass: the (possibly proxy/DNS-rewritten) command, the checked cwd, the OS
/// profile and the effective timeout. `active_proxy` must outlive the child.
struct PreparedCommand {
    cmd: SandboxCommand,
    cwd: PathBuf,
    profile: crate::sandbox::driver::ExecutionPolicy,
    timeout: Duration,
    active_proxy: Option<ActiveProxy>,
}

impl WorkspaceSandbox {
    // rust-doctor-disable-next-line high-cyclomatic-complexity
    async fn prepare_command(
        &self,
        mut cmd: SandboxCommand,
        startup_deadline: Option<tokio::time::Instant>,
        admission: Admission<'_>,
    ) -> Result<PreparedCommand, SandboxError> {
        let workspace = super::context::current_exec_workspace_binding();
        let owned_path = workspace
            .as_ref()
            .filter(|binding| binding.is_owned_worktree())
            .map(super::context::ExecWorkspace::root);
        let owned_root = owned_path.map(resolve_owned_root).transpose()?;

        // Hook context is created on-demand at each call site rather than
        // once at the top: it borrows `&cmd`, which would block the SP-4
        // DNS step from acquiring `&mut cmd.capabilities`. Per-call ctx
        // construction is zero-cost (two pointer copies) and matches NLL
        // semantics.
        let confirmation = match self.hooks.run_before(&SandboxHookContext::new(&cmd)).await {
            SandboxHookResult::Allow => None,
            SandboxHookResult::Confirm { reason } => Some(reason),
            SandboxHookResult::Deny { reason } => {
                return Err(SandboxError::CapabilityDenied { reason });
            }
        };

        let jail_root = owned_root
            .clone()
            .unwrap_or_else(|| self.jail_root_for(&cmd.session_id, workspace.as_ref()));
        let ws = self
            .for_session(&cmd.session_id, jail_root, owned_root.is_some())
            .await?;

        // The requested cwd in LEXICAL form (`.`/`..` folded, every symlink
        // component still spelled out as the caller wrote it). Kept next to the
        // resolved `cwd` below because canonicalisation erases exactly the
        // components that make a path swappable, and the post-approval
        // re-validation has to re-walk the path as it was asked for.
        let requested_cwd = match &cmd.cwd {
            // rust-doctor-disable-next-line excessive-clone
            None => ws.cwd.clone(),
            Some(p) => normalize_path(p, &ws.cwd),
        };

        let mut cwd = if cmd.cwd.is_none() {
            // The session workspace root itself. Handed to the driver in the
            // same lexical form the rest of the policy is built from —
            // deliberately NOT canonicalised, because `execution_policy` derives its
            // writable-root rules from this exact string and rewriting
            // `/var/…` to `/private/var/…` here would change the profile, not
            // just the working directory.
            // rust-doctor-disable-next-line excessive-clone
            requested_cwd.clone()
        } else {
            // Canonicalize before the containment check: a symlink
            // inside the workspace can satisfy a purely lexical
            // `starts_with` check while resolving to a target
            // outside the jail. Both sides are canonicalized so the
            // comparison is symlink-aware; a cwd that cannot be
            // resolved (missing directory / dangling link) is
            // treated as outside and denied.
            //
            // This verdict is only true as of *now*: if this call goes on to
            // wait for a human at the approval gate below, it is re-taken by
            // `revalidate_cwd_containment` before the path is used.
            let real_root = match tokio::fs::canonicalize(&ws.cwd).await {
                Ok(r) => r,
                Err(_) => {
                    return Err(SandboxError::CapabilityDenied {
                        reason: "workspace root cannot be resolved".into(),
                    });
                }
            };
            let resolved = tokio::fs::canonicalize(&requested_cwd)
                .await
                .ok()
                .filter(|real| real.starts_with(&real_root));
            match resolved {
                Some(real_cwd) => real_cwd,
                None => {
                    return Err(SandboxError::CapabilityDenied {
                        reason: "cwd outside workspace root".into(),
                    });
                }
            }
        };

        let managed = matches!(admission, Admission::Managed);
        if let Admission::FixedGit(pending) = admission {
            if !cmd.capabilities.is_within(&ws.baseline) {
                return Err(SandboxError::CapabilityDenied {
                    reason: "fixed Git cannot elevate sandbox capabilities".into(),
                });
            }
            *pending = confirmation;
        } else if let Some(reason) = confirmation {
            approval::confirm_command(&self.approval_gate, &cmd, &cwd, reason, None).await?;
        }

        let normalized_caps = cmd.capabilities.normalized();
        if !cmd.capabilities.is_within(&ws.baseline) {
            let already_granted = {
                let granted = ws.granted_elevations.read().await;
                granted.iter().any(|g| normalized_caps.is_within(g))
            };
            if !already_granted {
                let reason = format_capability_request(&cmd.program, &cmd.capabilities);
                // Denial ledger: a prior refusal of this exact elevation — or a
                // session past the denial threshold — auto-denies without
                // re-prompting (blind-retry guard + circuit breaker). The
                // fingerprint keys on the deterministic capability SUMMARY
                // (`format_capability_summary` over the NORMALIZED caps) — never
                // on `reason`, which appends the model-controlled `justification`:
                // folding that in would let the model mint a fresh fingerprint for
                // the same escalation just by rewording its reason, defeating this
                // guard. Path order is neutralized by `normalized_caps`.
                // `denial_ledger::ledger_key`, NOT `session_key_to_filename`:
                // the latter names this session's workspace *directory*, and
                // keying the ledger with it put this gate in a different bucket
                // from the tool confirm gate, so neither saw the other's
                // refusals. A filename encoder is not an identity.
                let led_key = denial_ledger::ledger_key(&cmd.session_id);
                let fingerprint = denial_ledger::action_fingerprint(
                    &cmd.program,
                    &format_capability_summary(&cmd.program, &normalized_caps),
                );
                if let Some(reason_kind) =
                    denial_ledger::global().is_blocked(&led_key, &fingerprint)
                {
                    tracing::info!(
                        program = %cmd.program,
                        denial = ?reason_kind,
                        "capability elevation auto-denied by denial ledger: {}",
                        reason_kind.agent_hint()
                    );
                    return Err(SandboxError::CapabilityDenied {
                        reason: format!(
                            "elevated capability previously denied this session. {}",
                            reason_kind.agent_hint()
                        ),
                    });
                }
                // The card shows the real command line (redacted), not just the
                // program: `python` says nothing about what it is about to do
                // with the network capability it is asking for.
                let action = crate::sandbox::exec_approval::ApprovalAction::for_command(
                    &cmd.program,
                    &cmd.args,
                    cmd.cwd.as_deref(),
                    &reason,
                );
                // §6.1: the park is a fact BEFORE the park. Same writer and
                // same anchor as the tool-confirm gate: this card is raised
                // inside the shell tool's own `execute`, after its
                // `ToolCallRequested`, under the `CallIdentity` the harness
                // scoped around that call (`bash_exec::spawn_background`
                // re-enters it for a detached job, whose card then lands after
                // the spawning call's receipt — the reducer reads that shape
                // as nothing to mark). Awaited to the store before the
                // requester is entered; the park proceeds without its stamp
                // (a lost stamp reads "outcome unknown", U3's safe direction).
                crate::session::call_log::emit_for_ambient_call(
                    &cmd.session_id,
                    &cmd.tool_name,
                    "capability elevation park",
                    |turn_id, call_id| crate::session::events::SessionEvent::ToolCallParked {
                        turn_id,
                        call_id,
                        reason: crate::session::events::ParkReason::Approval,
                    },
                )
                .await;
                // From here the call is parked on a person: the card can sit on
                // a screen for minutes, and everything the earlier cwd check
                // observed goes stale the moment we yield.

                let response = self
                    .approval_gate
                    .request_approval_for_action(&action)
                    .await;
                // The approval ledger and the grant lock may both suspend. Never
                // publish a session elevation using an earlier admission check.
                let outcome = if response.outcome.is_approved() {
                    let mut granted = ws.granted_elevations.write().await;
                    super::context::with_shell_submission(|| {
                        granted.insert(normalized_caps);
                        response.outcome
                    })
                    .unwrap_or(ApprovalOutcome::Unavailable)
                } else {
                    response.outcome
                };
                match outcome {
                    // Every grant flavour elevates; this path already caches the
                    // grant per-session in `granted_elevations`, so a one-shot
                    // `Approved` and a session-scoped `ApprovedForSession` are
                    // equivalent here.
                    //
                    // `ApprovedAlways` is listed for exhaustiveness and is
                    // unreachable: `ApprovalAction::for_command` raises this
                    // card at the session ceiling, so the resolver narrows an
                    // "always" before it can get here. There is no persistent
                    // tier for capability elevations — `granted_elevations` is
                    // per-workspace and per-session — and honouring one here
                    // would persist an elevation nothing can list or revoke.
                    ApprovalOutcome::Approved
                    | ApprovalOutcome::ApprovedForSession
                    | ApprovalOutcome::ApprovedAlways => {
                        // A yes ends the run of consecutive refusals the
                        // brute-force breaker counts. Both gates share one
                        // session bucket (`led_key`), so the reset belongs at
                        // both — omitting it here would leave the breaker
                        // counting refusals across an approval, which is the
                        // cumulative behaviour that made "consecutive" a lie.
                        denial_ledger::global().record_approval(&led_key);
                        // §6.1, the release. The park above told the log
                        // "this call never ran"; from here the command is
                        // about to be spawned, so a crash after this point is
                        // OUTCOME UNKNOWN again — the reducer clears `parked`
                        // only on this row (or a `ToolCallDenied` / a receipt).
                        // Without it an approved-and-executed elevation read
                        // "NOT EXECUTED … call it again" after a restart: the
                        // confident direction, inviting a second `git push`.
                        // Same writer, same anchor and same best-effort rule as
                        // the park: awaited before the spawn, never allowed to
                        // overturn the human's yes. `User`, not `Trusted`: a
                        // person answered this card (a standing elevation grant
                        // never reaches this block — `already_granted` above).
                        crate::session::call_log::emit_for_ambient_call(
                            &cmd.session_id,
                            &cmd.tool_name,
                            "capability elevation approval",
                            |turn_id, call_id| {
                                crate::session::events::SessionEvent::ToolCallApproved {
                                    turn_id,
                                    call_id,
                                    by: crate::session::events::ApprovalSource::User,
                                    at: crate::session::events::now_ms(),
                                }
                            },
                        )
                        .await;
                    }
                    ApprovalOutcome::Denied
                    | ApprovalOutcome::Timeout
                    | ApprovalOutcome::Unavailable => {
                        // Remember the refusal so the next blind retry of this
                        // exact elevation is short-circuited above. A `Timeout`
                        // (an expired card) and an `Unavailable` (nobody was
                        // ever asked) are passed but dropped by the ledger —
                        // see `DenialLedger::record_denial`. The mapping is the
                        // confirm gate's, not a second copy: spelling it inline
                        // is how both gates ended up filing "the transport
                        // failed" as "the user said no".
                        let reason_kind = denial_ledger::DenialReason::for_refusal(outcome)
                            .unwrap_or(denial_ledger::DenialReason::UserRejected);
                        // Capture the circuit-breaker trip edge and mirror the
                        // tool-confirm gate's anti-reference-bypass purge: when
                        // this refusal is the one that crosses the brute-force
                        // denial threshold, wipe THIS session's offloaded
                        // tool-result cache so a now-paused adversarial session
                        // cannot mine results cached under an earlier, more
                        // permissive moment via `ctx_search` / `read_file`. Both
                        // gates share one session bucket (same `led_key`), so the
                        // breaker can trip here too; the sandbox layer holds no
                        // injected `result_store`, so it purges via the
                        // process-global one — `led_key` is the read path's scope
                        // string byte-for-byte.
                        let just_paused = denial_ledger::global().record_denial(
                            &led_key,
                            &fingerprint,
                            reason_kind,
                        );
                        if just_paused {
                            if let Some(store) =
                                crate::tools::result_store::global_tool_result_store()
                            {
                                crate::tools::result_store::ToolResultStore::for_session(
                                    &store,
                                    led_key.as_str(),
                                )
                                .purge_all()
                                .await;
                                tracing::warn!(
                                    session = %led_key,
                                    "denial circuit-breaker tripped at elevation gate — \
                                     purged offloaded tool-result cache (anti-reference-bypass)"
                                );
                            }
                        }
                        // Relay the human's stated reason (if any) so the model
                        // re-plans on it instead of a bare "denied".
                        let user_reason = response
                            .deny_reason
                            .as_deref()
                            .map(|r| format!(" The user said: \"{r}\"."))
                            .unwrap_or_default();
                        // Only say "user denied" when a user actually did. This
                        // sentence reaches the model, which relays it to the
                        // person it is talking to; on an unwired requester, a
                        // failed delivery or an unattended run it named a
                        // decision nobody had made.
                        let lead = if reason_kind.is_a_human_decision() {
                            "user denied elevated capability request."
                        } else {
                            "elevated capability request was not authorized — nobody was asked."
                        };
                        // The deny arm speaks too (the twin of the release
                        // above): the `CapabilityDenied` below becomes the
                        // call's `ToolError` receipt, but a crash between this
                        // refusal and that receipt would otherwise still read
                        // "parked" — a card nobody is looking at any more. The
                        // trail is the confirm gate's sentence, not a second
                        // spelling of it.
                        let trail = reason_kind.refusal_trail(outcome);
                        crate::session::call_log::emit_for_ambient_call(
                            &cmd.session_id,
                            &cmd.tool_name,
                            "capability elevation refusal",
                            |turn_id, call_id| {
                                crate::session::events::SessionEvent::ToolCallDenied {
                                    turn_id,
                                    call_id,
                                    reason: trail,
                                    at: crate::session::events::now_ms(),
                                }
                            },
                        )
                        .await;
                        return Err(SandboxError::CapabilityDenied {
                            reason: format!("{lead}{user_reason} {}", reason_kind.agent_hint()),
                        });
                    }
                }
            }
        }

        // Cycle 6 Phase A — managed in-process proxy.
        //
        // When `NetworkPolicy::AllowHosts` is in effect and the platform
        // can reach loopback (macOS Seatbelt, Windows AppContainer), we
        // spawn a per-call HTTP CONNECT + SOCKS5 proxy bound to
        // `127.0.0.1:0`, enforce the hostname allowlist there, and
        // collapse the OS-level network policy to "loopback only".
        // Standard `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` env vars
        // are injected so HTTP clients route through us.
        //
        // Linux bwrap reaches the proxy via the Phase B netns→UDS→loopback
        // bridge: `maybe_spawn_proxy` additionally spawns a host bridge and
        // injects a route spec env var that the driver + `sandbox-init`
        // consume. The returned guard keeps the proxy (and bridge) alive.
        let active_proxy: Option<ActiveProxy> =
            maybe_spawn_proxy(&self.os_driver, &mut cmd).await?;

        // SP-4: pre-resolve any hostnames in AllowHosts to IPs before the
        // driver builds its profile. After the proxy rewrite above this
        // is a no-op for the proxy path (capability becomes IP-only), but
        // it's still required for `AllowAll` (no-op) and for the Linux
        // fallback path where AllowHosts goes straight to the driver.
        dns::resolve_hosts_in_capabilities(&mut cmd.capabilities).await?;

        if managed {
            self.refuse_managed_fork(&cmd)?;
        }

        // Effective wall-clock timeout, most-specific first: an explicit
        // per-command `timeout` wins; else the capability-level `timeout_secs`
        // override (the documented per-call ceiling); else the sandbox-wide
        // default. This is the single authoritative timeout for execution:
        // `SandboxCapabilities.timeout_secs` is the only timeout carrier — no
        // OS-profile timeout is derived or enforced.
        let timeout = cmd
            .timeout
            .or_else(|| cmd.capabilities.timeout_secs.map(Duration::from_secs))
            .unwrap_or(self.default_timeout);
        let started = tokio::time::Instant::now();
        let command_deadline = started.checked_add(timeout).ok_or_else(|| {
            SandboxError::ExecutionFailed("sandbox command timeout is out of range".into())
        })?;
        let deadline =
            startup_deadline.map_or(command_deadline, |fixed| fixed.min(command_deadline));
        let provider_generation =
            tokio::time::timeout_at(deadline, self.os_driver.prepare_execution())
                .await
                .map_err(|_| SandboxError::Timeout {
                    elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
                    partial_stdout: Vec::new(),
                    partial_stderr: Vec::new(),
                    drain_incomplete: false,
                })??;
        let timeout = deadline.saturating_duration_since(tokio::time::Instant::now());
        if timeout.is_zero() {
            return Err(SandboxError::Timeout {
                elapsed_ms: started.elapsed().as_millis().try_into().unwrap_or(u64::MAX),
                partial_stdout: Vec::new(),
                partial_stderr: Vec::new(),
                drain_incomplete: false,
            });
        }

        // Recheck after approval, proxy/DNS work and backend startup. The provider
        // uses these same facts after waiting for transport admission.
        let dispatch_paths = DispatchPaths {
            workspace_root: ws.cwd.clone(),
            requested_cwd,
            approved_cwd: cwd.clone(),
            owned_root: owned_path.map(Path::to_owned).zip(owned_root.clone()),
        };
        let reverified = dispatch_paths.revalidate()?;
        // The implicit cwd keeps the lexical workspace root used to build the policy.
        if cmd.cwd.is_some() {
            cwd = reverified;
        }

        let policy_root = owned_root.as_deref().unwrap_or(&cwd);
        let mut profile = self
            .os_driver
            .execution_policy(&cmd.capabilities, policy_root)?;
        profile.dispatch_paths = Some(dispatch_paths);
        profile.provider_generation = provider_generation;
        if let Some(root) = owned_root {
            cmd.env.insert(
                "CARGO_TARGET_DIR".into(),
                root.join("target").to_string_lossy().into_owned(),
            );
        }

        // Codex-inspired child-process annotations: spawned processes can
        // detect they're running under a sandbox without round-tripping
        // through any API. Useful for scripts that adapt behaviour
        // (e.g. skip network probes when network is denied). We inject
        // here — after capability check / DNS resolution, before driver
        // run — so the env reflects the actual posture this call executes
        // under. Caller-supplied env wins if it set the same keys
        // explicitly; otherwise we annotate.
        let env_tag = sandbox_env_tag(self.os_driver.platform());
        cmd.env
            .entry("ALEPH_SANDBOX".to_string())
            .or_insert_with(|| env_tag.to_string());
        if matches!(cmd.capabilities.network, NetworkPolicy::None) {
            cmd.env
                .entry("ALEPH_SANDBOX_NETWORK_DISABLED".to_string())
                .or_insert_with(|| "1".to_string());
        }

        Ok(PreparedCommand {
            cmd,
            cwd,
            profile,
            timeout,
            active_proxy,
        })
    }
}

fn resolve_owned_root(root: &Path) -> Result<PathBuf, SandboxError> {
    // A checkout removed or replaced with a symlink is not provisioned by
    // the sandbox. Canonicalize its ancestors so Linux binds the same path
    // spelling that the verified launch cwd uses inside the mount namespace.
    let denied = || SandboxError::CapabilityDenied {
        reason: format!(
            "owned worktree is no longer a directory: {}",
            root.display()
        ),
    };
    if !std::fs::symlink_metadata(root)
        .map_err(|_| denied())?
        .is_dir()
    {
        return Err(denied());
    }
    std::fs::canonicalize(root).map_err(|_| denied())
}

impl WorkspaceSandbox {
    /// A managed service is a single process: only the child PID is
    /// supervised and reaped, so a policy that lets it fork (or spawn
    /// subprocesses) would leave descendants nobody can prove stopped.
    fn refuse_managed_fork(&self, cmd: &SandboxCommand) -> Result<(), SandboxError> {
        if cmd.capabilities.spawn_subprocess {
            return Err(SandboxError::UnsupportedPolicy {
                platform: self.os_driver.platform(),
                feature: "managed_spawn_fork".into(),
                reason: "a managed service must be a single process: the supervisor reaps                          only the service PID and has no process-tree kill, so a request                          that allows fork/subprocesses is refused"
                    .into(),
            });
        }
        Ok(())
    }
}

/// Re-establish that `requested` is still contained in `workspace_root`, after
/// the call has let go of the CPU for an unbounded amount of time.
///
/// [`WorkspaceSandbox::execute`] validates the requested cwd once, up front —
/// and then the approval gate parks the call on a person. A sibling command
/// running in the same session workspace (the sandboxed process *can* write
/// there) only has to replace one component of the approved path with a symlink
/// during that window, and the first check's verdict is worthless: the path
/// that gets `chdir`-ed into is not the path that was approved. That is the
/// TOCTOU class [`crate::sandbox::protected_paths::first_writable_symlink_component`]
/// was written for, which is why this pass reuses it instead of only re-running
/// `canonicalize`.
///
/// Arguments: `requested` is the lexical (pre-canonicalisation) cwd, `approved`
/// is the exact path the first pass handed downstream — the lexical workspace
/// root for `cwd: None`, the canonical resolved path otherwise.
///
/// Four ways this fails, every one a **denial**, never a warning:
/// * the workspace root stopped resolving,
/// * the requested path stopped resolving, or now resolves outside the root,
/// * it resolves somewhere other than the directory that was approved,
/// * a component of it *below* the root is a symlink — contained at this
///   instant, but the sandboxed process can re-point it again between here and
///   `exec`, so it is refused rather than raced.
///
/// The last two are not redundant, and the third is the weaker of the pair:
/// `approved` is a *path*, not an inode, so re-canonicalising it walks through
/// whatever now sits at that path. Swap the final component and both sides
/// agree on the attacker's new target; only the fourth check sees it. The
/// identity comparison earns its place on *intermediate* components, where the
/// approved path survives the swap and the two forms genuinely disagree.
///
/// The last case also fires on a cwd that was **already** an in-workspace
/// symlink before the approval: pass one deliberately allows those, and pass
/// two cannot tell "always was" from "just became". Its message therefore
/// states what it actually observed (a swappable component) rather than
/// claiming a change it cannot prove. Every message here names the approval
/// wait, so a reader can tell "the path stopped being contained while we
/// waited" from pass one's "the path was never contained" — completely
/// different incidents.
///
/// Deliberately synchronous: it is a handful of path syscalls on a local
/// filesystem, and hopping to the blocking pool would only widen the window
/// this function exists to narrow.
fn revalidate_cwd_containment(
    workspace_root: &Path,
    requested: &Path,
    approved: &Path,
) -> Result<PathBuf, SandboxError> {
    let deny = |reason: String| SandboxError::CapabilityDenied { reason };

    let real_root = std::fs::canonicalize(workspace_root).map_err(|e| {
        deny(format!(
            "workspace root {} stopped resolving while waiting for approval ({e}); \
             refusing to execute",
            workspace_root.display()
        ))
    })?;

    let resolved = std::fs::canonicalize(requested).map_err(|e| {
        deny(format!(
            "cwd {} stopped resolving while waiting for approval ({e}); refusing to execute",
            requested.display()
        ))
    })?;

    if !resolved.starts_with(&real_root) {
        return Err(deny(format!(
            "cwd left the workspace root while waiting for approval: {} now resolves to {}, \
             outside {}",
            requested.display(),
            resolved.display(),
            real_root.display()
        )));
    }

    // Still the directory the human said yes to? Canonicalising both sides
    // makes the comparison insensitive to which *form* each one is in.
    let approved_real = std::fs::canonicalize(approved).map_err(|e| {
        deny(format!(
            "the directory approved for this command ({}) stopped resolving while waiting for \
             approval ({e}); refusing to execute",
            approved.display()
        ))
    })?;
    if approved_real != resolved {
        return Err(deny(format!(
            "cwd changed while waiting for approval: {} resolved to {} when the request was \
             made and resolves to {} now",
            requested.display(),
            approved_real.display(),
            resolved.display()
        )));
    }

    // Contained — but is it *pinned*? A symlink component below the root is
    // writable by the sandboxed process, so "contained now" says nothing about
    // "contained one syscall from now". Both root forms are offered because
    // `requested` is spelled in the lexical one while `resolved` is not.
    let roots: [&Path; 2] = [workspace_root, real_root.as_path()];
    if let Some(symlink) =
        crate::sandbox::protected_paths::first_writable_symlink_component(requested, &roots)
    {
        return Err(deny(format!(
            "cwd {} crosses writable symlink {}, which the sandboxed process can re-point \
             between this check and exec; refusing to execute it under the capabilities just \
             approved. Use the real directory path.",
            requested.display(),
            symlink.display()
        )));
    }

    Ok(resolved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    use crate::sandbox::capabilities::NetworkPolicy;
    use crate::sandbox::driver::ExecutionPolicy;
    use crate::sandbox::exec_approval::gate::ApprovalRequester;
    use crate::sync_primitives::Mutex;

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn shell_jsonl_uses_the_mounted_prepared_input_policy() {
        use crate::sandbox::shell_input::{
            JsonlFrame, ShellEffectDenied, JSONL_ARGS, JSONL_PROGRAM, MAX_PREFIX,
        };
        use serde_json::json;

        let root = tempfile::tempdir().unwrap();
        let mut app = crate::Config::default();
        app.sandbox.enabled = true;
        app.sandbox.workspace_root = root.path().to_owned();
        app.sandbox.command_policy = serde_json::from_value(json!({
            "use_default_rules": false,
            "custom_rules": [{"name": "test_advisory", "regex": "INPUT_ADVISORY", "action": "warn"}]
        }))
        .unwrap();
        app.security = serde_json::from_value(json!({
            "enable_custom_patterns": true,
            "custom_blocked": [{"pattern": "(?s)/records.*POLICY_ALPHA.*POLICY_BETA"}],
            "custom_danger": [{"pattern": "INPUT_ADVISORY"}]
        }))
        .unwrap();

        for tunable in [true, false] {
            app.sandbox.command_policy.enabled = tunable;
            let driver = Arc::new(FakeDriver::new());
            let sandbox = crate::sandbox::build_sandbox(
                &app.sandbox,
                driver.clone(),
                Arc::new(ApprovalGate::new(None)),
                Default::default(),
                &app.security,
            );
            let policy = sandbox.fixed_jsonl_policy().unwrap();
            assert!(policy.matches_config(&app));
            let launch = SandboxCommand {
                session_id: crate::routing::session_key::SessionKey::ephemeral(
                    "mounted-jsonl-policy",
                ),
                tool_name: "bash".into(),
                program: JSONL_PROGRAM.into(),
                args: JSONL_ARGS.into_iter().map(str::to_owned).collect(),
                env: Default::default(),
                stdin: None,
                cwd: None,
                capabilities: SandboxCapabilities::session_baseline(),
                timeout: None,
            };
            assert!(sandbox.execute(launch.clone()).await.is_ok());
            let alpha = JsonlFrame::from_record(&json!("POLICY_ALPHA")).unwrap();
            for (prefix, input, block, warn) in [
                (&[][..], "POLICY_ALPHA", false, false),
                (&[][..], "POLICY_BETA", false, false),
                (alpha.bytes(), "POLICY_BETA", true, false),
                (&[][..], "INPUT_ADVISORY", false, true),
                (&[][..], "普通文本", false, false),
                // The fake driver records admitted invocations without running them.
                (&[][..], "rm -rf /", true, false),
            ] {
                let frame = JsonlFrame::from_record(&json!(input)).unwrap();
                let mut prepared = launch.clone();
                prepared.stdin = Some([prefix, frame.bytes()].concat());
                let prepared = sandbox.execute(prepared).await;
                let live = policy.check_frame(&launch, prefix, &frame);
                if block {
                    assert!(
                        matches!(prepared, Err(SandboxError::CapabilityDenied { .. })),
                        "{input}"
                    );
                    assert!(
                        matches!(live, Err(ShellEffectDenied::PolicyBlocked)),
                        "{input}"
                    );
                } else {
                    assert!(prepared.is_ok(), "{input}");
                    let warnings = live.unwrap();
                    assert_eq!(warnings.operator, warn, "{input}");
                    assert_eq!(
                        warnings.builtin == ["test_advisory"],
                        warn && tunable,
                        "{input}"
                    );
                }
            }
            assert!(matches!(
                policy.check_frame(&launch, &vec![b' '; MAX_PREFIX], &alpha),
                Err(ShellEffectDenied::TooLarge)
            ));
            let mut changed = app.clone();
            changed.security.enable_custom_patterns = false;
            assert!(!policy.matches_config(&changed));
            assert_eq!(*driver.run_count.read().await, 5);
        }
    }

    /// A no-op driver for tests — avoids invoking the real macOS sandbox-exec.
    struct FakeDriver {
        run_count: Arc<RwLock<u32>>,
        startup: Option<Arc<tokio::sync::Notify>>,
    }

    impl FakeDriver {
        fn new() -> Self {
            Self {
                run_count: Arc::new(RwLock::new(0)),
                startup: None,
            }
        }
    }

    #[async_trait]
    impl OsSandboxDriverTrait for FakeDriver {
        fn platform(&self) -> &'static str {
            "fake"
        }

        fn supports_shell_lifecycle(&self) -> bool {
            true
        }

        fn is_supported(&self) -> bool {
            true
        }

        async fn prepare_execution(&self) -> Result<Option<u64>, SandboxError> {
            if let Some(started) = &self.startup {
                started.notify_one();
                std::future::pending::<()>().await;
            }
            Ok(None)
        }

        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            _env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            *self.run_count.write().await += 1;
            Ok(SandboxOutput {
                stdout: b"ok".to_vec(),
                exit_code: Some(0),
                duration_ms: 5,
                ..Default::default()
            })
        }
    }

    /// Cycle 6: a fake driver that claims `macos/seatbelt` as its platform
    /// (so `WorkspaceSandbox::maybe_spawn_proxy` engages) and captures the
    /// `env` + `capabilities` it would have run with. Lets us assert the
    /// proxy injection without running real macOS sandbox-exec.
    struct CapturingMacosDriver {
        captured_env: Mutex<HashMap<String, String>>,
        captured_caps: Mutex<Option<SandboxCapabilities>>,
    }

    impl CapturingMacosDriver {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                captured_env: Mutex::new(HashMap::new()),
                captured_caps: Mutex::new(None),
            })
        }

        fn env(&self) -> HashMap<String, String> {
            self.captured_env
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }

        fn caps(&self) -> Option<SandboxCapabilities> {
            self.captured_caps
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    #[async_trait]
    impl OsSandboxDriverTrait for CapturingMacosDriver {
        fn platform(&self) -> &'static str {
            "macos/seatbelt"
        }

        fn is_supported(&self) -> bool {
            true
        }

        fn execution_policy(
            &self,
            capabilities: &SandboxCapabilities,
            cwd: &Path,
        ) -> Result<ExecutionPolicy, SandboxError> {
            // Capture the (post-proxy-rewrite, post-DNS) capabilities at the
            // exact moment the OS driver would build its profile.
            *self.captured_caps.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(capabilities.clone());
            Ok(ExecutionPolicy {
                capabilities: capabilities.clone(),
                root: cwd.to_owned(),
                dispatch_paths: None,
                provider_generation: None,
            })
        }

        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            *self.captured_env.lock().unwrap_or_else(|e| e.into_inner()) = env.clone();
            Ok(SandboxOutput {
                exit_code: Some(0),
                duration_ms: 1,
                ..Default::default()
            })
        }
    }

    /// Like [`CapturingMacosDriver`] but reports `linux/bwrap`, so the
    /// workspace engages the Phase B Linux branch of `maybe_spawn_proxy`
    /// (managed proxy + host bridge + route spec). The bridge itself is
    /// cross-platform (UDS ↔ TCP), so this path runs on a macOS dev box.
    #[cfg(target_os = "linux")] // sole consumer is the linux-gated test below
    struct CapturingLinuxDriver {
        captured_env: Mutex<HashMap<String, String>>,
        captured_caps: Mutex<Option<SandboxCapabilities>>,
    }

    #[cfg(target_os = "linux")]
    impl CapturingLinuxDriver {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                captured_env: Mutex::new(HashMap::new()),
                captured_caps: Mutex::new(None),
            })
        }
        fn env(&self) -> HashMap<String, String> {
            self.captured_env
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
        fn caps(&self) -> Option<SandboxCapabilities> {
            self.captured_caps
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
        }
    }

    #[async_trait]
    #[cfg(target_os = "linux")]
    impl OsSandboxDriverTrait for CapturingLinuxDriver {
        fn platform(&self) -> &'static str {
            "linux/bwrap"
        }
        fn is_supported(&self) -> bool {
            true
        }
        fn execution_policy(
            &self,
            capabilities: &SandboxCapabilities,
            cwd: &Path,
        ) -> Result<ExecutionPolicy, SandboxError> {
            *self.captured_caps.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(capabilities.clone());
            Ok(ExecutionPolicy {
                capabilities: capabilities.clone(),
                root: cwd.to_owned(),
                dispatch_paths: None,
                provider_generation: None,
            })
        }
        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            *self.captured_env.lock().unwrap_or_else(|e| e.into_inner()) = env.clone();
            Ok(SandboxOutput {
                exit_code: Some(0),
                duration_ms: 1,
                ..Default::default()
            })
        }
    }

    /// Approval requester that returns a fixed outcome and counts invocations.
    struct FixedRequester {
        outcome: ApprovalOutcome,
        calls: Arc<RwLock<u32>>,
    }

    impl FixedRequester {
        fn new(outcome: ApprovalOutcome) -> Self {
            Self {
                outcome,
                calls: Arc::new(RwLock::new(0)),
            }
        }
    }

    #[async_trait]
    impl ApprovalRequester for FixedRequester {
        async fn request_approval(
            &self,
            _action: &crate::sandbox::exec_approval::ApprovalAction,
        ) -> crate::sandbox::exec_approval::ApprovalResponse {
            *self.calls.write().await += 1;
            self.outcome.into()
        }
    }

    /// A session of this test's own.
    ///
    /// `ephemeral()` mints a fresh uuid, so every call yields a distinct key
    /// (`agent:ws-test:ephemeral:<uuid>`) — which is the only reason these tests
    /// can run in parallel at all: the denial ledger is process-global and keyed
    /// by session, and its session-pause flag is sticky, so two tests sharing a
    /// key would share a bucket and become order-dependent.
    ///
    /// That isolation is incidental — nothing here would fail loudly if
    /// `ephemeral()` ever became deterministic. [`sid_is_unique_per_call`] pins
    /// it, so the day it changes, one obvious test breaks instead of a dozen
    /// unrelated ones flaking.
    fn sid() -> SessionId {
        crate::routing::session_key::SessionKey::ephemeral("ws-test")
    }

    #[test]
    fn sid_is_unique_per_call() {
        assert_ne!(
            sid().to_string(),
            sid().to_string(),
            "every test must own its session: the denial ledger is process-global \
             and keyed by session, and its pause flag is sticky"
        );
    }

    fn build_gate_auto_deny() -> Arc<ApprovalGate> {
        // No requester → ApprovalGate::request_approval_for_action returns Denied.
        Arc::new(ApprovalGate::new(None))
    }

    fn build_gate_with(outcome: ApprovalOutcome) -> Arc<ApprovalGate> {
        Arc::new(ApprovalGate::new(Some(Arc::new(FixedRequester::new(
            outcome,
        )))))
    }

    fn build_sandbox(
        tmp: &tempfile::TempDir,
        driver: Arc<dyn OsSandboxDriverTrait>,
        gate: Arc<ApprovalGate>,
        hooks: SandboxHooks,
    ) -> WorkspaceSandbox {
        WorkspaceSandbox::new(tmp.path().to_path_buf(), driver, gate, hooks)
    }

    #[tokio::test]
    async fn workspace_is_created_on_first_execute() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        let session = sid();
        let expected_dir = tmp.path().join(session_key_to_filename(&session));

        // Dir does not exist before first execute.
        assert!(!expected_dir.exists());

        let cmd = SandboxCommand {
            session_id: session.clone(),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec!["hi".into()],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::strict(),
            timeout: None,
        };
        let output = sandbox.execute(cmd.clone()).await.expect("first execute");
        assert_eq!(output.exit_code, Some(0));
        assert!(expected_dir.exists(), "workspace dir should be created");

        // Second execute reuses the same directory (idempotent) and still runs.
        let _ = sandbox.execute(cmd).await.expect("second execute");
        assert!(expected_dir.exists());
        // Driver saw both invocations.
        assert_eq!(*driver.run_count.read().await, 2);
    }

    #[tokio::test]
    async fn a_destructive_shell_command_dispatches_only_after_single_use_approval() {
        use crate::sandbox::command_policy::{CommandPolicy, CommandPolicyHook, EnforcementMode};
        use crate::session::events::SessionEvent;
        use crate::session::service::SessionService as _;

        struct InspectPark {
            sessions: Arc<crate::session::InProcessActorSessionService>,
            session: SessionId,
            identity: crate::approval::CallIdentity,
            outcome: ApprovalOutcome,
        }

        #[async_trait]
        impl ApprovalRequester for InspectPark {
            async fn request_approval(
                &self,
                action: &crate::sandbox::exec_approval::ApprovalAction,
            ) -> crate::sandbox::exec_approval::ApprovalResponse {
                assert_eq!(
                    action.allowed_decisions,
                    crate::exec::allowed_decisions::once_only()
                );
                assert!(action.grant_key.is_none());
                let rows = self
                    .sessions
                    .get_events(&self.session, None, None)
                    .await
                    .unwrap();
                assert_eq!(
                    rows.len(),
                    1,
                    "requester must observe its park before answering"
                );
                assert!(matches!(
                    &rows[0].event,
                    SessionEvent::ToolCallParked { turn_id, call_id, reason: crate::session::events::ParkReason::Approval }
                        if *turn_id == self.identity.turn_id && *call_id == self.identity.call_id
                ));
                self.outcome.into()
            }
        }

        let sessions = crate::session::in_process::install_test_session_service();
        for outcome in [
            ApprovalOutcome::Denied,
            ApprovalOutcome::Timeout,
            ApprovalOutcome::Unavailable,
            ApprovalOutcome::ApprovedForSession,
            ApprovalOutcome::ApprovedAlways,
            ApprovalOutcome::Approved,
        ] {
            let tmp = tempfile::tempdir().unwrap();
            let session = sid();
            let identity = crate::approval::CallIdentity {
                turn_id: uuid::Uuid::new_v4(),
                call_id: "one-shot-shell".into(),
            };
            let driver = Arc::new(LogReadingDriver {
                sessions: sessions.clone(),
                session: session.clone(),
                seen_at_spawn: Mutex::new(None),
            });
            let hooks = SandboxHooks::new().with_before(Arc::new(CommandPolicyHook::new(
                CommandPolicy::defaults(EnforcementMode::Block),
            )));
            let gate = Arc::new(ApprovalGate::new(Some(Arc::new(InspectPark {
                sessions: sessions.clone(),
                session: session.clone(),
                identity: identity.clone(),
                outcome,
            }))));
            let sandbox = build_sandbox(&tmp, driver.clone(), gate, hooks);
            let result = crate::approval::with_call_identity(
                Some(identity.clone()),
                sandbox.execute(SandboxCommand {
                    session_id: session.clone(),
                    tool_name: "bash".into(),
                    program: "bash".into(),
                    args: vec!["-s".into()],
                    env: HashMap::new(),
                    stdin: Some(b"git reset --hard HEAD".to_vec()),
                    cwd: None,
                    capabilities: SandboxCapabilities::strict(),
                    timeout: None,
                }),
            )
            .await;
            let rows = sessions.get_events(&session, None, None).await.unwrap();
            assert_eq!(rows.len(), 2, "{outcome:?}: park and release: {rows:?}");
            assert!(matches!(
                &rows[0].event,
                SessionEvent::ToolCallParked { turn_id, call_id, reason: crate::session::events::ParkReason::Approval }
                    if *turn_id == identity.turn_id && *call_id == identity.call_id
            ));
            if outcome == ApprovalOutcome::Approved {
                result.expect("a one-shot approval runs the command");
                assert_eq!(driver.seen(), ["tool_call_parked", "tool_call_approved"]);
                assert!(matches!(
                    &rows[1].event,
                    SessionEvent::ToolCallApproved { turn_id, call_id, .. }
                        if *turn_id == identity.turn_id && *call_id == identity.call_id
                ));
            } else {
                assert!(matches!(result, Err(SandboxError::CapabilityDenied { .. })));
                assert!(driver.seen_at_spawn.lock().unwrap().is_none());
                let SessionEvent::ToolCallDenied {
                    turn_id,
                    call_id,
                    reason,
                    ..
                } = &rows[1].event
                else {
                    panic!("{outcome:?}: missing denied release: {rows:?}");
                };
                assert_eq!((*turn_id, call_id), (identity.turn_id, &identity.call_id));
                assert_eq!(
                    reason.starts_with("user did not approve"),
                    outcome == ApprovalOutcome::Denied
                );
            }
        }
    }

    /// `denial_signatures` is defaulted so that every existing test double —
    /// this one included — keeps compiling and stays silent about a dialect it
    /// has no business claiming.
    #[test]
    fn a_driver_that_never_overrides_the_dialect_declares_none() {
        assert!(FakeDriver::new().denial_signatures().is_empty());
    }

    #[tokio::test]
    async fn cwd_outside_workspace_root_is_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(&tmp, driver, build_gate_auto_deny(), SandboxHooks::new());
        let err = sandbox
            .execute(SandboxCommand {
                session_id: sid(),
                tool_name: "bash".into(),
                program: "echo".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: Some("/usr/bin".into()),
                capabilities: SandboxCapabilities::strict(),
                timeout: None,
            })
            .await
            .expect_err("cwd outside root must be denied");
        assert!(matches!(err, SandboxError::CapabilityDenied { .. }));
    }

    #[tokio::test]
    async fn cwd_real_subdir_inside_workspace_is_accepted() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(&tmp, driver, build_gate_auto_deny(), SandboxHooks::new());
        let session = sid();
        // Materialise the session workspace dir, then a real subdir in it.
        let ws_dir = tmp.path().join(session_key_to_filename(&session));
        tokio::fs::create_dir_all(ws_dir.join("sub")).await.unwrap();
        sandbox
            .execute(SandboxCommand {
                session_id: session,
                tool_name: "bash".into(),
                program: "echo".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: Some("sub".into()),
                capabilities: SandboxCapabilities::strict(),
                timeout: None,
            })
            .await
            .expect("a real subdirectory inside the workspace must be accepted");
    }

    /// BUG-3 regression: a symlink that lives inside the workspace but
    /// resolves outside it passes a purely lexical `starts_with` check.
    /// Canonicalisation must reject it.
    #[cfg(unix)]
    #[tokio::test]
    async fn cwd_symlink_escaping_workspace_is_denied() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(&tmp, driver, build_gate_auto_deny(), SandboxHooks::new());
        let session = sid();
        let ws_dir = tmp.path().join(session_key_to_filename(&session));
        tokio::fs::create_dir_all(&ws_dir).await.unwrap();
        // `escape` is lexically inside the workspace but points outside it.
        std::os::unix::fs::symlink(outside.path(), ws_dir.join("escape")).unwrap();
        let err = sandbox
            .execute(SandboxCommand {
                session_id: session,
                tool_name: "bash".into(),
                program: "echo".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: Some("escape".into()),
                capabilities: SandboxCapabilities::strict(),
                timeout: None,
            })
            .await
            .expect_err("a symlink escaping the workspace must be denied");
        assert!(matches!(err, SandboxError::CapabilityDenied { .. }));
    }

    /// TOCTOU regression: the first cwd containment check runs *before* the
    /// approval gate parks the call on a human. A sibling command running in
    /// the same session workspace (which the sandboxed process may write to)
    /// only has to swap one component of the approved cwd for a symlink while
    /// the card sits on someone's screen. The post-approval re-check is the
    /// only thing standing between that swap and `exec`.
    #[cfg(unix)]
    #[tokio::test]
    async fn cwd_swapped_for_escaping_symlink_during_approval_wait_is_denied() {
        /// Approves — but rewrites the approved cwd out of the jail first,
        /// standing in for a concurrently-running sibling command.
        struct SwappingRequester {
            sub: PathBuf,
            target: PathBuf,
        }
        #[async_trait]
        impl ApprovalRequester for SwappingRequester {
            async fn request_approval(
                &self,
                _action: &crate::sandbox::exec_approval::ApprovalAction,
            ) -> crate::sandbox::exec_approval::ApprovalResponse {
                // Off-thread so the requester never blocks the executor: a
                // future helper that mirrors this test should not carry the
                // "block-inside-async" foot-gun forward.
                let sub = self.sub.clone();
                let target = self.target.clone();
                tokio::task::spawn_blocking(move || {
                    std::fs::remove_dir(&sub).expect("remove the approved cwd");
                    std::os::unix::fs::symlink(&target, &sub).expect("plant the symlink");
                })
                .await
                .expect("swap task");
                ApprovalOutcome::Approved.into()
            }
        }

        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let session = sid();
        let ws_dir = tmp.path().join(session_key_to_filename(&session));
        tokio::fs::create_dir_all(ws_dir.join("sub")).await.unwrap();

        let driver = Arc::new(FakeDriver::new());
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let gate = Arc::new(ApprovalGate::new(Some(Arc::new(SwappingRequester {
            sub: ws_dir.join("sub"),
            target: outside.path().to_path_buf(),
        }))));
        let sandbox = build_sandbox(&tmp, driver_trait, gate, SandboxHooks::new());

        let err = sandbox
            .execute(SandboxCommand {
                session_id: session,
                tool_name: "bash".into(),
                program: "curl".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: Some("sub".into()),
                // Elevated → the approval gate, and therefore the wait, is on
                // this call's path.
                capabilities: SandboxCapabilities {
                    network: NetworkPolicy::AllowAll,
                    ..SandboxCapabilities::strict()
                },
                timeout: None,
            })
            .await
            .expect_err("a cwd swapped out during the approval wait must be denied");
        match err {
            SandboxError::CapabilityDenied { reason } => assert!(
                reason.contains("while waiting for approval"),
                "the refusal must say the path stopped being contained DURING the wait — \
                 'never was contained' is a different incident: {reason}"
            ),
            other => panic!("expected CapabilityDenied, got {other:?}"),
        }
        assert_eq!(
            *driver.run_count.read().await,
            0,
            "the command must never reach the OS driver"
        );
    }

    /// Strict calls still cross the asynchronous provider dispatch boundary.
    /// An in-workspace symlink under a writable parent must stop before dispatch.
    #[cfg(unix)]
    #[tokio::test]
    async fn writable_symlink_cwd_is_denied_without_an_approval_wait() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        let session = sid();
        let ws_dir = tmp.path().join(session_key_to_filename(&session));
        tokio::fs::create_dir_all(ws_dir.join("real"))
            .await
            .unwrap();
        std::os::unix::fs::symlink(ws_dir.join("real"), ws_dir.join("link")).unwrap();

        let error = sandbox
            .execute(SandboxCommand {
                session_id: session,
                tool_name: "bash".into(),
                program: "echo".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: Some("link".into()),
                capabilities: SandboxCapabilities::strict(),
                timeout: None,
            })
            .await
            .expect_err("a writable cwd symlink must stop before provider dispatch");
        assert!(matches!(error, SandboxError::CapabilityDenied { .. }));
        assert_eq!(*driver.run_count.read().await, 0);
    }

    /// An approval that changes nothing must still execute — the re-check is a
    /// containment guard, not a blanket tax on approved commands.
    #[tokio::test]
    async fn unchanged_cwd_survives_the_post_approval_recheck() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        );
        let session = sid();
        let ws_dir = tmp.path().join(session_key_to_filename(&session));
        tokio::fs::create_dir_all(ws_dir.join("sub")).await.unwrap();
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };

        // Explicit subdir …
        sandbox
            .execute(SandboxCommand {
                session_id: session.clone(),
                tool_name: "bash".into(),
                program: "curl".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: Some("sub".into()),
                capabilities: elevated.clone(),
                timeout: None,
            })
            .await
            .expect("an unchanged subdir must survive the re-check");
        // … and the `cwd: None` workspace-root case, whose approved path is
        // lexical while the re-check resolves canonically (on macOS the
        // tempdir sits under the `/var → /private/var` symlink, so a naive
        // string comparison of the two forms would refuse every approved call).
        sandbox
            .execute(SandboxCommand {
                session_id: session,
                tool_name: "bash".into(),
                program: "curl".into(),
                args: vec![],
                env: HashMap::new(),
                stdin: None,
                cwd: None,
                capabilities: SandboxCapabilities {
                    // Wider than the cached grant above, so this call asks
                    // again instead of short-circuiting on `granted_elevations`.
                    fs_write: vec!["/tmp".into()],
                    ..elevated
                },
                timeout: None,
            })
            .await
            .expect("the workspace root must survive the re-check");
        assert_eq!(*driver.run_count.read().await, 2);
    }

    /// A requester that signals "the card is up" and then never answers —
    /// the park, frozen at the instant the test wants to look at the log.
    struct NeverAnswers {
        asked: Arc<tokio::sync::Notify>,
    }

    #[async_trait::async_trait]
    impl ApprovalRequester for NeverAnswers {
        async fn request_approval(
            &self,
            _action: &crate::sandbox::exec_approval::ApprovalAction,
        ) -> crate::sandbox::exec_approval::ApprovalResponse {
            self.asked.notify_one();
            std::future::pending().await
        }
    }

    #[tokio::test(start_paused = true)]
    async fn sandbox_command_deadline_expires_during_cold_startup_without_dispatch() {
        let tmp = tempfile::tempdir().unwrap();
        let started = Arc::new(tokio::sync::Notify::new());
        let driver = Arc::new(FakeDriver {
            startup: Some(started.clone()),
            ..FakeDriver::new()
        });
        let requester = Arc::new(FixedRequester::new(ApprovalOutcome::Approved));
        let calls = requester.calls.clone();
        let sandbox = build_sandbox(
            &tmp,
            driver.clone(),
            Arc::new(ApprovalGate::new(Some(requester))),
            SandboxHooks::new(),
        );
        let mut command = workspace_probe_command(None);
        command.capabilities.network = NetworkPolicy::AllowAll;
        command.timeout = Some(Duration::from_secs(1));
        let execute = sandbox.execute(command);
        let (result, ()) = tokio::join!(execute, async {
            started.notified().await;
            tokio::time::advance(Duration::from_secs(1)).await;
        });
        assert!(
            matches!(result, Err(SandboxError::Timeout { .. })),
            "{result:?}"
        );
        assert_eq!(*calls.read().await, 1);
        assert_eq!(*driver.run_count.read().await, 0);
    }

    #[tokio::test]
    async fn yield_during_approval_then_cancel_never_reaches_the_driver() {
        use crate::builtin_tools::bash_exec::{BashExecArgs, BashExecTool};
        use crate::tools::AlephTool;

        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let asked = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(ApprovalGate::new(Some(Arc::new(NeverAnswers {
            asked: Arc::clone(&asked),
        }))));
        let sandbox = build_sandbox(&tmp, driver.clone(), gate, SandboxHooks::new());
        let tool = BashExecTool::new().with_sandbox(Arc::new(sandbox));
        crate::sandbox::context::SESSION_ID
            .scope(sid(), async {
                let started = tool
                    .call(
                        serde_json::from_value::<BashExecArgs>(serde_json::json!({
                            "cmd": "printf harmless", "allow_network": true, "yield_ms": 25
                        }))
                        .unwrap(),
                    )
                    .await
                    .unwrap();
                let response: serde_json::Value = serde_json::from_str(&started.stdout).unwrap();
                assert_eq!(response["status"], "starting");
                let id = response["process_id"].as_u64().unwrap();
                tokio::time::timeout(Duration::from_secs(2), asked.notified())
                    .await
                    .expect("the actual sandbox approval step was reached");

                for (action, expected) in [("kill", "stopping"), ("wait", "killed")] {
                    let result = tool
                        .call(
                            serde_json::from_value(serde_json::json!({
                                "process_action": action, "process_id": id, "timeout": 2
                            }))
                            .unwrap(),
                        )
                        .await
                        .unwrap();
                    let response: serde_json::Value = serde_json::from_str(&result.stdout).unwrap();
                    assert_eq!(response["status"], expected);
                }
            })
            .await;
        assert_eq!(*driver.run_count.read().await, 0);
    }

    /// §6.1 at the capability card: the `ToolCallParked { Approval }` row is
    /// readable through the real actor service at the instant the requester
    /// is entered — before anyone could answer, and before any command could
    /// spawn. Twin of `tests/parked_gate_integration.rs` for the confirm gate.
    /// `sid()` is ephemeral, so the shared test service's other users cannot
    /// interleave rows here.
    #[tokio::test]
    async fn the_capability_card_is_in_the_log_before_the_requester_is_reached() {
        use crate::session::events::{ParkReason, SessionEvent, TurnId};
        use crate::session::service::SessionService as _;
        let sessions = crate::session::in_process::install_test_session_service();
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let asked = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new(ApprovalGate::new(Some(Arc::new(NeverAnswers {
            asked: asked.clone(),
        }))));
        let sandbox = build_sandbox(&tmp, driver, gate, SandboxHooks::new());
        let session = sid();
        let cmd = SandboxCommand {
            session_id: session.clone(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec![],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities {
                network: NetworkPolicy::AllowAll,
                ..SandboxCapabilities::strict()
            },
            timeout: None,
        };
        let identity = crate::approval::CallIdentity {
            turn_id: TurnId::new_v4(),
            call_id: "toolu_elevated".into(),
        };
        let run = tokio::spawn(crate::approval::with_call_identity(
            Some(identity),
            async move { sandbox.execute(cmd).await },
        ));

        asked.notified().await;
        let rows = sessions.get_events(&session, None, None).await.unwrap();
        let parks = rows
            .iter()
            .filter(|r| {
                matches!(
                    &r.event,
                    SessionEvent::ToolCallParked {
                        call_id,
                        reason: ParkReason::Approval,
                        ..
                    } if call_id == "toolu_elevated"
                )
            })
            .count();
        assert_eq!(
            (parks, rows.len()),
            (1, 1),
            "one park row and nothing else, landed before the card was raised: {rows:?}"
        );
        run.abort();
    }

    /// A driver that reads this session's log at the instant the sandbox
    /// hands it the command — the spawn, frozen where the test wants to look.
    /// What it saw is the answer to "what does the log say about this call
    /// while the command is running?", which is exactly what a crash during
    /// the command would leave for the next boot.
    struct LogReadingDriver {
        sessions: Arc<crate::session::in_process::InProcessActorSessionService>,
        session: SessionId,
        seen_at_spawn: Mutex<Option<Vec<&'static str>>>,
    }

    impl LogReadingDriver {
        fn seen(&self) -> Vec<&'static str> {
            self.seen_at_spawn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clone()
                .expect("the driver was reached")
        }
    }

    #[async_trait]
    impl OsSandboxDriverTrait for LogReadingDriver {
        fn platform(&self) -> &'static str {
            "fake"
        }

        fn is_supported(&self) -> bool {
            true
        }

        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            _env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            use crate::session::service::SessionService as _;
            let rows = self
                .sessions
                .get_events(&self.session, None, None)
                .await
                .expect("the log is readable");
            *self.seen_at_spawn.lock().unwrap_or_else(|e| e.into_inner()) = Some(
                rows.iter()
                    .map(|r| crate::session::store::event_type_tag(&r.event))
                    .collect(),
            );
            Ok(SandboxOutput {
                stdout: b"ok".to_vec(),
                exit_code: Some(0),
                duration_ms: 5,
                ..Default::default()
            })
        }
    }

    /// One elevated command under one call identity, through a gate that
    /// answers `outcome` at once, on a session of the test's own.
    async fn run_elevated_through(
        outcome: ApprovalOutcome,
        call_id: &str,
    ) -> (
        Arc<LogReadingDriver>,
        Result<SandboxOutput, SandboxError>,
        Vec<&'static str>,
    ) {
        use crate::session::events::TurnId;
        use crate::session::service::SessionService as _;
        let sessions = crate::session::in_process::install_test_session_service();
        let tmp = tempfile::tempdir().unwrap();
        let session = sid();
        let driver = Arc::new(LogReadingDriver {
            sessions: sessions.clone(),
            session: session.clone(),
            seen_at_spawn: Mutex::new(None),
        });
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_with(outcome),
            SandboxHooks::new(),
        );
        let cmd = SandboxCommand {
            session_id: session.clone(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec![],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities {
                network: NetworkPolicy::AllowAll,
                ..SandboxCapabilities::strict()
            },
            timeout: None,
        };
        let identity = crate::approval::CallIdentity {
            turn_id: TurnId::new_v4(),
            call_id: call_id.into(),
        };
        let result =
            crate::approval::with_call_identity(Some(identity), sandbox.execute(cmd)).await;
        let after: Vec<&'static str> = sessions
            .get_events(&session, None, None)
            .await
            .unwrap()
            .iter()
            .map(|r| crate::session::store::event_type_tag(&r.event))
            .collect();
        (driver, result, after)
    }

    /// The park's RELEASE (final review C1). An approved capability card
    /// leaves `ToolCallParked` and then `ToolCallApproved` in the log, and
    /// both are there BEFORE the driver spawns the command — so a crash
    /// while the command runs (or after it ran, before its receipt) reduces
    /// to OUTCOME UNKNOWN, not to "never ran … call it again" on a `git push`
    /// that already happened. Read from inside the driver, at the spawn: a
    /// release written after the command returned would satisfy a read taken
    /// after `execute` and still leave every crash inside the command
    /// fail-open. Reddens if the approved arm stops emitting, or emits after
    /// the spawn.
    #[tokio::test]
    async fn an_approved_capability_card_is_released_in_the_log_before_the_spawn() {
        let (driver, result, after) =
            run_elevated_through(ApprovalOutcome::Approved, "toolu_elevated_ok").await;
        result.expect("an approved elevation runs the command");
        assert_eq!(
            driver.seen(),
            ["tool_call_parked", "tool_call_approved"],
            "park then release, both landed before the driver was handed the command"
        );
        assert_eq!(
            after,
            ["tool_call_parked", "tool_call_approved"],
            "and the gate wrote nothing else after the spawn"
        );
    }

    /// The deny arm speaks too (the twin the release must not be missing —
    /// criterion #16): a refused card leaves `ToolCallParked` then
    /// `ToolCallDenied`, and the driver is never reached. `Denied` names the
    /// user; `Unavailable` (nobody was asked) does not — the same one
    /// sentence the confirm gate writes, so a reader of the log cannot be
    /// told "the user said no" by a transport failure.
    #[tokio::test]
    async fn a_refused_capability_card_leaves_park_then_denied_and_never_spawns() {
        use crate::session::events::SessionEvent;
        use crate::session::service::SessionService as _;
        for (outcome, names_the_user) in [
            (ApprovalOutcome::Denied, true),
            (ApprovalOutcome::Unavailable, false),
        ] {
            let (driver, result, after) = run_elevated_through(outcome, "toolu_elevated_no").await;
            assert!(
                matches!(result, Err(SandboxError::CapabilityDenied { .. })),
                "{outcome:?}: refused, got {result:?}"
            );
            assert!(
                driver
                    .seen_at_spawn
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .is_none(),
                "{outcome:?}: the driver must not be reached"
            );
            assert_eq!(
                after,
                ["tool_call_parked", "tool_call_denied"],
                "{outcome:?}"
            );
            let rows = crate::session::in_process::install_test_session_service()
                .get_events(&driver.session, None, None)
                .await
                .unwrap();
            let SessionEvent::ToolCallDenied { reason, .. } = &rows[1].event else {
                panic!(
                    "{outcome:?}: second row is the denial, got {:?}",
                    rows[1].event
                );
            };
            assert_eq!(
                reason.starts_with("user did not approve"),
                names_the_user,
                "{outcome:?}: the trail names the user only for a human decision: {reason}"
            );
        }
    }

    #[test]
    fn revalidate_accepts_an_unchanged_real_subdir() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        let approved = std::fs::canonicalize(root.join("sub")).unwrap();
        let ok = revalidate_cwd_containment(root, &root.join("sub"), &approved)
            .expect("nothing changed");
        assert_eq!(ok, approved);
    }

    #[test]
    fn revalidate_accepts_the_workspace_root_itself() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        // `cwd: None` hands both `requested` and `approved` the LEXICAL root,
        // which on macOS differs from its canonical form.
        revalidate_cwd_containment(root, root, root).expect("the root itself must pass");
    }

    /// The whole point: the same helper says yes, then no, when a component is
    /// swapped for an escaping symlink between the two calls.
    #[cfg(unix)]
    #[test]
    fn revalidate_rejects_a_component_swapped_for_an_escaping_symlink() {
        let tmp = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        let requested = root.join("sub");
        let approved = std::fs::canonicalize(&requested).unwrap();
        revalidate_cwd_containment(root, &requested, &approved).expect("first pass: contained");

        std::fs::remove_dir(&requested).unwrap();
        std::os::unix::fs::symlink(outside.path(), &requested).unwrap();

        let err = revalidate_cwd_containment(root, &requested, &approved)
            .expect_err("second pass must refuse the swapped path");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied");
        };
        assert!(
            reason.contains("left the workspace root")
                && reason.contains("while waiting for approval"),
            "must name both what happened and when: {reason}"
        );
    }

    /// A swap that lands *inside* the workspace is contained but not pinned:
    /// the component is now a symlink the sandboxed process can re-point again
    /// before `exec`, so it is refused rather than raced.
    ///
    /// Note which check catches it. The identity comparison cannot: `approved`
    /// is a *path*, not an inode, so re-canonicalising it walks straight
    /// through the symlink that was just planted at that very path and agrees
    /// with the new target. Swapping the last component is exactly the case
    /// the swappability check exists for.
    #[cfg(unix)]
    #[test]
    fn revalidate_rejects_an_in_root_symlink_component() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        std::fs::create_dir(root.join("other")).unwrap();
        let requested = root.join("sub");
        let approved = std::fs::canonicalize(&requested).unwrap();

        std::fs::remove_dir(&requested).unwrap();
        std::os::unix::fs::symlink(root.join("other"), &requested).unwrap();

        let err = revalidate_cwd_containment(root, &requested, &approved)
            .expect_err("an in-root swap is still a swap");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied");
        };
        assert!(
            reason.contains("crosses writable symlink"),
            "must name the swappable component: {reason}"
        );
    }

    /// Pins the identity branch: an *intermediate* component re-pointed at a
    /// different in-root directory leaves the approved path itself intact, so
    /// the two canonical forms genuinely disagree and the refusal says the cwd
    /// changed rather than merely that it is swappable.
    #[cfg(unix)]
    #[test]
    fn revalidate_rejects_an_intermediate_component_repointed_in_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("mid2").join("leaf")).unwrap();
        std::fs::create_dir_all(root.join("mid3").join("leaf")).unwrap();
        std::os::unix::fs::symlink(root.join("mid2"), root.join("mid")).unwrap();
        let requested = root.join("mid").join("leaf");
        let approved = std::fs::canonicalize(&requested).unwrap();

        std::fs::remove_file(root.join("mid")).unwrap();
        std::os::unix::fs::symlink(root.join("mid3"), root.join("mid")).unwrap();

        let err = revalidate_cwd_containment(root, &requested, &approved)
            .expect_err("the approved directory is no longer the one we would chdir into");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied");
        };
        assert!(
            reason.contains("changed while waiting for approval") && reason.contains("mid3"),
            "must say what it resolves to now: {reason}"
        );
    }

    /// A symlink component that resolves to the *exact* directory that was
    /// approved passes both containment and identity — and must still be
    /// refused, because it stays re-pointable right up to `exec`. Nothing but
    /// the swappability check can catch this one.
    #[cfg(unix)]
    #[test]
    fn revalidate_rejects_a_symlink_component_that_currently_agrees() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(root.join("mid2").join("leaf")).unwrap();
        std::os::unix::fs::symlink(root.join("mid2"), root.join("mid")).unwrap();
        let requested = root.join("mid").join("leaf");
        let approved = std::fs::canonicalize(&requested).unwrap();

        let err = revalidate_cwd_containment(root, &requested, &approved)
            .expect_err("a symlink component is re-pointable even when it currently agrees");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied");
        };
        assert!(
            reason.contains("crosses writable symlink") && reason.contains("mid"),
            "must name the swappable component: {reason}"
        );
    }

    #[test]
    fn revalidate_rejects_a_cwd_that_vanished() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        std::fs::create_dir(root.join("sub")).unwrap();
        let requested = root.join("sub");
        let approved = std::fs::canonicalize(&requested).unwrap();
        std::fs::remove_dir(&requested).unwrap();

        let err = revalidate_cwd_containment(root, &requested, &approved)
            .expect_err("a cwd that no longer exists cannot be executed in");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied");
        };
        assert!(
            reason.contains("stopped resolving while waiting for approval"),
            "gone is not the same as never contained: {reason}"
        );
    }

    #[tokio::test]
    async fn approval_denied_returns_capability_denied_error() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        // Elevated request (network) + gate that denies → expect CapabilityDenied.
        let sandbox = build_sandbox(
            &tmp,
            driver,
            build_gate_with(ApprovalOutcome::Denied),
            SandboxHooks::new(),
        );
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        let err = sandbox
            .execute(SandboxCommand {
                session_id: sid(),
                tool_name: "bash".into(),
                program: "curl".into(),
                args: vec!["https://example.com".into()],
                env: HashMap::new(),
                stdin: None,
                cwd: None,
                capabilities: elevated,
                timeout: None,
            })
            .await
            .expect_err("denied approval must surface CapabilityDenied");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied, got {err:?}");
        };
        // The denial ledger's agent hint must reach the model-facing reason —
        // a generic "denied" lets the agent blind-retry; the hint tells it to
        // change approach instead.
        assert!(
            reason.contains("do not re-request"),
            "live denial reason must carry the agent hint; got: {reason}"
        );
    }

    /// Driver that supports managed spawn and counts how many children it
    /// started. The child is a real trivial process so `ManagedChild` is real.
    #[derive(Default)]
    struct ManagedFakeDriver {
        spawned: Arc<std::sync::atomic::AtomicU32>,
        admission: Mutex<Option<(SandboxCapabilities, PathBuf)>>,
    }

    #[async_trait]
    impl OsSandboxDriverTrait for ManagedFakeDriver {
        fn platform(&self) -> &'static str {
            "fake-managed"
        }

        fn is_supported(&self) -> bool {
            true
        }

        fn execution_policy(
            &self,
            capabilities: &SandboxCapabilities,
            cwd: &Path,
        ) -> Result<ExecutionPolicy, SandboxError> {
            *self.admission.lock().unwrap() = Some((capabilities.clone(), cwd.to_path_buf()));
            Ok(ExecutionPolicy {
                capabilities: capabilities.clone(),
                root: cwd.to_owned(),
                dispatch_paths: None,
                provider_generation: None,
            })
        }

        fn managed_spawn_preflight(&self) -> Result<(), SandboxError> {
            Ok(())
        }

        async fn spawn_managed(
            &self,
            _program: &str,
            _args: &[String],
            _env: &HashMap<String, String>,
            cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
        ) -> Result<crate::sandbox::managed::ManagedChild, SandboxError> {
            assert_eq!(self.admission.lock().unwrap().as_ref().unwrap().1, cwd);
            self.spawned
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            #[cfg(windows)]
            let mut command = {
                let mut c = tokio::process::Command::new("cmd");
                c.args(["/C", "exit 0"]);
                c
            };
            #[cfg(not(windows))]
            let mut command = tokio::process::Command::new("true");
            let child = command
                .current_dir(cwd)
                .stdin(std::process::Stdio::piped())
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .kill_on_drop(true)
                .spawn()
                .map_err(|e| SandboxError::Io(e.to_string()))?;
            Ok(crate::sandbox::managed::ManagedChild {
                process: Box::new(crate::sandbox::managed::TokioManagedProcess::new(child)?),
                keepalive: None,
            })
        }

        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            _env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            Ok(SandboxOutput::default())
        }
    }

    fn managed_command(capabilities: SandboxCapabilities) -> SandboxCommand {
        SandboxCommand {
            session_id: sid(),
            tool_name: "browser_companion".into(),
            program: "dev-server".into(),
            args: vec![],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities,
            timeout: None,
        }
    }

    #[tokio::test]
    async fn fixed_git_provider_failure_precedes_command_confirmation() {
        struct Confirm;
        #[async_trait]
        impl crate::sandbox::hooks::SandboxBeforeHook for Confirm {
            async fn before(&self, _: SandboxHookContext<'_>) -> SandboxHookResult {
                SandboxHookResult::Confirm {
                    reason: "fixed query".into(),
                }
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let requester = Arc::new(FixedRequester::new(ApprovalOutcome::Approved));
        let calls = requester.calls.clone();
        let mut driver = FakeDriver::new();
        let started = Arc::new(tokio::sync::Notify::new());
        driver.startup = Some(started.clone());
        let sandbox = build_sandbox(
            &tmp,
            Arc::new(driver),
            Arc::new(ApprovalGate::new(Some(requester))),
            SandboxHooks::new().with_before(Arc::new(Confirm)),
        );
        let mut command = managed_command(SandboxCapabilities::strict());
        command.program = "git".into();
        command.tool_name = "bash".into();
        command.timeout = Some(Duration::from_millis(30));
        let mut pending = None;
        let result = sandbox
            .prepare_command(command, None, Admission::FixedGit(&mut pending))
            .await;
        assert!(matches!(result, Err(SandboxError::Timeout { .. })));
        assert!(
            tokio::time::timeout(Duration::from_secs(1), started.notified())
                .await
                .is_ok()
        );
        assert_eq!(pending.as_deref(), Some("fixed query"));
        assert_eq!(*calls.read().await, 0);
    }

    #[tokio::test]
    async fn sandbox_denied_before_driver_dispatch() {
        use crate::sandbox::shell_lifecycle::ShellLifecycle;

        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(ManagedFakeDriver::default());
        let sandbox: Arc<dyn Sandbox> = Arc::new(build_sandbox(
            &tmp,
            driver.clone(),
            build_gate_with(ApprovalOutcome::Denied),
            SandboxHooks::new(),
        ));
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        sandbox.managed_preflight().expect("driver can spawn");
        let err = sandbox
            .spawn_managed(managed_command(elevated.clone()))
            .await
            .map(|_| ())
            .expect_err("denied approval must refuse");
        assert!(matches!(err, SandboxError::CapabilityDenied { .. }));
        assert!(driver.admission.lock().unwrap().is_none());
        assert_eq!(driver.spawned.load(std::sync::atomic::Ordering::SeqCst), 0);

        struct CancelDuringApproval(Arc<ShellLifecycle>);

        #[async_trait]
        impl ApprovalRequester for CancelDuringApproval {
            async fn request_approval(
                &self,
                _action: &crate::sandbox::exec_approval::ApprovalAction,
            ) -> crate::sandbox::exec_approval::ApprovalResponse {
                self.0.request_cancel();
                std::future::pending().await
            }
        }

        let control = Arc::new(ShellLifecycle::default());
        let driver = Arc::new(FakeDriver::new());
        let gate = Arc::new(ApprovalGate::new(Some(Arc::new(CancelDuringApproval(
            control.clone(),
        )))));
        let sandbox: Arc<dyn Sandbox> = Arc::new(build_sandbox(
            &tmp,
            driver.clone(),
            gate,
            SandboxHooks::new(),
        ));
        let err = tokio::time::timeout(
            Duration::from_secs(5),
            sandbox.execute_controlled(managed_command(elevated), &control),
        )
        .await
        .expect("cancellation must interrupt approval")
        .expect_err("cancelled approval must refuse");
        assert!(
            matches!(err, SandboxError::ExecutionFailed(reason) if reason == "shell launch cancelled")
        );
        assert_eq!(*driver.run_count.read().await, 0);
    }

    #[tokio::test]
    async fn sandbox_managed_admission_preserves_session_and_stdio() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(ManagedFakeDriver::default());
        let sandbox: Arc<dyn Sandbox> = Arc::new(build_sandbox(
            &tmp,
            driver.clone(),
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        ));
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        let mut command = managed_command(elevated.clone());
        let cwd = session_workspace_dir(tmp.path(), &command.session_id).join("service");
        std::fs::create_dir_all(&cwd).unwrap();
        command.cwd = Some(cwd.clone());
        let canonical_cwd = std::fs::canonicalize(&cwd).unwrap();
        sandbox.managed_preflight().unwrap();
        let mut spawn = sandbox
            .spawn_managed(command)
            .await
            .expect("approved spawn");
        assert_eq!(driver.spawned.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            *driver.admission.lock().unwrap(),
            Some((elevated, canonical_cwd))
        );
        assert!(spawn.process.service_pid() > 0);
        let stdio = spawn.process.take_stdio();
        assert!(stdio.stdin.is_some() && stdio.stdout.is_some() && stdio.stderr.is_some());
        drop(stdio);
        let stdio = spawn.process.take_stdio();
        assert!(stdio.stdin.is_none() && stdio.stdout.is_none() && stdio.stderr.is_none());
        assert_eq!(spawn.process.wait().await.unwrap().code, Some(0));
        // Pre-baked stdin is refused: only the owner writes the launch secret.
        let mut with_stdin = managed_command(SandboxCapabilities::strict());
        with_stdin.stdin = Some(b"secret".to_vec());
        assert!(sandbox.spawn_managed(with_stdin).await.is_err());
    }

    /// A managed service is a single process (no tree kill exists): a request
    /// that allows fork/subprocesses is refused before approval and nothing
    /// is spawned, while the same request without it still works.
    #[tokio::test]
    async fn managed_spawn_refuses_a_forking_policy_and_spawns_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let spawned = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(ManagedFakeDriver {
            spawned: Arc::clone(&spawned),
            ..Default::default()
        });
        let sandbox = build_sandbox(
            &tmp,
            driver,
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        );
        let forking = SandboxCapabilities {
            spawn_subprocess: true,
            ..SandboxCapabilities::strict()
        };
        let err = sandbox
            .spawn_managed(managed_command(forking))
            .await
            .map(|_| ())
            .expect_err("fork must be refused");
        assert!(
            matches!(&err, SandboxError::UnsupportedPolicy { feature, .. } if feature == "managed_spawn_fork"),
            "{err:?}"
        );
        assert_eq!(spawned.load(std::sync::atomic::Ordering::SeqCst), 0);
        let mut ok = sandbox
            .spawn_managed(managed_command(SandboxCapabilities::strict()))
            .await
            .expect("single-process request is admitted");
        assert_eq!(spawned.load(std::sync::atomic::Ordering::SeqCst), 1);
        let _ = ok.process.wait().await;
    }

    /// A driver that cannot report the service PID (default / Windows wrapper)
    /// refuses at preflight and at spawn; nothing runs.
    #[tokio::test]
    async fn managed_spawn_is_unsupported_for_a_driver_without_service_pid() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(
            &tmp,
            driver,
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        );
        assert!(matches!(
            sandbox.managed_preflight(),
            Err(SandboxError::UnsupportedPolicy { .. })
        ));
        let err = sandbox
            .spawn_managed(managed_command(SandboxCapabilities::strict()))
            .await
            .map(|_| ())
            .expect_err("unsupported");
        assert!(
            matches!(err, SandboxError::UnsupportedPolicy { .. }),
            "{err:?}"
        );
    }

    /// An unsupported driver must be refused BEFORE the approval gate: an
    /// elevated request against it asks nobody anything and spawns nothing.
    #[tokio::test]
    async fn managed_spawn_on_unsupported_driver_never_raises_an_approval() {
        let tmp = tempfile::tempdir().unwrap();
        let requester = Arc::new(FixedRequester::new(ApprovalOutcome::Approved));
        let calls = Arc::clone(&requester.calls);
        let gate = Arc::new(ApprovalGate::new(Some(requester)));
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(&tmp, driver, gate, SandboxHooks::new());
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        let err = sandbox
            .spawn_managed(managed_command(elevated))
            .await
            .map(|_| ())
            .expect_err("unsupported driver must refuse");
        assert!(
            matches!(&err, SandboxError::UnsupportedPolicy { feature, .. } if feature == "managed_spawn"),
            "{err:?}"
        );
        assert_eq!(
            *calls.read().await,
            0,
            "no approval card for an unsupported host"
        );
    }

    /// The real Windows driver through the real workspace seam: refused with
    /// the typed blocker report, no approval raised, no process started.
    #[cfg(windows)]
    #[tokio::test]
    async fn windows_driver_managed_spawn_is_refused_before_approval() {
        let tmp = tempfile::tempdir().unwrap();
        let requester = Arc::new(FixedRequester::new(ApprovalOutcome::Approved));
        let calls = Arc::clone(&requester.calls);
        let gate = Arc::new(ApprovalGate::new(Some(requester)));
        let driver: Arc<dyn OsSandboxDriverTrait> = crate::sandbox::provider::SandboxProvider::new(
            crate::sandbox::SandboxConfig::default(),
        );
        let sandbox = build_sandbox(&tmp, driver, gate, SandboxHooks::new());
        for caps in [
            SandboxCapabilities::strict(),
            SandboxCapabilities {
                network: NetworkPolicy::AllowAll,
                ..SandboxCapabilities::strict()
            },
        ] {
            for err in [
                sandbox
                    .managed_preflight()
                    .expect_err("windows preflight must refuse"),
                sandbox
                    .spawn_managed(managed_command(caps))
                    .await
                    .map(|_| ())
                    .expect_err("windows spawn must refuse"),
            ] {
                match err {
                    SandboxError::UnsupportedPolicy {
                        feature, reason, ..
                    } => {
                        assert_eq!(feature, "managed_spawn");
                        assert!(!reason.contains("wrapper PID"), "{reason}");
                        assert!(reason.contains("confined service process"), "{reason}");
                    }
                    other => panic!("expected UnsupportedPolicy, got {other:?}"),
                }
            }
        }
        assert_eq!(*calls.read().await, 0, "no approval card on Windows");
    }

    /// Denial ledger circuit breaker: after the first denial is recorded, an
    /// identical elevated request is auto-blocked by the denial ledger
    /// *without* re-prompting, and the model-facing reason must carry the
    /// `RepeatedSameIntent` hint so the agent stops looping.
    #[tokio::test]
    async fn blind_retry_is_auto_blocked_with_ledger_hint() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(
            &tmp,
            driver,
            build_gate_with(ApprovalOutcome::Denied),
            SandboxHooks::new(),
        );
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        // Pin one session so both attempts hash to the same ledger key.
        let session = sid();
        let mk = || SandboxCommand {
            session_id: session.clone(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec!["https://example.com".into()],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: elevated.clone(),
            timeout: None,
        };
        // First attempt: live denial records the refusal in the ledger.
        let _ = sandbox.execute(mk()).await.expect_err("first denied");
        // Second attempt: same intent → auto-blocked by the ledger.
        let err = sandbox
            .execute(mk())
            .await
            .expect_err("blind retry blocked");
        let SandboxError::CapabilityDenied { reason } = err else {
            panic!("expected CapabilityDenied, got {err:?}");
        };
        assert!(
            reason.contains("previously denied this session") && reason.contains("auto-refused"),
            "auto-block reason must carry the RepeatedSameIntent hint; got: {reason}"
        );
    }

    /// REGRESSION — the session-key encoding one. `blind_retry_is_auto_blocked_with_ledger_hint`
    /// above records *and* reads through this same path, so it passes under any
    /// key encoding and cannot see the bug. This test reconstructs the elevation
    /// gate's ledger key from scratch — `ledger_key(session)` + the exact
    /// capability fingerprint — and asserts the refusal is retrievable there.
    ///
    /// The elevation gate used to key the ledger with `session_key_to_filename`
    /// — the SHA-256 encoder that names this session's workspace *directory* —
    /// while the confirm gate used `ledger_key`. Same session, two strings that
    /// never collide, so one global map held two disjoint ledgers, and the
    /// session-wide "3 denials pause the session" breaker really allowed 3 per
    /// *path*. Both gates now share `ledger_key(session)` for the SESSION
    /// dimension (that shared breaker is the real cross-gate invariant). The
    /// per-intent fingerprint stays gate-specific by design — the confirm gate
    /// keys on `grant_fingerprint(tool, json)`, the elevation gate on the
    /// capability summary — so this test verifies the elevation gate's own
    /// blind-retry readback under the shared session key, not per-intent
    /// visibility across gates.
    #[tokio::test]
    async fn an_elevation_refusal_is_visible_to_the_tool_confirm_gate() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(
            &tmp,
            driver,
            build_gate_with(ApprovalOutcome::Denied),
            SandboxHooks::new(),
        );
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        // The denial ledger is process-global, so this test must not share a
        // bucket with any other. It doesn't: `sid()` mints a fresh
        // `agent:ws-test:ephemeral:<uuid>` per call, so every test here already
        // owns its own session.
        let session = sid();

        let denied = sandbox
            .execute(SandboxCommand {
                session_id: session.clone(),
                tool_name: "bash".into(),
                program: "curl".into(),
                args: vec!["https://example.com".into()],
                env: HashMap::new(),
                stdin: None,
                cwd: None,
                capabilities: elevated.clone(),
                timeout: None,
            })
            .await;
        assert!(denied.is_err(), "the elevation must be refused");

        // Look it up exactly as the production elevation gate keys it: on the
        // justification-free capability summary over the normalized caps (never
        // `format_capability_request`, which would fold in a model justification).
        let fingerprint = denial_ledger::action_fingerprint(
            "curl",
            &format_capability_summary("curl", &elevated.normalized()),
        );
        assert_eq!(
            denial_ledger::global().is_blocked(&denial_ledger::ledger_key(&session), &fingerprint),
            Some(denial_ledger::DenialReason::RepeatedSameIntent),
            "the confirm gate must see the refusal the elevation gate recorded — \
             if this is None, the two gates are keying the ledger differently again"
        );
    }

    /// The denial circuit-breaker must be reachable at the ELEVATION gate, not
    /// only the confirm gate — both increment one shared per-session counter.
    /// Three distinct elevation refusals must pause the session, which is the
    /// precondition for the anti-reference-bypass tool-result purge this gate now
    /// fires on the trip edge. (The `purge_all` mechanics themselves are covered
    /// in `tools::result_store`; the process-global store makes a deterministic
    /// purge assertion order-dependent here, so we pin the reachable trip
    /// instead.)
    #[tokio::test]
    async fn three_distinct_elevation_denials_trip_the_session_breaker() {
        let tmp = tempfile::tempdir().unwrap();
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(FakeDriver::new());
        let sandbox = build_sandbox(
            &tmp,
            driver,
            build_gate_with(ApprovalOutcome::Denied),
            SandboxHooks::new(),
        );
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        let session = sid();
        // Three DISTINCT intents (different program → different fingerprint), so
        // each is a fresh denial that advances the session-wide denial counter.
        for program in ["curl", "wget", "nc"] {
            let _ = sandbox
                .execute(SandboxCommand {
                    session_id: session.clone(),
                    tool_name: "bash".into(),
                    program: program.into(),
                    args: vec!["https://example.com".into()],
                    env: HashMap::new(),
                    stdin: None,
                    cwd: None,
                    capabilities: elevated.clone(),
                    timeout: None,
                })
                .await
                .expect_err("each elevation is denied");
        }
        // A brand-new, never-denied intent is now auto-refused: the breaker
        // tripped at the elevation gate (pause outranks per-intent state).
        let fresh = denial_ledger::action_fingerprint(
            "totally-new-program",
            &format_capability_summary("totally-new-program", &elevated.normalized()),
        );
        assert_eq!(
            denial_ledger::global().is_blocked(&denial_ledger::ledger_key(&session), &fresh),
            Some(denial_ledger::DenialReason::ThresholdExceeded),
            "3 distinct elevation denials must pause the session — the breaker is \
             reachable at the elevation gate, so the trip-edge purge can fire here"
        );
    }

    #[tokio::test]
    async fn shell_channel_retired_while_waiting_to_cache_elevation_leaves_no_grant() {
        use crate::sandbox::context::{ShellSubmission, SHELL_SUBMISSION};
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        struct Source(AtomicBool);
        impl ShellSubmission for Source {
            fn submit(&self, send: Box<dyn FnOnce() + '_>) {
                if self.0.load(SeqCst) {
                    send();
                }
            }
        }
        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let requester = FixedRequester::new(ApprovalOutcome::Approved);
        let calls = requester.calls.clone();
        let gate = Arc::new(ApprovalGate::new(Some(Arc::new(requester))));
        let sandbox = build_sandbox(&tmp, driver.clone(), gate, SandboxHooks::new());
        let mut cmd = workspace_probe_command(None);
        cmd.capabilities.network = NetworkPolicy::AllowAll;
        let session = &cmd.session_id;
        let ws = sandbox
            .for_session(session, sandbox.jail_root_for(session, None), false)
            .await
            .unwrap();
        let reader = ws.granted_elevations.read().await;
        let live = Arc::new(Source(AtomicBool::new(true)));
        let mut pending =
            Box::pin(SHELL_SUBMISSION.scope(Some(live.clone()), sandbox.execute(cmd)));
        tokio::select! {
            biased;
            _ = &mut pending => panic!("the grant writer must wait for the reader"),
            _ = async {
                while *calls.read().await == 0 {
                    tokio::task::yield_now().await;
                }
            } => {},
            _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => panic!("approval not requested"),
        }
        live.0.store(false, SeqCst);
        drop(reader);
        assert!(matches!(
            pending.await,
            Err(SandboxError::CapabilityDenied { .. })
        ));
        assert!(ws.granted_elevations.read().await.is_empty());
        assert_eq!(*driver.run_count.read().await, 0);
    }

    #[tokio::test]
    async fn approval_approved_caches_grant_for_session() {
        let tmp = tempfile::tempdir().unwrap();
        let driver = Arc::new(FakeDriver::new());
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let requester = FixedRequester::new(ApprovalOutcome::Approved);
        let calls = requester.calls.clone();
        let gate = Arc::new(ApprovalGate::new(Some(Arc::new(requester))));
        let sandbox = build_sandbox(&tmp, driver_trait, gate, SandboxHooks::new());
        let elevated = SandboxCapabilities {
            network: NetworkPolicy::AllowAll,
            ..SandboxCapabilities::strict()
        };
        // Pin the session id — SessionKey::ephemeral generates a fresh UUID on
        // each call, so the test must reuse a single value for the cache-hit
        // check to exercise the same SessionWorkspace.
        let session = sid();
        let mk = || SandboxCommand {
            session_id: session.clone(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec!["https://example.com".into()],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: elevated.clone(),
            timeout: None,
        };
        // First call asks for approval.
        sandbox.execute(mk()).await.expect("first approved");
        assert_eq!(*calls.read().await, 1);
        // Second call with same-or-narrower caps uses the cached grant.
        sandbox.execute(mk()).await.expect("second cached");
        assert_eq!(*calls.read().await, 1, "grant should be cached");
        assert_eq!(*driver.run_count.read().await, 2);
    }

    #[test]
    fn session_key_filename_is_deterministic_and_hex() {
        // Reuse a single SessionId — SessionKey::ephemeral embeds a fresh UUID
        // per call, which is exactly why we hash to produce the filename.
        let session = sid();
        let a = session_key_to_filename(&session);
        let b = session_key_to_filename(&session);
        assert_eq!(a, b);
        assert_eq!(a.len(), 32, "16-byte digest hex = 32 chars");
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
    }

    #[test]
    fn env_tag_strips_os_prefix() {
        assert_eq!(sandbox_env_tag("macos/seatbelt"), "seatbelt");
        assert_eq!(sandbox_env_tag("linux/bwrap"), "bwrap");
        assert_eq!(sandbox_env_tag("windows/token"), "token");
        assert_eq!(sandbox_env_tag("fake"), "fake");
    }

    /// Recording driver that captures the `env` passed to `run()` so tests
    /// can assert on injected `ALEPH_SANDBOX*` keys.
    #[derive(Default)]
    struct RecordedWorkspace {
        policy_root: PathBuf,
        launch_cwd: PathBuf,
        writable_paths: Vec<PathBuf>,
    }

    struct EnvRecordingDriver {
        supported: bool,
        last_env: Arc<RwLock<HashMap<String, String>>>,
        workspace: Arc<std::sync::Mutex<RecordedWorkspace>>,
    }

    impl EnvRecordingDriver {
        fn new() -> (Self, Arc<RwLock<HashMap<String, String>>>) {
            let last_env = Arc::new(RwLock::new(HashMap::new()));
            (
                Self {
                    supported: true,
                    last_env: last_env.clone(),
                    workspace: Arc::default(),
                },
                last_env,
            )
        }
    }

    #[async_trait]
    impl OsSandboxDriverTrait for EnvRecordingDriver {
        fn platform(&self) -> &'static str {
            "macos/seatbelt"
        }
        fn is_supported(&self) -> bool {
            self.supported
        }
        fn execution_policy(
            &self,
            caps: &SandboxCapabilities,
            policy_root: &Path,
        ) -> Result<ExecutionPolicy, SandboxError> {
            let mut workspace = self.workspace.lock().unwrap();
            workspace.policy_root = policy_root.to_path_buf();
            workspace.writable_paths.clone_from(&caps.fs_write);
            Ok(ExecutionPolicy {
                capabilities: caps.clone(),
                root: policy_root.to_owned(),
                dispatch_paths: None,
                provider_generation: None,
            })
        }
        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            *self.last_env.write().await = env.clone();
            self.workspace.lock().unwrap().launch_cwd = cwd.to_path_buf();
            Ok(SandboxOutput {
                stdout: b"ok".to_vec(),
                exit_code: Some(0),
                duration_ms: 1,
                ..Default::default()
            })
        }
    }

    fn workspace_probe_command(cwd: Option<PathBuf>) -> SandboxCommand {
        SandboxCommand {
            session_id: sid(),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec!["probe".into()],
            env: HashMap::new(),
            stdin: None,
            cwd,
            capabilities: SandboxCapabilities::strict(),
            timeout: None,
        }
    }

    #[tokio::test]
    async fn owned_worktree_separates_launch_cwd_from_policy_root() {
        use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let child = root.join("src");
        std::fs::create_dir(&child).unwrap();
        let (driver, last_env) = EnvRecordingDriver::new();
        let recorded = Arc::clone(&driver.workspace);
        let sandbox = build_sandbox(
            &tmp,
            Arc::new(driver),
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        for binding in [
            ExecWorkspace::Directory(root.clone()),
            ExecWorkspace::worktree_fixture(root.clone(), root.clone()),
        ] {
            let owned = binding.is_owned_worktree();
            with_exec_workspace_binding(
                Some(binding),
                sandbox.execute(workspace_probe_command(Some(child.clone()))),
            )
            .await
            .unwrap();
            let env = last_env.read().await;
            let recorded = recorded.lock().unwrap();
            assert_eq!(recorded.launch_cwd, child);
            assert_eq!(
                recorded.policy_root,
                if owned { &root } else { &child }.as_path()
            );
            if owned {
                assert_eq!(
                    env.get("CARGO_TARGET_DIR"),
                    Some(&root.join("target").to_string_lossy().into_owned())
                );
            } else {
                assert!(!env.contains_key("CARGO_TARGET_DIR"));
            }
        }
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn owned_worktree_under_aliased_parent_uses_canonical_policy_root() {
        use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};

        let tmp = tempfile::tempdir().unwrap();
        let real_parent = tmp.path().join("actual");
        let alias = tmp.path().join("alias");
        let root = real_parent.join("checkout");
        std::fs::create_dir_all(root.join("src")).unwrap();
        std::os::unix::fs::symlink(&real_parent, &alias).unwrap();
        let (driver, _) = EnvRecordingDriver::new();
        let recorded = Arc::clone(&driver.workspace);
        let sandbox = build_sandbox(
            &tmp,
            Arc::new(driver),
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        with_exec_workspace_binding(
            Some(ExecWorkspace::worktree_fixture(
                alias.join("checkout"),
                real_parent,
            )),
            sandbox.execute(workspace_probe_command(Some("src".into()))),
        )
        .await
        .unwrap();
        let recorded = recorded.lock().unwrap();
        assert_eq!(recorded.policy_root, root.canonicalize().unwrap());
        assert_eq!(
            recorded.launch_cwd,
            root.join("src").canonicalize().unwrap()
        );
    }

    #[tokio::test]
    async fn owned_worktree_explicit_write_grant_uses_existing_approval() {
        use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap().join("worktree");
        let sibling = root.with_file_name("sibling");
        std::fs::create_dir(&root).unwrap();
        std::fs::create_dir(&sibling).unwrap();
        for approved in [false, true] {
            let (driver, _) = EnvRecordingDriver::new();
            let recorded = Arc::clone(&driver.workspace);
            let approval = if approved {
                ApprovalOutcome::Approved
            } else {
                ApprovalOutcome::Denied
            };
            let sandbox = build_sandbox(
                &tmp,
                Arc::new(driver),
                build_gate_with(approval),
                SandboxHooks::new(),
            );
            with_exec_workspace_binding(
                Some(ExecWorkspace::worktree_fixture(root.clone(), root.clone())),
                async {
                    sandbox
                        .execute(workspace_probe_command(None))
                        .await
                        .unwrap();
                    assert!(!recorded.lock().unwrap().writable_paths.contains(&sibling));
                    *recorded.lock().unwrap() = RecordedWorkspace::default();

                    let mut command = workspace_probe_command(None);
                    command.capabilities.fs_write.push(sibling.clone());
                    let result = sandbox.execute(command).await;
                    let recorded = recorded.lock().unwrap();
                    if approved {
                        result.unwrap();
                        assert_eq!(recorded.policy_root, root);
                        assert_eq!(recorded.launch_cwd, root);
                        assert!(recorded.writable_paths.contains(&sibling));
                    } else {
                        assert!(matches!(result, Err(SandboxError::CapabilityDenied { .. })));
                        assert!(recorded.launch_cwd.as_os_str().is_empty());
                    }
                },
            )
            .await;
        }
    }

    #[tokio::test]
    async fn missing_owned_worktree_never_recreated_or_launched() {
        use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};

        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("removed-worktree");
        std::fs::create_dir(&root).unwrap();
        use crate::sandbox::hooks::SandboxBeforeHook;

        #[derive(Default)]
        struct CountingHook(std::sync::atomic::AtomicUsize);

        #[async_trait]
        impl SandboxBeforeHook for CountingHook {
            async fn before(&self, _: SandboxHookContext<'_>) -> SandboxHookResult {
                self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                SandboxHookResult::Allow
            }
        }

        let (driver, last_env) = EnvRecordingDriver::new();
        let hooks = Arc::new(CountingHook::default());
        let sandbox = build_sandbox(
            &tmp,
            Arc::new(driver),
            build_gate_auto_deny(),
            SandboxHooks::new().with_before(hooks.clone()),
        );
        let result = with_exec_workspace_binding(
            Some(ExecWorkspace::worktree_fixture(root.clone(), root.clone())),
            async {
                std::fs::remove_dir(&root).unwrap();
                sandbox.execute(workspace_probe_command(None)).await
            },
        )
        .await;

        assert!(result.is_err(), "a removed checkout cannot host execution");
        assert!(!root.exists());
        assert!(last_env.read().await.is_empty(), "the driver must not run");
        assert_eq!(hooks.0.load(std::sync::atomic::Ordering::Relaxed), 0);
    }

    #[cfg(target_os = "macos")]
    #[tokio::test]
    #[ignore = "requires a host that permits native Seatbelt and a checkout outside system scratch"]
    async fn owned_worktree_seatbelt_native_write_boundary() {
        use crate::sandbox::context::with_exec_workspace_binding;
        use crate::sandbox::provider::SandboxProvider;

        let source = std::env::current_dir().unwrap().canonicalize().unwrap();
        let outside = tempfile::tempdir_in(&source).unwrap();
        let excluded = outside.path().join("not-written");
        let worktree = Arc::new(
            crate::sandbox::worktree::create(&source, "seatbelt-verification", None)
                .await
                .unwrap(),
        );
        let root = worktree.path().canonicalize().unwrap();
        let cwd = root.join("src");
        std::fs::create_dir_all(root.join("target")).unwrap();
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = build_sandbox(
            &tmp,
            SandboxProvider::new(crate::sandbox::SandboxConfig::default()),
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        let mut command = workspace_probe_command(Some(cwd.clone()));
        command.program = "/bin/sh".into();
        command.args = vec![
            "-c".into(),
            concat!(
                "test \"$PWD\" = \"$1\" && test \"$CARGO_TARGET_DIR\" = \"$2\" && ",
                "printf scoped > \"$2/sandbox-smoke\" || exit 1; ",
                "if { printf outside; } > \"$3\"; then exit 2; fi"
            )
            .into(),
            "sandbox-smoke".into(),
            cwd.to_string_lossy().into_owned(),
            root.join("target").to_string_lossy().into_owned(),
            excluded.to_string_lossy().into_owned(),
        ];
        let result =
            with_exec_workspace_binding(Some(worktree.exec_workspace()), sandbox.execute(command))
                .await;
        let inside = std::fs::read_to_string(root.join("target/sandbox-smoke"));
        Arc::try_unwrap(worktree).unwrap().cleanup().await.unwrap();
        let output = result.unwrap();
        assert_eq!(
            output.exit_code,
            Some(0),
            "{}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert_eq!(inside.unwrap(), "scoped");
        assert!(!excluded.exists());
    }

    #[tokio::test]
    async fn unavailable_backend_refuses_before_preparing_the_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let (mut driver, last_env) = EnvRecordingDriver::new();
        driver.supported = false;
        let recorded = Arc::clone(&driver.workspace);
        let sandbox = build_sandbox(
            &tmp,
            Arc::new(driver),
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        let session = sid();
        let default_root = sandbox.jail_root_for(&session, None);
        let error = sandbox
            .execute(workspace_probe_command(None))
            .await
            .unwrap_err();
        assert!(matches!(
            error,
            SandboxError::BackendUnavailable {
                platform: "macos/seatbelt",
                ..
            }
        ));
        assert!(!default_root.exists());
        assert!(recorded.lock().unwrap().policy_root.as_os_str().is_empty());
        assert!(last_env.read().await.is_empty());
        assert!(matches!(
            sandbox.summary().unwrap().posture,
            crate::sandbox::summary::SandboxPosture::Configured { .. }
        ));
    }

    #[tokio::test]
    async fn summary_root_matches_session_default_and_actual_driver() {
        let tmp = tempfile::tempdir().unwrap();
        let (driver, _) = EnvRecordingDriver::new();
        let reported = Arc::clone(&driver.workspace);
        let sandbox = build_sandbox(
            &tmp,
            Arc::new(driver),
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        let command = workspace_probe_command(None);
        assert!(sandbox.summary().unwrap().writable_roots.is_empty());
        let summary = crate::sandbox::context::SESSION_ID
            .scope(command.session_id.clone(), async {
                sandbox.summary().unwrap()
            })
            .await;
        sandbox.execute(command).await.unwrap();
        assert_eq!(
            summary.writable_roots,
            vec![reported.lock().unwrap().policy_root.clone()]
        );
    }

    #[tokio::test]
    async fn injects_aleph_sandbox_env_var_with_mechanism_tag() {
        let tmp = tempfile::tempdir().unwrap();
        let (driver, last_env) = EnvRecordingDriver::new();
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = Arc::new(driver);
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        sandbox
            .execute(SandboxCommand {
                session_id: sid(),
                tool_name: "bash".into(),
                program: "echo".into(),
                args: vec!["hi".into()],
                env: HashMap::new(),
                stdin: None,
                cwd: None,
                capabilities: SandboxCapabilities::strict(),
                timeout: None,
            })
            .await
            .expect("execute");
        let env = last_env.read().await;
        assert_eq!(
            env.get("ALEPH_SANDBOX").map(String::as_str),
            Some("seatbelt")
        );
        assert_eq!(
            env.get("ALEPH_SANDBOX_NETWORK_DISABLED")
                .map(String::as_str),
            Some("1"),
            "strict caps deny network → env var must be set"
        );
    }

    #[tokio::test]
    async fn omits_network_disabled_env_var_when_network_allowed() {
        let tmp = tempfile::tempdir().unwrap();
        let (driver, last_env) = EnvRecordingDriver::new();
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = Arc::new(driver);
        // approve any elevation so AllowAll passes
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        );
        sandbox
            .execute(SandboxCommand {
                session_id: sid(),
                tool_name: "bash".into(),
                program: "curl".into(),
                args: vec!["https://example.com".into()],
                env: HashMap::new(),
                stdin: None,
                cwd: None,
                capabilities: SandboxCapabilities {
                    network: crate::sandbox::capabilities::NetworkPolicy::AllowAll,
                    ..Default::default()
                },
                timeout: None,
            })
            .await
            .expect("execute");
        let env = last_env.read().await;
        assert_eq!(
            env.get("ALEPH_SANDBOX").map(String::as_str),
            Some("seatbelt")
        );
        assert!(
            !env.contains_key("ALEPH_SANDBOX_NETWORK_DISABLED"),
            "AllowAll caps must not set the network-disabled annotation"
        );
    }

    #[tokio::test]
    async fn caller_env_wins_over_sandbox_annotation() {
        let tmp = tempfile::tempdir().unwrap();
        let (driver, last_env) = EnvRecordingDriver::new();
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = Arc::new(driver);
        let sandbox = build_sandbox(
            &tmp,
            driver_trait,
            build_gate_auto_deny(),
            SandboxHooks::new(),
        );
        let mut env = HashMap::new();
        env.insert("ALEPH_SANDBOX".to_string(), "explicit-override".to_string());
        sandbox
            .execute(SandboxCommand {
                session_id: sid(),
                tool_name: "bash".into(),
                program: "echo".into(),
                args: vec!["hi".into()],
                env,
                stdin: None,
                cwd: None,
                capabilities: SandboxCapabilities::strict(),
                timeout: None,
            })
            .await
            .expect("execute");
        let env = last_env.read().await;
        assert_eq!(
            env.get("ALEPH_SANDBOX").map(String::as_str),
            Some("explicit-override"),
            "explicit caller env must not be overwritten"
        );
    }

    // ── Cycle 6 Phase A — managed proxy injection ─────────────────────

    /// Build a sandbox using a `CapturingMacosDriver` so the workspace's
    /// `maybe_spawn_proxy` path engages (platform == `macos/seatbelt`),
    /// with the approval gate fixed to `Approved` so AllowHosts requests
    /// pass the capability check.
    fn build_macos_capturing(
        tmp: &tempfile::TempDir,
    ) -> (WorkspaceSandbox, Arc<CapturingMacosDriver>) {
        let driver = CapturingMacosDriver::new();
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let sandbox = WorkspaceSandbox::new(
            tmp.path().to_path_buf(),
            driver_trait,
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        );
        (sandbox, driver)
    }

    fn allow_hosts_caps(hosts: &[&str]) -> SandboxCapabilities {
        SandboxCapabilities {
            network: NetworkPolicy::AllowHosts {
                hosts: hosts.iter().map(|h| h.to_string()).collect(),
            },
            ..SandboxCapabilities::default()
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn proxy_injects_env_vars_for_allow_hosts_on_macos() {
        let tmp = tempfile::tempdir().unwrap();
        let (sandbox, driver) = build_macos_capturing(&tmp);
        let cmd = SandboxCommand {
            session_id: sid(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec!["https://api.example.com/".into()],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: allow_hosts_caps(&["api.example.com", "*.github.com"]),
            timeout: None,
        };
        let out = sandbox.execute(cmd).await.expect("execute");
        assert_eq!(out.exit_code, Some(0));

        let env = driver.env();
        let http_proxy = env.get("HTTP_PROXY").expect("HTTP_PROXY missing");
        assert!(
            http_proxy.starts_with("http://127.0.0.1:"),
            "HTTP_PROXY should point at loopback proxy, got {http_proxy}"
        );
        assert_eq!(env.get("HTTPS_PROXY"), Some(http_proxy));
        assert_eq!(env.get("ALL_PROXY"), Some(http_proxy));
        assert_eq!(env.get("http_proxy"), Some(http_proxy));
        assert!(env.get("NO_PROXY").unwrap().contains("127.0.0.1"));

        // Capabilities reaching the OS driver have been collapsed to loopback.
        let driver_caps = driver.caps().expect("execution_policy not called");
        match driver_caps.network {
            NetworkPolicy::AllowHosts { hosts } => {
                assert_eq!(hosts, vec!["127.0.0.1".to_string()]);
            }
            other => panic!("expected AllowHosts(['127.0.0.1']), got {other:?}"),
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn proxy_skipped_when_network_policy_is_none() {
        let tmp = tempfile::tempdir().unwrap();
        let (sandbox, driver) = build_macos_capturing(&tmp);
        let cmd = SandboxCommand {
            session_id: sid(),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec!["hi".into()],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::strict(),
            timeout: None,
        };
        let _ = sandbox.execute(cmd).await.expect("execute");
        let env = driver.env();
        assert!(!env.contains_key("HTTP_PROXY"));
        assert!(!env.contains_key("HTTPS_PROXY"));
    }

    // ── Phase B — Linux netns bridge orchestration (cross-platform path) ──

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    #[cfg(target_os = "linux")] // Linux netns host-bridge orchestration only
    async fn proxy_injects_route_spec_and_host_bridge_on_linux() {
        // The host bridge derives its UDS path from $HOME (via
        // `create_proxy_socket_dir()` → `dirs::home_dir()`). Other tests mutate
        // HOME to a long temp path; serialize against them so we bind under the
        // real (short) HOME and never overflow the platform `SUN_LEN` limit.
        let _home_guard = crate::runtimes::post_install::HomeEnvGuard::acquire();
        let tmp = tempfile::tempdir().unwrap();
        let driver = CapturingLinuxDriver::new();
        let driver_trait: Arc<dyn OsSandboxDriverTrait> = driver.clone();
        let sandbox = WorkspaceSandbox::new(
            tmp.path().to_path_buf(),
            driver_trait,
            build_gate_with(ApprovalOutcome::Approved),
            SandboxHooks::new(),
        );
        let cmd = SandboxCommand {
            session_id: sid(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec!["https://api.example.com/".into()],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: allow_hosts_caps(&["api.example.com"]),
            timeout: None,
        };
        sandbox.execute(cmd).await.expect("execute");

        let env = driver.env();
        // Standard proxy env vars still injected (sandbox-init rewrites the
        // port in-netns; here we just confirm they reached the driver).
        assert!(env
            .get("HTTP_PROXY")
            .is_some_and(|v| v.starts_with("http://127.0.0.1:")));

        // The route spec env var is present and parses into a well-formed spec
        // listing the proxy env keys and a UDS path under the socket dir.
        let spec_json = env
            .get(crate::sandbox::proxy::PROXY_ROUTE_SPEC_ENV)
            .expect("route spec env var must be injected on linux");
        let spec = crate::sandbox::proxy::ProxyRouteSpec::from_env_json(spec_json)
            .expect("route spec must be valid JSON");
        assert!(spec.env_keys.contains(&"HTTP_PROXY".to_string()));
        assert!(spec.env_keys.contains(&"all_proxy".to_string()));
        assert!(
            spec.uds_path.to_string_lossy().ends_with(".sock"),
            "uds_path should be a socket file, got {:?}",
            spec.uds_path
        );

        // Capabilities reaching the driver are collapsed to loopback.
        let driver_caps = driver.caps().expect("execution_policy not called");
        match driver_caps.network {
            NetworkPolicy::AllowHosts { hosts } => {
                assert_eq!(hosts, vec!["127.0.0.1".to_string()])
            }
            other => panic!("expected AllowHosts(['127.0.0.1']), got {other:?}"),
        }

        // The host bridge's socket dir is cleaned up once `execute` drops the
        // ActiveProxy guard (drop = abort + remove_dir_all).
        assert!(
            !spec.uds_path.exists(),
            "UDS must be removed after the run completes"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn proxy_respects_caller_supplied_http_proxy_env() {
        let tmp = tempfile::tempdir().unwrap();
        let (sandbox, driver) = build_macos_capturing(&tmp);
        let mut env_pre = HashMap::new();
        env_pre.insert("HTTP_PROXY".into(), "http://corporate-proxy:8080".into());
        let cmd = SandboxCommand {
            session_id: sid(),
            tool_name: "bash".into(),
            program: "curl".into(),
            args: vec!["https://api.example.com/".into()],
            env: env_pre,
            stdin: None,
            cwd: None,
            capabilities: allow_hosts_caps(&["api.example.com"]),
            timeout: None,
        };
        let _ = sandbox.execute(cmd).await.expect("execute");
        let env = driver.env();
        // Caller wins: HTTP_PROXY stays as supplied; HTTPS_PROXY/ALL_PROXY
        // (not supplied) point at the loopback proxy.
        assert_eq!(
            env.get("HTTP_PROXY"),
            Some(&"http://corporate-proxy:8080".to_string())
        );
        assert!(env
            .get("HTTPS_PROXY")
            .map(|v: &String| v.starts_with("http://127.0.0.1:"))
            .unwrap_or(false));
    }
}

#[cfg(test)]
mod scrub_integration_tests {
    use super::approval::{sanitize_justification, JUSTIFICATION_MAX_CHARS};
    use super::*;
    use crate::sandbox::driver::ExecutionPolicy;
    use crate::sandbox::exec_approval::gate::ApprovalGate;
    use crate::sandbox::hooks::SandboxHooks;
    use std::path::Path;

    /// Driver that injects a caller-supplied stdout payload, allowing tests to
    /// plant a known secret in the output and verify it is scrubbed.
    struct LeakDriver {
        stdout_payload: Vec<u8>,
        stderr_payload: Vec<u8>,
    }

    #[async_trait::async_trait]
    impl OsSandboxDriverTrait for LeakDriver {
        fn platform(&self) -> &'static str {
            "leak-test"
        }
        fn is_supported(&self) -> bool {
            true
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
        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            _env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            Ok(SandboxOutput {
                stdout: self.stdout_payload.clone(),
                stderr: self.stderr_payload.clone(),
                exit_code: Some(0),
                duration_ms: 1,
                ..Default::default()
            })
        }
    }

    fn build_leak_sandbox(
        tmp: &tempfile::TempDir,
        stdout_payload: Vec<u8>,
        stderr_payload: Vec<u8>,
    ) -> WorkspaceSandbox {
        let driver: Arc<dyn OsSandboxDriverTrait> = Arc::new(LeakDriver {
            stdout_payload,
            stderr_payload,
        });
        let gate = Arc::new(ApprovalGate::new(None));
        WorkspaceSandbox::new(tmp.path().to_path_buf(), driver, gate, SandboxHooks::new())
    }

    fn mk_cmd() -> SandboxCommand {
        SandboxCommand {
            session_id: crate::routing::session_key::SessionKey::ephemeral("scrub-test"),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec![],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::strict(),
            timeout: None,
        }
    }

    #[tokio::test]
    async fn workspace_scrubs_leaked_secret_in_stdout() {
        // Plant a recognisable OpenAI-style key in stdout.
        let mut leak = b"out:".to_vec();
        leak.extend_from_slice(b"sk-proj-");
        leak.extend(std::iter::repeat_n(b'Z', 40));

        let tmp = tempfile::tempdir().unwrap();
        let sandbox = build_leak_sandbox(&tmp, leak.clone(), Vec::new());
        let output = sandbox.execute(mk_cmd()).await.expect("execute");

        // The raw key must not appear in the returned bytes.
        let raw_key: Vec<u8> = {
            let mut k = b"sk-proj-".to_vec();
            k.extend(std::iter::repeat_n(b'Z', 40));
            k
        };
        assert!(
            !output.stdout.windows(raw_key.len()).any(|w| w == raw_key),
            "raw secret must be redacted from stdout"
        );
        // The redaction marker must be present.
        assert!(
            output
                .stdout
                .windows(b"[REDACTED".len())
                .any(|w| w == b"[REDACTED"),
            "stdout must contain [REDACTED marker"
        );
        // stderr is untouched (nothing was planted there).
        assert!(output.stderr.is_empty());
    }

    #[tokio::test]
    async fn workspace_scrubs_leaked_secret_in_stderr() {
        // Plant a recognisable key in stderr.
        let mut leak = b"err:".to_vec();
        leak.extend_from_slice(b"sk-proj-");
        leak.extend(std::iter::repeat_n(b'A', 40));

        let tmp = tempfile::tempdir().unwrap();
        let sandbox = build_leak_sandbox(&tmp, Vec::new(), leak.clone());
        let output = sandbox.execute(mk_cmd()).await.expect("execute");

        let raw_key: Vec<u8> = {
            let mut k = b"sk-proj-".to_vec();
            k.extend(std::iter::repeat_n(b'A', 40));
            k
        };
        assert!(
            !output.stderr.windows(raw_key.len()).any(|w| w == raw_key),
            "raw secret must be redacted from stderr"
        );
        assert!(
            output
                .stderr
                .windows(b"[REDACTED".len())
                .any(|w| w == b"[REDACTED"),
            "stderr must contain [REDACTED marker"
        );
    }

    #[tokio::test]
    async fn clean_output_passes_through_unchanged() {
        let stdout = b"hello world\n".to_vec();
        let stderr = b"no secrets here\n".to_vec();

        let tmp = tempfile::tempdir().unwrap();
        let sandbox = build_leak_sandbox(&tmp, stdout.clone(), stderr.clone());
        let output = sandbox.execute(mk_cmd()).await.expect("execute");

        assert_eq!(output.stdout, stdout, "clean stdout must be unchanged");
        assert_eq!(output.stderr, stderr, "clean stderr must be unchanged");
    }

    // ── Escalation justification (codex `justification` / hermes reason) ──

    fn escalating_caps() -> SandboxCapabilities {
        SandboxCapabilities {
            network: crate::sandbox::capabilities::NetworkPolicy::AllowAll,
            spawn_subprocess: true,
            ..SandboxCapabilities::strict()
        }
    }

    /// Without a scoped `EXEC_JUSTIFICATION` the approval reason is exactly the
    /// pre-feature capabilities-only string — no behavioural change for the
    /// (common) no-justification path.
    #[test]
    fn capability_request_is_byte_identical_without_justification() {
        let reason = format_capability_request("bash", &escalating_caps());
        assert_eq!(
            reason,
            "bash requests elevated capabilities: network=AllowAll, spawn=true"
        );
        assert!(!reason.contains("justification"));
    }

    /// When the model supplied a justification the approver sees WHY appended
    /// to the (unchanged) WHAT.
    #[tokio::test]
    async fn capability_request_appends_scoped_justification() {
        let reason = crate::sandbox::context::EXEC_JUSTIFICATION
            .scope(
                "fetch crates from crates.io for cargo build".to_string(),
                async { format_capability_request("bash", &escalating_caps()) },
            )
            .await;
        assert!(
            reason.starts_with("bash requests elevated capabilities: network=AllowAll, spawn=true"),
            "the WHAT portion must stay byte-identical: {reason}"
        );
        assert!(
            reason.contains("— justification: fetch crates from crates.io for cargo build"),
            "the WHY must be appended: {reason}"
        );
    }

    #[test]
    fn sanitize_justification_collapses_control_and_whitespace() {
        // Newlines / tabs / NUL collapse to single spaces; runs of blanks fold.
        let cleaned = sanitize_justification("line one\n\tline\u{0}  two\r\n".to_string());
        assert_eq!(cleaned.as_deref(), Some("line one line two"));
    }

    #[test]
    fn sanitize_justification_rejects_blank() {
        assert_eq!(sanitize_justification(String::new()), None);
        assert_eq!(sanitize_justification("   \n\t  ".to_string()), None);
    }

    #[test]
    fn sanitize_justification_clamps_runaway_length() {
        let huge = "x".repeat(JUSTIFICATION_MAX_CHARS * 4);
        let cleaned = sanitize_justification(huge).expect("non-empty");
        assert_eq!(cleaned.chars().count(), JUSTIFICATION_MAX_CHARS);
    }
}

/// Step 5's denial labelling: the only place the *active* OS driver is in
/// hand, so the only place that can say which backend's dialect a stderr line
/// is written in.
#[cfg(test)]
mod denial_dialect_tests {
    use super::*;
    use crate::sandbox::driver::ExecutionPolicy;
    use crate::sandbox::exec_approval::gate::ApprovalGate;
    use crate::sandbox::hooks::SandboxHooks;
    use std::path::Path;

    /// Emits a caller-supplied stderr under a caller-supplied dialect, so a
    /// test can vary the backend and the bytes independently.
    struct DialectDriver {
        platform: &'static str,
        signatures: &'static [&'static str],
        stderr: &'static str,
        exit_code: i32,
    }

    #[async_trait::async_trait]
    impl OsSandboxDriverTrait for DialectDriver {
        fn platform(&self) -> &'static str {
            self.platform
        }
        fn is_supported(&self) -> bool {
            true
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
        fn denial_signatures(&self) -> &'static [&'static str] {
            self.signatures
        }
        async fn run(
            &self,
            _program: &str,
            _args: &[String],
            _env: &HashMap<String, String>,
            _stdin: Option<&[u8]>,
            _cwd: &Path,
            _profile: &ExecutionPolicy,
            _timeout: Duration,
            _max_output_bytes: usize,
            _lifecycle: Option<&crate::sandbox::shell_lifecycle::ShellLifecycle>,
        ) -> Result<SandboxOutput, SandboxError> {
            Ok(SandboxOutput {
                stderr: self.stderr.as_bytes().to_vec(),
                exit_code: Some(self.exit_code),
                duration_ms: 1,
                ..Default::default()
            })
        }
    }

    fn sandbox_with(
        tmp: &tempfile::TempDir,
        driver: Arc<dyn OsSandboxDriverTrait>,
    ) -> WorkspaceSandbox {
        WorkspaceSandbox::new(
            tmp.path().to_path_buf(),
            driver,
            Arc::new(ApprovalGate::new(None)),
            SandboxHooks::new(),
        )
    }

    fn mk_cmd(label: &str) -> SandboxCommand {
        SandboxCommand {
            session_id: crate::routing::session_key::SessionKey::ephemeral(label),
            tool_name: "bash".into(),
            program: "echo".into(),
            args: vec![],
            env: HashMap::new(),
            stdin: None,
            cwd: None,
            capabilities: SandboxCapabilities::strict(),
            timeout: None,
        }
    }

    #[tokio::test]
    async fn matching_stderr_is_labelled_with_the_running_backend() {
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = sandbox_with(
            &tmp,
            Arc::new(DialectDriver {
                platform: "macos/seatbelt",
                signatures: &["operation not permitted"],
                stderr: "open: /etc/hosts: Operation not permitted\n",
                exit_code: 1,
            }),
        );
        let out = sandbox.execute(mk_cmd("denial-match")).await.expect("run");
        let hint = out.denial_hint.expect("seatbelt dialect must be labelled");
        assert_eq!(hint.platform, "macos/seatbelt");
        assert_eq!(hint.signature, "operation not permitted");
    }

    #[tokio::test]
    async fn a_foreign_dialect_is_not_claimed() {
        // bwrap's EROFS text under the seatbelt driver. A cross-backend union
        // of signatures would report a denial macOS cannot emit.
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = sandbox_with(
            &tmp,
            Arc::new(DialectDriver {
                platform: "macos/seatbelt",
                signatures: &["operation not permitted"],
                stderr: "touch: /x: Read-only file system\n",
                exit_code: 1,
            }),
        );
        let out = sandbox
            .execute(mk_cmd("denial-foreign"))
            .await
            .expect("run");
        assert!(out.denial_hint.is_none());
    }

    #[tokio::test]
    async fn a_driver_that_declares_no_dialect_stays_silent() {
        // The shape every test double and every not-yet-characterised backend
        // has: stderr another backend would match, and nothing claimed.
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = sandbox_with(
            &tmp,
            Arc::new(DialectDriver {
                platform: "no-dialect",
                signatures: &[],
                stderr: "open: /etc/hosts: Operation not permitted\n",
                exit_code: 1,
            }),
        );
        let out = sandbox.execute(mk_cmd("denial-silent")).await.expect("run");
        assert!(out.denial_hint.is_none());
    }

    #[tokio::test]
    async fn labelling_does_not_depend_on_the_exit_code() {
        // The hint records a machine fact about stderr; whether it is worth
        // telling the model is the consumer's call (`denial_advisory` gates on
        // a non-zero exit). Splitting them here keeps this layer from having
        // an opinion it cannot justify.
        let tmp = tempfile::tempdir().unwrap();
        let sandbox = sandbox_with(
            &tmp,
            Arc::new(DialectDriver {
                platform: "linux/bwrap",
                signatures: &["permission denied", "read-only file system"],
                stderr: "warn: probe hit Read-only file system, continuing\n",
                exit_code: 0,
            }),
        );
        let out = sandbox.execute(mk_cmd("denial-exit0")).await.expect("run");
        assert_eq!(
            out.denial_hint.map(|h| h.signature),
            Some("read-only file system".to_string())
        );
    }
}
