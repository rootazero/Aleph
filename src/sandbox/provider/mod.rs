//! Demand-started owner and execution adapter for native Sandbox isolation.

use std::collections::HashMap;
use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[cfg(target_os = "linux")]
use aleph_sandbox_provider_ipc::linux_preflight::ModeRequirements;
use aleph_sandbox_provider_ipc::{
    capabilities::TerminalAdapter, config::NativeSandboxConfig, ApprovedRoot, Completion,
    ExecutionFailure, ExecutionMode, ExecutionPlan, NativeExecutionEvidence, NativePreflight,
    OutputStream, PreflightOutcome, SandboxEvent, SandboxRequest, StdinMode, StreamChunk,
    MAX_STREAM_BYTES,
};
use async_trait::async_trait;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};

use super::config::{explicit_provider_revision, DEFAULT_PROVIDER_SELECTOR};
use super::driver::{ExecutionPolicy, OsSandboxDriverTrait};
use super::managed::{ManagedChild, ManagedExit, ManagedProcess, ManagedStdio};
use super::shell_lifecycle::ShellLifecycle;

// The driver can disappear before InputRetired on disconnect or task abort.
#[cfg(target_os = "linux")]
struct RetireOnDrop<'a>(&'a ShellLifecycle);

#[cfg(target_os = "linux")]
impl Drop for RetireOnDrop<'_> {
    fn drop(&mut self) {
        self.0.retire_input();
    }
}
use super::{SandboxConfig, SandboxError, SandboxOutput};

pub use transport::dialogue::GitLaunch;
pub(crate) use transport::dialogue::{GitJob, GitSubmission, TerminalJob};
mod transport;
use transport::{Connection, Job};

type ConnectionResult = Result<Arc<Connection>, String>;
type CleanupResult = Result<(), String>;

pub struct SandboxProvider {
    pub(crate) community: super::community::catalog::CommunityRuntime,
    config: NativeSandboxConfig,
    owner: Arc<Owner>,
}

struct Owner {
    handle: ProviderHandle,
    state: Mutex<OwnerState>,
    apply: tokio::sync::Mutex<()>,
    shutdown: CancellationToken,
    launcher: transport::Launcher,
}

struct OwnerState {
    selected_revision: Option<String>,
    selected_enabled: bool,
    // A revision probe retires the token but retains the enabled selection.
    // A disable removes it entirely, even if native cleanup later fails.
    community_admission: Option<CancellationToken>,
    prepared: Option<transport::LaunchTarget>,
    launch: Option<Launch>,
    residual: Option<String>,
    last_error: Option<String>,
    pending_apply: Option<watch::Receiver<bool>>,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct SandboxProviderStatus {
    pub state: ProviderState,
    pub generation: u64,
    /// Applied selector. An omitted revision is displayed as `bundled`.
    pub selected_revision: String,
    pub selected_enabled: bool,
    /// Resolved installed revision retained while the connection serves or awaits cleanup.
    pub active_revision: Option<String>,
    pub residual: Option<String>,
    pub last_error: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeProviderObservation>,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct NativeProviderObservation {
    pub generation: u64,
    pub platform: String,
    pub modes: Vec<NativeModeObservation>,
}

impl NativeProviderObservation {
    fn git_checked(&self) -> bool {
        self.modes.iter().any(|entry| {
            entry.mode == ExecutionMode::GitObjectType
                && entry.preflight == PreflightOutcome::PreconditionsChecked
        })
    }

    fn new(generation: u64, report: NativePreflight) -> Self {
        Self {
            generation,
            platform: report.platform,
            modes: report
                .modes
                .into_iter()
                .map(|entry| NativeModeObservation {
                    mode: entry.mode,
                    preflight: entry.outcome,
                    last_terminal: None,
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct NativeModeObservation {
    pub mode: ExecutionMode,
    pub preflight: PreflightOutcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_terminal: Option<TerminalObservation>,
}

#[derive(Debug, Clone, serde::Serialize, schemars::JsonSchema)]
pub struct TerminalObservation {
    pub spawned: bool,
    pub reaped: bool,
    pub failure: Option<TerminalFailure>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub native: Option<NativeExecutionEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum TerminalFailure {
    Disabled,
    BackendUnavailable,
    CapabilityDenied,
    ProfileGeneration,
    Io,
    Timeout,
    ExecutionFailed,
    UnsupportedPolicy,
    Other,
}

impl From<&Completion> for TerminalObservation {
    fn from(completion: &Completion) -> Self {
        Self {
            spawned: completion.spawned,
            reaped: completion.reaped,
            native: completion.native,
            failure: completion.error.as_ref().map(|failure| match failure {
                ExecutionFailure::Disabled => TerminalFailure::Disabled,
                ExecutionFailure::BackendUnavailable { .. } => TerminalFailure::BackendUnavailable,
                ExecutionFailure::CapabilityDenied { .. } => TerminalFailure::CapabilityDenied,
                ExecutionFailure::ProfileGeneration { .. } => TerminalFailure::ProfileGeneration,
                ExecutionFailure::Io { .. } => TerminalFailure::Io,
                ExecutionFailure::Timeout { .. } => TerminalFailure::Timeout,
                ExecutionFailure::ExecutionFailed { .. } => TerminalFailure::ExecutionFailed,
                ExecutionFailure::UnsupportedPolicy { .. } => TerminalFailure::UnsupportedPolicy,
                ExecutionFailure::Other { .. } => TerminalFailure::Other,
            }),
        }
    }
}

struct Launch {
    stop: CancellationToken,
    ready: watch::Receiver<Option<ConnectionResult>>,
    cleanup: watch::Receiver<Option<CleanupResult>>,
    retryable_startup: bool,
}

pub(crate) fn capability_id() -> crate::capability::descriptor::CapabilityId {
    crate::capability::descriptor::CapabilityId {
        namespace: "aleph/resources".into(),
        name: "sandbox".into(),
    }
}

pub(crate) fn status_schema() -> &'static serde_json::Value {
    static SCHEMA: OnceLock<serde_json::Value> = OnceLock::new();
    SCHEMA.get_or_init(|| serde_json::json!(schemars::schema_for!(SandboxProviderStatus)))
}

impl SandboxProvider {
    pub fn new(config: SandboxConfig) -> Arc<Self> {
        Self::with_launcher(config, transport::Launcher::Installed)
    }

    #[cfg(all(test, target_os = "macos"))]
    pub(crate) fn from_fixture_installation(server: std::path::PathBuf) -> Arc<Self> {
        Self::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::FixtureInstallation(server),
        )
    }

    #[cfg(target_os = "linux")]
    fn mode_requirements(&self) -> ModeRequirements {
        let linux = &self.config.linux;
        ModeRequirements {
            no_new_privs: linux.no_new_privs,
            include_platform_defaults: linux.include_platform_defaults,
            deny_read_globs_empty: self.config.deny_read_globs.is_empty(),
            cgroup_enabled: linux.cgroup_enabled,
            cpu_quota_percent: linux.cpu_quota_percent,
            max_pids: linux.max_pids,
        }
    }

    fn with_launcher(config: SandboxConfig, launcher: transport::Launcher) -> Arc<Self> {
        let id = ProviderId::new("sandbox").expect("static provider ID");
        let handle = ProviderHandle::new(ProviderLifecycle::new(id, ProviderTransport::Bridge));
        handle
            .transition(if config.enabled {
                ProviderState::Cold
            } else {
                ProviderState::Disabled
            })
            .expect("initial sandbox provider transition");
        Arc::new(Self {
            community: Default::default(),
            config: NativeSandboxConfig {
                linux: config.linux,
                windows: config.windows,
                deny_read_globs: config.deny_read_globs,
                protected_read_paths: crate::builtin_tools::file_ops::protected_read_paths(),
                allow_unix_sockets: config.allow_unix_sockets,
                dangerously_allow_all_unix_sockets: config.dangerously_allow_all_unix_sockets,
                allow_local_binding: config.allow_local_binding,
            },
            owner: Arc::new(Owner {
                handle,
                state: Mutex::new(OwnerState {
                    selected_revision: explicit_provider_revision(
                        config.provider_revision.as_deref(),
                    )
                    .map(str::to_owned),
                    selected_enabled: config.enabled,
                    community_admission: config.enabled.then(CancellationToken::new),
                    prepared: None,
                    launch: None,
                    residual: None,
                    last_error: None,
                    pending_apply: None,
                }),
                apply: tokio::sync::Mutex::new(()),
                shutdown: CancellationToken::new(),
                launcher,
            }),
        })
    }

    pub(crate) fn registration(
        &self,
    ) -> crate::capability::provider_registry::ProviderRegistration {
        use crate::capability::descriptor::{
            CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityKind,
            CapabilityRevision, ProjectionMetadata, SchemaRef,
        };
        use crate::capability::ownership::{LifetimeScope, OwnerRef};
        use crate::capability::provider_registry::ProviderRegistration;
        use sha2::{Digest, Sha256};

        let schema = serde_json::to_vec(status_schema()).expect("static Sandbox status schema");
        ProviderRegistration::new(
            CapabilityDescriptor {
                id: capability_id(),
                kind: CapabilityKind::Resource,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: Sha256::digest(schema).into(),
                },
                revision: CapabilityRevision(1),
                lifetime: LifetimeScope::Runtime,
                visibility: Default::default(),
                owner: OwnerRef::Runtime,
                services: Vec::new(),
                metadata: ProjectionMetadata::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
            },
            self.handle().clone(),
        )
    }

    pub fn handle(&self) -> &ProviderHandle {
        &self.owner.handle
    }

    pub fn status(&self) -> SandboxProviderStatus {
        let owner = self.owner.state();
        let (state, generation) = self.handle().snapshot();
        let ready = owner.launch.as_ref().map(|launch| launch.ready.borrow());
        let connection = ready
            .as_deref()
            .and_then(Option::as_ref)
            .and_then(|result| result.as_ref().ok());
        SandboxProviderStatus {
            state,
            generation,
            selected_revision: owner
                .selected_revision
                .as_deref()
                .unwrap_or(DEFAULT_PROVIDER_SELECTOR)
                .into(),
            selected_enabled: owner.selected_enabled,
            active_revision: connection
                .filter(|_| {
                    matches!(state, ProviderState::Ready | ProviderState::Stopping)
                        || owner.residual.is_some()
                })
                .map(|connection| connection.revision.clone()),
            residual: owner.residual.clone(),
            last_error: owner.last_error.clone(),
            native: connection
                .filter(|connection| {
                    state == ProviderState::Ready
                        && generation != 0
                        && generation == connection.generation
                        && owner.selected_enabled
                        && owner.residual.is_none()
                        && !self.owner.shutdown.is_cancelled()
                })
                .and_then(|connection| connection.native_observation()),
        }
    }

    pub(crate) fn selection_pending(&self, config: &SandboxConfig) -> bool {
        let owner = self.owner.state();
        owner.selected_enabled != config.enabled
            || owner.selected_revision.as_deref()
                != explicit_provider_revision(config.provider_revision.as_deref())
            || self.handle().state() == ProviderState::Failed
    }

    /// Shares the live enable switch without acquiring a native process lease.
    pub(crate) fn community_admission(&self) -> Result<CancellationToken, SandboxError> {
        self.community_gate(&self.owner.state())
            .map(CancellationToken::child_token)
    }

    pub(crate) fn community_enabled(&self) -> bool {
        self.community_gate(&self.owner.state()).is_ok()
    }

    fn community_gate<'a>(
        &self,
        owner: &'a OwnerState,
    ) -> Result<&'a CancellationToken, SandboxError> {
        let admission = owner
            .community_admission
            .as_ref()
            .ok_or(SandboxError::Disabled)?;
        if !owner.selected_enabled
            || self.owner.shutdown.is_cancelled()
            || admission.is_cancelled()
            || owner
                .pending_apply
                .as_ref()
                .is_some_and(|done| !*done.borrow())
        {
            return Err(SandboxError::Disabled);
        }
        Ok(admission)
    }

    pub fn seal_admission(&self) {
        let mut owner = self.owner.state();
        owner.withdraw_community_admission();
        self.owner.shutdown.cancel();
        self.community.seal();
        let next = match self.handle().state() {
            ProviderState::Cold => ProviderState::Disabled,
            ProviderState::Starting | ProviderState::Ready => ProviderState::Stopping,
            _ => return,
        };
        let _ = self.handle().transition(next);
    }

    pub async fn close(&self) -> Result<(), SandboxError> {
        self.seal_admission();
        let _apply = self.owner.apply.lock().await;
        let (native, community) = tokio::join!(self.stop_generation(), self.community.drain());
        native?;
        community?;
        let mut owner = self.owner.state();
        owner.prepared = None;
        owner.launch = None;
        Ok(())
    }

    /// Enqueue before releasing the Core config lock that supplied the selection.
    /// The operation remains owned if the caller awaiting its receipt disconnects.
    pub(crate) fn submit_selection(
        self: &Arc<Self>,
        enabled: bool,
        revision: Option<String>,
    ) -> tokio::task::JoinHandle<Result<(), SandboxError>> {
        let (done, completed) = watch::channel(false);
        let prior = {
            let mut owner = self.owner.state();
            owner.invalidate_community_approvals(
                enabled,
                explicit_provider_revision(revision.as_deref()),
            );
            owner.pending_apply.replace(completed)
        };
        let provider = self.clone();
        tokio::spawn(async move {
            if let Some(mut prior) = prior {
                let _ = prior.wait_for(|done| *done).await;
            }
            let result = provider.apply_selection(enabled, revision.as_deref()).await;
            let _ = done.send(true);
            result
        })
    }

    pub(crate) async fn apply_selection(
        &self,
        enabled: bool,
        revision: Option<&str>,
    ) -> Result<(), SandboxError> {
        let _apply = self.owner.apply.lock().await;
        let revision = explicit_provider_revision(revision);
        self.owner
            .state()
            .invalidate_community_approvals(enabled, revision);
        let result = self.apply_selection_locked(enabled, revision).await;
        {
            let mut owner = self.owner.state();
            let renew = match &owner.community_admission {
                Some(admission) => admission.is_cancelled(),
                None => result.is_ok(),
            };
            if enabled && renew && !self.owner.shutdown.is_cancelled() {
                owner.community_admission = Some(CancellationToken::new());
            }
        }
        if let Err(error) = &result {
            let mut owner = self.owner.state();
            if owner.residual.is_none() {
                owner.last_error = Some(error.to_string());
            }
        }
        result
    }

    async fn apply_selection_locked(
        &self,
        enabled: bool,
        revision: Option<&str>,
    ) -> Result<(), SandboxError> {
        use crate::gateway::pty::provider_install::valid_revision;

        let needs_probe = {
            let mut owner = self.owner.state();
            owner.check_residual()?;
            if self.owner.shutdown.is_cancelled() {
                return Err(SandboxError::Disabled);
            }
            if revision.is_some_and(|revision| !valid_revision(revision)) {
                return Err(execution_error("invalid sandbox provider revision"));
            }
            let state = self.handle().state();
            let revision_changed = owner.selected_revision.as_deref() != revision;
            let serving = matches!(state, ProviderState::Starting | ProviderState::Ready);
            if enabled && serving && !revision_changed {
                return Ok(());
            }
            if !serving && state != ProviderState::Stopping {
                if revision_changed {
                    owner.prepared = None;
                }
                owner.selected_revision = revision.map(str::to_owned);
                owner.last_error = None;
                return self.set_idle(&mut owner, enabled);
            }
            enabled && serving
        };
        let prepared = if needs_probe {
            let (target, report) = transport::probe(
                self.owner.launcher.clone(),
                revision.map(str::to_owned),
                self.config.clone(),
                &self.owner.shutdown,
            )
            .await
            .map_err(execution_error)?;
            if report.is_some_and(|report| report.blocked_by_fixed_policy())
                && self
                    .connection()
                    .is_ok_and(|connection| !connection.closed.is_cancelled())
            {
                return Err(execution_error(
                    "sandbox candidate cannot accept any declared mode under the configured policy",
                ));
            }
            Some(target)
        } else {
            None
        };
        self.stop_generation().await?;
        let mut owner = self.owner.state();
        if enabled && self.owner.shutdown.is_cancelled() {
            return Err(SandboxError::Disabled);
        }
        owner.selected_revision = revision.map(str::to_owned);
        owner.prepared = prepared;
        owner.last_error = None;
        self.set_idle(&mut owner, enabled)
    }

    fn set_idle(&self, owner: &mut OwnerState, enabled: bool) -> Result<(), SandboxError> {
        owner.check_residual()?;
        let target = if enabled {
            ProviderState::Cold
        } else {
            ProviderState::Disabled
        };
        let mut state = self.handle().state();
        if state == ProviderState::Failed && enabled {
            self.handle()
                .transition(ProviderState::Stopped)
                .map_err(execution_error)?;
            state = ProviderState::Stopped;
        }
        if state != target {
            self.handle().transition(target).map_err(execution_error)?;
        }
        owner.selected_enabled = enabled;
        owner.launch = None;
        Ok(())
    }

    async fn stop_generation(&self) -> Result<(), SandboxError> {
        let mut cleanup = {
            let owner = self.owner.state();
            owner.check_residual()?;
            if matches!(
                self.handle().state(),
                ProviderState::Starting | ProviderState::Ready
            ) {
                self.handle()
                    .transition(ProviderState::Stopping)
                    .map_err(execution_error)?;
            }
            let Some(launch) = &owner.launch else {
                return Ok(());
            };
            launch.stop.cancel();
            launch.cleanup.clone()
        };
        wait_value(&mut cleanup)
            .await
            .and_then(|result| result)
            .map_err(execution_error)
    }

    fn admitted(&self, owner: &OwnerState) -> Result<(), SandboxError> {
        owner.check_residual()?;
        if self.owner.shutdown.is_cancelled() || self.handle().state() == ProviderState::Disabled {
            return Err(SandboxError::Disabled);
        }
        match self.handle().state() {
            ProviderState::Cold | ProviderState::Starting | ProviderState::Ready => Ok(()),
            ProviderState::Failed
                if owner
                    .launch
                    .as_ref()
                    .is_some_and(|launch| launch.retryable_startup) =>
            {
                Ok(())
            }
            _ => Err(execution_error("sandbox provider admission is closed")),
        }
    }

    async fn ensure_ready(&self) -> Result<u64, SandboxError> {
        let mut ready = {
            let mut owner = self.owner.state();
            self.admitted(&owner)?;
            if matches!(
                self.handle().state(),
                ProviderState::Cold | ProviderState::Failed
            ) {
                let generation = self
                    .handle()
                    .transition(ProviderState::Starting)
                    .map_err(execution_error)?
                    .generation;
                let (startup, ready) = watch::channel(None);
                let (finished, cleanup) = watch::channel(None);
                let stop = CancellationToken::new();
                owner.launch = Some(Launch {
                    ready,
                    cleanup,
                    stop: stop.clone(),
                    retryable_startup: false,
                });
                owner.last_error = None;
                let revision = owner.selected_revision.clone();
                let prepared = owner.prepared.take();
                let owner = self.owner.clone();
                let config = self.config.clone();
                tokio::spawn(async move {
                    owner
                        .serve(
                            generation, config, stop, revision, prepared, startup, finished,
                        )
                        .await;
                });
            }
            owner
                .launch
                .as_ref()
                .expect("admitted provider has a launch")
                .ready
                .clone()
        };
        let connection = wait_value(&mut ready)
            .await
            .and_then(|result| result)
            .map_err(execution_error)?;
        self.handle()
            .acquire_call(connection.generation)
            .map_err(execution_error)?;
        Ok(connection.generation)
    }

    /// Project only a live connection. Schema discovery must not start a provider.
    pub(crate) fn terminal_adapters(&self) -> Vec<TerminalAdapter> {
        let Ok(owner) = self.owner.state.try_lock() else {
            return Vec::new();
        };
        self.admitted_connection(&owner)
            .ok()
            .filter(|connection| !connection.closed.is_cancelled())
            .map(|connection| connection.terminal_adapters.clone())
            .unwrap_or_default()
    }

    fn connection(&self) -> Result<Arc<Connection>, SandboxError> {
        self.admitted_connection(&self.owner.state())
    }

    fn admitted_connection(&self, owner: &OwnerState) -> Result<Arc<Connection>, SandboxError> {
        self.admitted(owner)?;
        let connection = owner
            .launch
            .as_ref()
            .and_then(|launch| launch.ready.borrow().clone())
            .and_then(Result::ok)
            .ok_or_else(|| execution_error("sandbox provider has no admitted connection"))?;
        self.handle()
            .acquire_call(connection.generation)
            .map_err(execution_error)?;
        Ok(connection)
    }

    async fn start_job(
        &self,
        plan: ExecutionPlan,
        policy: &ExecutionPolicy,
        #[cfg(target_os = "linux")] workspace: Option<&std::fs::File>,
        lifecycle: Option<&ShellLifecycle>,
    ) -> Result<Job, SandboxError> {
        let connection = self.connection()?;
        if policy.provider_generation != Some(connection.generation) {
            return Err(execution_error(
                "sandbox provider generation changed before dispatch",
            ));
        }
        let started = Instant::now();
        let timeout = plan.timeout;
        let deadline = started
            .checked_add(timeout)
            .ok_or_else(|| execution_error("sandbox execution deadline out of range"))?;
        #[cfg(target_os = "linux")]
        let plan = {
            let mut plan = plan;
            if let Some(workspace) = workspace {
                use aleph_sandbox_provider_ipc::workspace_fd::WorkspaceIdentity;
                plan.root.fixed_identity =
                    Some(WorkspaceIdentity::from_file(workspace).map_err(execution_error)?);
            }
            plan
        };
        let submit = async {
            connection
                .execute(
                    plan,
                    deadline,
                    #[cfg(target_os = "linux")]
                    workspace,
                    |plan| {
                        #[cfg(not(target_os = "linux"))]
                        let _ = plan;
                        if let Some(paths) = &policy.dispatch_paths {
                            paths.revalidate()?;
                        }
                        #[cfg(target_os = "linux")]
                        if let Some(workspace) = workspace {
                            plan.root
                                .fixed_identity
                                .ok_or_else(|| {
                                    execution_error("missing pinned sandbox workspace identity")
                                })?
                                .verify(workspace, Path::new(&plan.root.cwd))
                                .map_err(|error| SandboxError::CapabilityDenied {
                                    reason: format!("pinned sandbox workspace changed: {error}"),
                                })?;
                        }
                        let owner = self.owner.state();
                        self.admitted(&owner)?;
                        self.handle()
                            .acquire_call(connection.generation)
                            .map_err(execution_error)?;
                        if let Some(control) = lifecycle {
                            if control.cancellation_requested() {
                                return Err(control.cancel_before_spawn());
                            }
                        }
                        Ok(owner)
                    },
                )
                .await
        };
        if let Some(control) = lifecycle {
            tokio::select! {
                biased;
                _ = control.cancelled() => Err(control.cancel_before_spawn()),
                result = submit => result,
            }
        } else {
            submit.await
        }
    }

    async fn run_job(
        &self,
        plan: ExecutionPlan,
        policy: &ExecutionPolicy,
        input: Option<&[u8]>,
        #[cfg(target_os = "linux")] workspace: Option<&std::fs::File>,
        lifecycle: Option<&ShellLifecycle>,
    ) -> Result<SandboxOutput, SandboxError> {
        let max_output_bytes = plan.max_output_bytes;
        let mut job = self
            .start_job(
                plan,
                policy,
                #[cfg(target_os = "linux")]
                workspace,
                lifecycle,
            )
            .await?;
        if let Some(control) = lifecycle {
            control.dispatched_to_provider();
        }
        let mut input = input.map(|bytes| bytes.chunks(MAX_STREAM_BYTES));
        let tail = super::context::current_live_tail();
        let mut captured = [Vec::new(), Vec::new()];
        let mut eof = [false; 2];
        #[cfg(target_os = "linux")]
        let _retire_on_drop = lifecycle.map(RetireOnDrop);
        loop {
            let frame = job.next_execution(lifecycle).await.map_err(execution_error)?;
            match frame.event {
                SandboxEvent::StdinCredit { .. } => {
                    let request = match input.as_mut().and_then(Iterator::next) {
                        Some(bytes) => SandboxRequest::Stdin {
                            id: job.id,
                            chunk: StreamChunk::new(bytes.to_vec()).map_err(execution_error)?,
                        },
                        None => SandboxRequest::StdinEof { id: job.id },
                    };
                    tokio::select! {
                        biased;
                        _ = async { lifecycle.expect("guarded lifecycle").cancelled().await }, if lifecycle.is_some() && !job.cancel_sent() => {},
                        _ = job.connection.closed.cancelled() => return Err(execution_error("sandbox provider disconnected")),
                        sent = job.connection.out.data.send(request) => { sent.map_err(execution_error)?; }
                    }
                }
                SandboxEvent::LivePid { pid, .. } => {
                    if let Some(tail) = &tail {
                        tail.set_child_pid(pid);
                    }
                }
                SandboxEvent::Ready {
                    service_pid: None, ..
                } => {
                    if let Some(control) = lifecycle {
                        #[cfg(target_os = "linux")]
                        if let Some(input) = frame.fixed_input {
                            if control.ready_with_input(input).is_err() {
                                control.request_cancel();
                            }
                            continue;
                        }
                        control.ready();
                    }
                }
                SandboxEvent::InputRetired { .. } => {
                    #[cfg(target_os = "linux")]
                    if let Some(control) = lifecycle {
                        control.retire_input();
                    }
                    job.acknowledge(SandboxRequest::InputClosed { id: job.id })
                        .await
                        .map_err(execution_error)?;
                }
                SandboxEvent::LiveOutput { stream, chunk, .. } => {
                    if let Some(tail) = &tail {
                        tail.push(live_stream(stream), &chunk.into_bytes());
                    }
                    job.acknowledge(SandboxRequest::OutputCredit { id: job.id, stream })
                        .await
                        .map_err(execution_error)?;
                }
                SandboxEvent::Output { stream, chunk, .. } => {
                    let i = stream_index(stream);
                    let chunk = chunk.into_bytes();
                    if eof[i] || chunk.len() > max_output_bytes.saturating_sub(captured[i].len()) {
                        return Err(execution_error(
                            "invalid sandbox output sequence or ceiling",
                        ));
                    }
                    captured[i].extend_from_slice(&chunk);
                    job.acknowledge(SandboxRequest::OutputCredit { id: job.id, stream })
                        .await
                        .map_err(execution_error)?;
                }
                SandboxEvent::OutputEof { stream, .. } if !eof[stream_index(stream)] => {
                    eof[stream_index(stream)] = true
                }
                SandboxEvent::Finished { completion, .. } if eof == [true; 2] => {
                    job.finish();
                    if let Some(control) = lifecycle {
                        if completion.reaped {
                            control.reaped(completion.stopped);
                        } else if !completion.spawned {
                            control.provider_refused_before_spawn(completion.stopped);
                        }
                    }
                    return result(completion, captured, self.platform());
                }
                _ => return Err(execution_error("unexpected sandbox execution event")),
            }
        }
    }
}

impl OwnerState {
    fn withdraw_community_admission(&mut self) {
        if let Some(admission) = self.community_admission.take() {
            admission.cancel();
        }
    }

    fn invalidate_community_approvals(&mut self, enabled: bool, revision: Option<&str>) {
        if !enabled {
            self.withdraw_community_admission();
        } else if self.selected_revision.as_deref() != revision {
            if let Some(admission) = &self.community_admission {
                admission.cancel();
            }
        }
    }

    fn check_residual(&self) -> Result<(), SandboxError> {
        match &self.residual {
            Some(error) => Err(execution_error(error)),
            None => Ok(()),
        }
    }
}

impl Owner {
    fn state(&self) -> std::sync::MutexGuard<'_, OwnerState> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    async fn serve(
        &self,
        generation: u64,
        config: NativeSandboxConfig,
        stop: CancellationToken,
        revision: Option<String>,
        prepared: Option<transport::LaunchTarget>,
        startup: watch::Sender<Option<ConnectionResult>>,
        finished: watch::Sender<Option<CleanupResult>>,
    ) {
        let (connected, rx) = oneshot::channel();
        let process = tokio::spawn(transport::serve(
            generation,
            config,
            stop,
            connected,
            self.launcher.clone(),
            revision,
            prepared,
        ));
        let connected = rx
            .await
            .unwrap_or_else(|_| Err("sandbox provider startup task ended".into()));
        let startup_error = match connected {
            Ok(connection) => {
                let _owner = self.state();
                let connected = if self.handle.state() == ProviderState::Starting {
                    self.handle
                        .transition(ProviderState::Ready)
                        .map(|_| connection)
                        .map_err(|error| error.to_string())
                } else {
                    Err("sandbox provider admission closed during startup".into())
                };
                let _ = startup.send(Some(connected));
                None
            }
            Err(error) => Some(error),
        };
        let result = process.await.unwrap_or_else(|error| {
            Err(transport::TransportFailure {
                message: error.to_string(),
                retryable_startup: false,
            })
        });
        self.finish_generation(result, startup_error, &startup, &finished);
    }

    fn finish_generation(
        &self,
        result: Result<(), transport::TransportFailure>,
        startup_error: Option<String>,
        startup: &watch::Sender<Option<ConnectionResult>>,
        finished: &watch::Sender<Option<CleanupResult>>,
    ) {
        let mut owner = self.state();
        let retryable = result.as_ref().is_err_and(|error| error.retryable_startup);
        let cleanup = match result {
            Ok(()) => Ok(()),
            Err(_) if retryable => Ok(()),
            Err(error) => Err(error.message),
        };
        let target = if self.handle.state() == ProviderState::Stopping && cleanup.is_ok() {
            ProviderState::Stopped
        } else {
            ProviderState::Failed
        };
        owner
            .launch
            .as_mut()
            .expect("owner holds launch")
            .retryable_startup = retryable;
        owner.residual = cleanup.as_ref().err().cloned();
        owner.last_error = owner.residual.clone().or_else(|| startup_error.clone());
        let _ = self.handle.transition(target);
        if let Some(error) = startup_error {
            let _ = startup.send(Some(Err(error)));
        }
        let _ = finished.send(Some(cleanup));
    }
}

impl Drop for SandboxProvider {
    fn drop(&mut self) {
        self.seal_admission();
        if let Some(launch) = &self.owner.state().launch {
            launch.stop.cancel();
        }
    }
}

#[async_trait]
impl OsSandboxDriverTrait for SandboxProvider {
    fn platform(&self) -> &'static str {
        aleph_sandbox_provider_ipc::platform::sandbox_platform()
    }

    fn is_supported(&self) -> bool {
        aleph_sandbox_provider_ipc::platform::native_available()
    }

    fn denial_signatures(&self) -> &'static [&'static str] {
        aleph_sandbox_provider_ipc::platform::denial_signatures()
    }

    fn supports_shell_lifecycle(&self) -> bool {
        self.is_supported()
    }

    fn check_admission(&self) -> Result<(), SandboxError> {
        self.admitted(&self.owner.state())
    }

    async fn prepare_execution(&self) -> Result<Option<u64>, SandboxError> {
        self.ensure_ready().await.map(Some)
    }

    fn terminal_adapters(&self) -> Vec<aleph_sandbox_provider_ipc::capabilities::TerminalAdapter> {
        SandboxProvider::terminal_adapters(self)
    }

    fn can_run_git(&self, _root: &std::path::Path) -> bool {
        // Do not publish a launch mode without a working native isolation path.
        if !cfg!(any(target_os = "macos", target_os = "linux")) || !self.is_supported() {
            return false;
        }
        let status = self.status();
        if status.state == ProviderState::Ready
            && !status.native.is_some_and(|report| report.git_checked())
        {
            return false;
        }
        #[cfg(target_os = "macos")]
        if aleph_sandbox_provider_ipc::git_workspace::trusted_macos_git().is_err() {
            return false;
        }
        #[cfg(target_os = "linux")]
        if !self.mode_requirements().git_available()
            || aleph_sandbox_provider_ipc::protected_paths::check_protected_read_paths(
                std::iter::once(_root),
                &self.config,
            )
            .is_err()
        {
            return false;
        }
        let revision = {
            let owner = self.owner.state();
            if self.admitted(&owner).is_err() {
                return false;
            }
            owner.selected_revision.clone()
        };
        std::env::current_exe().is_ok_and(|server| {
            crate::gateway::pty::provider_install::resolve_sandbox_provider(
                &server,
                revision.as_deref(),
            )
            .is_ok()
        })
    }

    fn prepare_git(
        self: Arc<Self>,
        policy: ExecutionPolicy,
        timeout: Duration,
    ) -> Result<GitLaunch, SandboxError> {
        GitLaunch::prepare(self, policy, timeout)
    }

    fn managed_spawn_preflight(&self) -> Result<(), SandboxError> {
        self.execution_preflight()?;
        if aleph_sandbox_provider_ipc::execution_modes().contains(&ExecutionMode::Managed)
            && self.is_supported()
        {
            return Ok(());
        }
        Err(SandboxError::UnsupportedPolicy {
            platform: self.platform(),
            feature: "managed_spawn".into(),
            reason: "this sandbox platform cannot hand a confined service process to an owner"
                .into(),
        })
    }

    #[cfg(target_os = "linux")]
    fn can_run_fixed_jsonl(&self) -> bool {
        use crate::gateway::pty::provider_install::resolve_sandbox_provider;
        let revision = {
            let owner = self.owner.state();
            if self.admitted(&owner).is_err() {
                return false;
            }
            owner.selected_revision.clone()
        };
        self.mode_requirements().jsonl_available()
            && std::env::current_exe()
                .is_ok_and(|server| resolve_sandbox_provider(&server, revision.as_deref()).is_ok())
    }

    async fn run(
        &self,
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
        stdin: Option<&[u8]>,
        cwd: &Path,
        policy: &ExecutionPolicy,
        timeout: Duration,
        max_output_bytes: usize,
        lifecycle: Option<&ShellLifecycle>,
    ) -> Result<SandboxOutput, SandboxError> {
        let mode = if lifecycle.is_some() {
            ExecutionMode::ControlledShell
        } else {
            ExecutionMode::Foreground
        };
        let mut plan = plan(
            mode,
            program,
            args,
            env,
            cwd,
            policy,
            timeout,
            max_output_bytes,
        );
        if let Some(stdin) = stdin {
            plan.stdin = StdinMode::Credited;
            plan.stdin_bytes = stdin.len();
        }
        self.run_job(
            plan,
            policy,
            stdin,
            #[cfg(target_os = "linux")]
            None,
            lifecycle,
        )
        .await
    }

    #[cfg(target_os = "linux")]
    async fn run_fixed_jsonl(
        &self,
        workspace: &std::fs::File,
        policy: &ExecutionPolicy,
        timeout: Duration,
        max_output_bytes: usize,
        lifecycle: &ShellLifecycle,
    ) -> Result<SandboxOutput, SandboxError> {
        use aleph_sandbox_provider_ipc::linux_preflight::{JSONL_ARGS, JSONL_PROGRAM};
        let args = JSONL_ARGS.map(str::to_owned);
        let plan = plan(
            ExecutionMode::FixedJsonl,
            JSONL_PROGRAM,
            &args,
            &HashMap::new(),
            &policy.root,
            policy,
            timeout,
            max_output_bytes,
        );
        self.run_job(plan, policy, None, Some(workspace), Some(lifecycle))
            .await
    }

    async fn spawn_managed(
        &self,
        program: &str,
        args: &[String],
        env: &HashMap<String, String>,
        cwd: &Path,
        policy: &ExecutionPolicy,
        timeout: Duration,
    ) -> Result<ManagedChild, SandboxError> {
        let deadline = Instant::now()
            .checked_add(timeout)
            .ok_or_else(|| execution_error("sandbox execution deadline out of range"))?;
        let mut plan = plan(
            ExecutionMode::Managed,
            program,
            args,
            env,
            cwd,
            policy,
            timeout,
            0,
        );
        plan.stdin = StdinMode::Credited;
        plan.live_output = false;
        let mut job = self
            .start_job(
                plan,
                policy,
                #[cfg(target_os = "linux")]
                None,
                None,
            )
            .await?;
        let pid = match tokio::time::timeout_at(deadline, job.next())
            .await
            .map_err(execution_error)?
            .map_err(execution_error)?
            .event
        {
            SandboxEvent::Ready {
                service_pid: Some(pid),
                ..
            } if pid != 0 => pid,
            SandboxEvent::Finished { completion, .. } => {
                job.finish();
                result(completion, Default::default(), self.platform())?;
                return Err(execution_error(
                    "sandbox managed child exited before readiness",
                ));
            }
            _ => return Err(execution_error("sandbox managed child has no service PID")),
        };
        Ok(ManagedChild {
            process: Box::new(RemoteProcess::start(job, pid)),
            keepalive: None,
        })
    }
}

#[allow(clippy::too_many_arguments)]
fn plan(
    mode: ExecutionMode,
    program: &str,
    args: &[String],
    env: &HashMap<String, String>,
    cwd: &Path,
    policy: &ExecutionPolicy,
    timeout: Duration,
    max_output_bytes: usize,
) -> ExecutionPlan {
    ExecutionPlan {
        mode,
        capabilities: policy.capabilities.clone(),
        root: ApprovedRoot {
            policy_root: policy.root.clone(),
            cwd: cwd.to_owned(),
            #[cfg(target_os = "linux")]
            fixed_identity: None,
        },
        program: program.into(),
        args: args.to_vec(),
        env: env.clone(),
        timeout,
        expires_at: std::time::SystemTime::UNIX_EPOCH,
        max_output_bytes,
        stdin: StdinMode::None,
        stdin_bytes: 0,
        live_output: super::context::current_live_tail().is_some(),
    }
}

struct RemoteProcess {
    pid: u32,
    pipes: ManagedStdio,
    cancel: CancellationToken,
    exited: watch::Receiver<Option<Result<ManagedExit, String>>>,
}

impl RemoteProcess {
    fn start(job: Job, pid: u32) -> Self {
        let (stdin, input) = tokio::io::duplex(MAX_STREAM_BYTES);
        let (stdout, out) = tokio::io::duplex(MAX_STREAM_BYTES);
        let (stderr, err) = tokio::io::duplex(MAX_STREAM_BYTES);
        let cancel = CancellationToken::new();
        let (finished, exited) = watch::channel(None);
        tokio::spawn({
            let cancel = cancel.clone();
            async move {
                if let Err(error) = supervise(job, input, out, err, cancel, &finished).await {
                    finished.send_if_modified(|receipt| {
                        if receipt.is_some() {
                            return false;
                        }
                        *receipt = Some(Err(format!(
                            "managed process cleanup is unconfirmed: {error}"
                        )));
                        true
                    });
                }
            }
        });
        Self {
            pid,
            pipes: ManagedStdio {
                stdin: Some(Box::new(stdin)),
                stdout: Some(Box::new(stdout)),
                stderr: Some(Box::new(stderr)),
            },
            cancel,
            exited,
        }
    }
}

#[async_trait]
impl ManagedProcess for RemoteProcess {
    fn service_pid(&self) -> u32 {
        self.pid
    }
    fn take_stdio(&mut self) -> ManagedStdio {
        std::mem::take(&mut self.pipes)
    }
    fn start_kill(&mut self) -> io::Result<()> {
        self.cancel.cancel();
        Ok(())
    }
    async fn wait(&mut self) -> io::Result<ManagedExit> {
        wait_value(&mut self.exited)
            .await
            .and_then(|result| result)
            .map_err(io::Error::other)
    }
}

impl Drop for RemoteProcess {
    fn drop(&mut self) {
        if !self.exited.borrow().as_ref().is_some_and(Result::is_ok) {
            self.cancel.cancel();
        }
    }
}

async fn supervise(
    mut job: Job,
    mut stdin: tokio::io::DuplexStream,
    stdout: tokio::io::DuplexStream,
    stderr: tokio::io::DuplexStream,
    cancel: CancellationToken,
    exited: &watch::Sender<Option<Result<ManagedExit, String>>>,
) -> io::Result<()> {
    let mut senders = Vec::new();
    let mut output_tasks = Vec::new();
    for (stream, mut pipe) in [
        (OutputStream::Stdout, stdout),
        (OutputStream::Stderr, stderr),
    ] {
        let (tx, mut rx) = mpsc::channel::<StreamChunk>(1);
        senders.push(Some(tx));
        let out = job.connection.out.control.clone();
        let id = job.id;
        let cancelled = cancel.clone();
        output_tasks.push(tokio::spawn(async move {
            while let Some(chunk) = rx.recv().await {
                // A supervisor may drop a pipe and still wait for the process.
                let bytes = chunk.into_bytes();
                tokio::select! {
                    _ = cancelled.cancelled() => break,
                    _ = pipe.write_all(&bytes) => {},
                }
                if out
                    .send(SandboxRequest::OutputCredit { id, stream })
                    .await
                    .is_err()
                {
                    break;
                }
            }
        }));
    }
    let (input, mut credits) = mpsc::channel(1);
    let id = job.id;
    let out = job.connection.out.data.clone();
    let stdin_task = tokio::spawn(async move {
        let mut bytes = vec![0; MAX_STREAM_BYTES];
        while credits.recv().await.is_some() {
            let count = stdin.read(&mut bytes).await.unwrap_or(0);
            let request = if count == 0 {
                SandboxRequest::StdinEof { id }
            } else {
                SandboxRequest::Stdin {
                    id,
                    chunk: StreamChunk::new(bytes[..count].to_vec()).expect("bounded stdin buffer"),
                }
            };
            if out.send(request).await.is_err() || count == 0 {
                break;
            }
        }
    });
    let outcome = async {
        loop {
            let frame = tokio::select! {
                biased;
                _ = cancel.cancelled(), if !job.cancel_sent() => {
                    job.send_cancel().await?;
                    continue;
                }
                frame = job.next() => frame?,
            };
            match frame.event {
                SandboxEvent::StdinCredit { .. } => {
                    let _ = input.try_send(());
                }
                SandboxEvent::Output { stream, chunk, .. } => {
                    senders[stream_index(stream)]
                        .as_ref()
                        .ok_or_else(|| io::Error::other("sandbox output arrived after EOF"))?
                        .try_send(chunk)
                        .map_err(|_| io::Error::other("sandbox exceeded managed output credits"))?;
                }
                SandboxEvent::OutputEof { stream, .. } => {
                    senders[stream_index(stream)].take();
                }
                SandboxEvent::ManagedReaped { exit_code, .. } if exited.borrow().is_none() => {
                    exited.send_replace(Some(Ok(ManagedExit { code: exit_code })));
                }
                SandboxEvent::Finished { completion, .. } => {
                    job.finish();
                    if !completion.reaped || exited.borrow().is_none() {
                        return Err(io::Error::other(
                            "provider did not report managed process exit",
                        ));
                    }
                    if senders.iter().any(Option::is_some) {
                        return Err(io::Error::other("sandbox child finished before output EOF"));
                    }
                    return Ok(());
                }
                _ => return Err(io::Error::other("unexpected sandbox managed event")),
            }
        }
    }
    .await;
    stdin_task.abort();
    if outcome.is_err() {
        for task in output_tasks {
            task.abort();
        }
    }
    outcome
}

fn stream_index(stream: OutputStream) -> usize {
    match stream {
        OutputStream::Stdout => 0,
        OutputStream::Stderr => 1,
    }
}

fn live_stream(stream: OutputStream) -> super::LiveStream {
    match stream {
        OutputStream::Stdout => super::LiveStream::Stdout,
        OutputStream::Stderr => super::LiveStream::Stderr,
    }
}

async fn wait_value<T: Clone>(rx: &mut watch::Receiver<Option<T>>) -> Result<T, String> {
    rx.wait_for(Option::is_some)
        .await
        .map_err(|_| "sandbox provider owner stopped without a receipt".to_owned())
        .map(|value| value.clone().expect("watch predicate checked"))
}

fn execution_error(error: impl std::fmt::Display) -> SandboxError {
    SandboxError::ExecutionFailed(error.to_string())
}

fn result(
    completion: Completion,
    [stdout, stderr]: [Vec<u8>; 2],
    platform: &'static str,
) -> Result<SandboxOutput, SandboxError> {
    if let Some(error) = completion.error {
        return Err(match error {
            ExecutionFailure::Disabled => SandboxError::Disabled,
            ExecutionFailure::BackendUnavailable { reason } => {
                SandboxError::BackendUnavailable { platform, reason }
            }
            ExecutionFailure::CapabilityDenied { reason } => {
                SandboxError::CapabilityDenied { reason }
            }
            ExecutionFailure::ProfileGeneration { reason } => {
                SandboxError::ProfileGeneration(reason)
            }
            ExecutionFailure::Io { reason } => SandboxError::Io(reason),
            ExecutionFailure::Timeout { elapsed_ms } => SandboxError::Timeout {
                elapsed_ms,
                partial_stdout: stdout,
                partial_stderr: stderr,
                drain_incomplete: completion.drain_incomplete,
            },
            ExecutionFailure::ExecutionFailed { reason } => SandboxError::ExecutionFailed(reason),
            ExecutionFailure::UnsupportedPolicy { feature, reason } => {
                SandboxError::UnsupportedPolicy {
                    platform,
                    feature,
                    reason,
                }
            }
            ExecutionFailure::Other { reason } => SandboxError::Other(reason),
        });
    }
    Ok(SandboxOutput {
        exit_code: completion.exit_code,
        signal: completion.signal,
        stdout,
        stderr,
        truncated: completion.stdout_truncated_bytes > 0 || completion.stderr_truncated_bytes > 0,
        stdout_truncated_bytes: completion.stdout_truncated_bytes,
        stderr_truncated_bytes: completion.stderr_truncated_bytes,
        drain_incomplete: completion.drain_incomplete,
        duration_ms: completion.duration_ms,
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Poll;

    #[tokio::test]
    async fn sandbox_owner_cold_and_disabled_are_passive() {
        let cold = SandboxProvider::new(SandboxConfig::default());
        assert!(cold.terminal_adapters().is_empty());
        assert_eq!(cold.handle().state(), ProviderState::Cold);
        assert_eq!(cold.handle().generation(), 0);
        cold.close().await.unwrap();
        assert!(matches!(
            cold.ensure_ready().await,
            Err(SandboxError::Disabled)
        ));
        assert_eq!(cold.handle().generation(), 0);
        let disabled = SandboxProvider::new(SandboxConfig {
            enabled: false,
            ..Default::default()
        });
        assert!(matches!(
            disabled.ensure_ready().await,
            Err(SandboxError::Disabled)
        ));
        assert!(disabled.terminal_adapters().is_empty());
        assert_eq!(disabled.handle().generation(), 0);
    }

    fn pending_test_launch(
        provider: &Arc<SandboxProvider>,
        state: ProviderState,
    ) -> (
        CancellationToken,
        oneshot::Sender<Result<(), transport::TransportFailure>>,
        u64,
    ) {
        let generation = provider
            .handle()
            .transition(ProviderState::Starting)
            .unwrap()
            .generation;
        let ready = if state == ProviderState::Ready {
            provider.handle().transition(state).unwrap();
            Some(Ok(transport::test_connection(generation).0))
        } else {
            None
        };
        let (startup, ready) = watch::channel(ready);
        let (finished, cleanup) = watch::channel(None);
        let stop = CancellationToken::new();
        provider.owner.state().launch = Some(Launch {
            stop: stop.clone(),
            ready,
            cleanup,
            retryable_startup: false,
        });
        let (finish, result) = oneshot::channel();
        let owner = provider.owner.clone();
        tokio::spawn(async move {
            if let Ok(result) = result.await {
                owner.finish_generation(result, None, &startup, &finished);
            }
        });
        (stop, finish, generation)
    }

    #[cfg(any(target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn bash_interaction_rechecks_provider_after_command_confirmation() {
        let provider = SandboxProvider::new(SandboxConfig::default());
        let (_, finish, generation) = pending_test_launch(&provider, ProviderState::Ready);
        let policy = ExecutionPolicy {
            capabilities: super::super::SandboxCapabilities::strict(),
            root: tempfile::tempdir().unwrap().path().to_owned(),
            dispatch_paths: None,
            provider_generation: Some(generation),
        };
        let launch = GitLaunch::prepare(provider.clone(), policy, Duration::from_secs(15)).unwrap();
        use crate::approval::operator_requester::OperatorApprovalRequester;
        use crate::exec::manager::ExecApprovalManager;
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::sandbox::exec_approval::{ApprovalAction, ApprovalOutcome};
        let manager = Arc::new(ExecApprovalManager::new());
        let bus = Arc::new(GatewayEventBus::new());
        let mut events = bus.subscribe_typed();
        let requester = OperatorApprovalRequester::for_config_tier(manager.clone(), bus);
        let card = ApprovalAction::for_shell_effect("Test fixed Git".into());
        let cancel = CancellationToken::new();
        let current = provider.connection().unwrap();
        let publication = launch.approval_guard().unwrap();
        assert!(current.publication_holds_jobs());
        drop(publication);
        launch.check_admission().unwrap();
        // Registration happens on the first poll, after the earlier check.
        let request = requester.request_operator_once_guarded(
            &card,
            &cancel,
            Instant::now() + Duration::from_secs(15),
            || launch.approval_guard().ok(),
        );
        let mut disable = std::pin::pin!(provider.apply_selection(false, None));
        assert!(futures::poll!(&mut disable).is_pending());
        let mut request = std::pin::pin!(request);
        assert!(
            matches!(futures::poll!(&mut request), Poll::Ready(response) if response.outcome == ApprovalOutcome::Denied)
        );
        assert!(manager.list_pending().is_empty());
        assert!(events.try_recv().is_err());
        assert!(launch.check_admission().is_err());
        finish.send(Ok(())).unwrap();
        disable.await.unwrap();
        assert!(launch.check_admission().is_err());
    }

    #[tokio::test]
    async fn sandbox_stop_timeout_blocks_reenable() {
        let provider = SandboxProvider::new(SandboxConfig::default());
        let admitted = provider.community_admission().unwrap();
        let (stop, finish, generation) = pending_test_launch(&provider, ProviderState::Starting);
        let mut first_disable = std::pin::pin!(provider.apply_selection(false, None));
        assert!(futures::poll!(&mut first_disable).is_pending());
        assert!(stop.is_cancelled());
        assert_eq!(
            provider.handle().snapshot(),
            (ProviderState::Stopping, generation)
        );
        assert!(provider.ensure_ready().await.is_err());
        let mut second_disable = std::pin::pin!(provider.apply_selection(false, None));
        let mut reenable = std::pin::pin!(provider.apply_selection(true, None));
        let mut replacement = std::pin::pin!(provider.apply_selection(true, Some("revision-2")));
        assert!(futures::poll!(&mut second_disable).is_pending());
        assert!(futures::poll!(&mut reenable).is_pending());
        assert!(futures::poll!(&mut replacement).is_pending());
        finish
            .send(Err(transport::TransportFailure {
                message: "sandbox provider did not confirm scope cleanup".into(),
                retryable_startup: false,
            }))
            .unwrap();
        let residual = first_disable.await.unwrap_err().to_string();
        assert!(residual.contains("did not confirm scope cleanup"));
        assert!(admitted.is_cancelled());
        assert!(provider.community_admission().is_err());
        assert_eq!(second_disable.await.unwrap_err().to_string(), residual);
        assert_eq!(reenable.await.unwrap_err().to_string(), residual);
        assert!(provider.community_admission().is_err());
        assert_eq!(replacement.await.unwrap_err().to_string(), residual);
        assert!(provider.community_admission().is_err());
        assert_eq!(provider.close().await.unwrap_err().to_string(), residual);
        assert_eq!(
            provider.handle().snapshot(),
            (ProviderState::Failed, generation)
        );
        assert_eq!(
            provider.status().residual.as_deref(),
            Some("sandbox provider did not confirm scope cleanup")
        );
        assert!(provider.ensure_ready().await.is_err());
        assert!(provider.community_admission().is_err());
    }

    #[tokio::test]
    async fn sandbox_incompatible_candidate_keeps_active_generation() {
        let provider = SandboxProvider::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::ProbeFixture {
                protocol: aleph_sandbox_provider_ipc::PROTOCOL_VERSION + 1,
                native: None,
            },
        );
        let (stop, _finish, generation) = pending_test_launch(&provider, ProviderState::Ready);
        let admitted = provider.community_admission().unwrap();
        let error = provider
            .apply_selection(true, Some("revision-2"))
            .await
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("identity, protocol, generation or modes mismatch"));
        assert!(admitted.is_cancelled());
        assert!(!provider.community_admission().unwrap().is_cancelled());
        assert!(!stop.is_cancelled());
        assert_eq!(
            provider.handle().snapshot(),
            (ProviderState::Ready, generation)
        );
        let status = provider.status();
        assert_eq!(status.selected_revision, "bundled");
        assert_eq!(status.active_revision.as_deref(), Some("bundled"));
        assert!(provider.handle().acquire_call(generation).is_ok());
        assert_eq!(provider.connection().unwrap().generation, generation);
    }

    #[tokio::test]
    async fn fully_policy_blocked_candidate_preserves_serving_provider() {
        use aleph_sandbox_provider_ipc::{PreflightBlocker, PROTOCOL_VERSION};

        let provider = SandboxProvider::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::ProbeFixture {
                protocol: PROTOCOL_VERSION,
                native: Some(transport::preflight_fixture(PreflightOutcome::Blocked(
                    PreflightBlocker::DenyReadGlobs,
                ))),
            },
        );
        let (stop, _finish, generation) = pending_test_launch(&provider, ProviderState::Ready);
        let admitted = provider.community_admission().unwrap();
        let error = provider
            .submit_selection(true, Some("blocked".into()))
            .await
            .unwrap()
            .unwrap_err();
        assert!(error
            .to_string()
            .contains("cannot accept any declared mode"));
        assert!(admitted.is_cancelled());
        assert!(!provider.community_admission().unwrap().is_cancelled());
        assert!(!stop.is_cancelled());
        let status = provider.status();
        assert_eq!(status.selected_revision, "bundled");
        assert_eq!(status.native.unwrap().generation, generation);
    }

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn git_discovery_requires_checked_current_mode() {
        use aleph_sandbox_provider_ipc::PreflightBlocker;
        for outcome in [
            PreflightOutcome::PreconditionsChecked,
            PreflightOutcome::Unknown,
            PreflightOutcome::Blocked(PreflightBlocker::GitObjectTypePrerequisites),
        ] {
            let mut report =
                NativeProviderObservation::new(1, transport::preflight_fixture(outcome));
            assert_eq!(
                report.git_checked(),
                outcome == PreflightOutcome::PreconditionsChecked
            );
            report
                .modes
                .retain(|entry| entry.mode != ExecutionMode::GitObjectType);
            assert!(!report.git_checked());
        }
    }

    #[tokio::test]
    async fn provider_status_withdraws_retired_observations() {
        let provider = SandboxProvider::new(SandboxConfig::default());
        assert!(provider.status().native.is_none());
        let (stop, finish, generation) = pending_test_launch(&provider, ProviderState::Ready);
        let connection = provider.connection().unwrap();
        assert_eq!(provider.status().native.unwrap().generation, generation);
        let mut disable = std::pin::pin!(provider.apply_selection(false, None));
        assert!(futures::poll!(&mut disable).is_pending());
        assert!(stop.is_cancelled());
        assert_eq!(provider.status().state, ProviderState::Stopping);
        assert!(provider.status().native.is_none());
        finish.send(Ok(())).unwrap();
        disable.await.unwrap();
        assert_eq!(provider.status().state, ProviderState::Disabled);
        assert!(provider.status().native.is_none());
        assert!(connection.native_observation().is_some());
    }

    #[tokio::test]
    async fn sandbox_shutdown_seal_prevents_pending_config_from_reopening_admission() {
        let provider = SandboxProvider::new(SandboxConfig::default());
        let admitted = provider.community_admission().unwrap();
        let (stop, finish, generation) = pending_test_launch(&provider, ProviderState::Ready);
        let mut disable = std::pin::pin!(provider.apply_selection(false, None));
        assert!(futures::poll!(&mut disable).is_pending());
        assert!(stop.is_cancelled());
        let mut reenable = std::pin::pin!(provider.apply_selection(true, None));
        assert!(futures::poll!(&mut reenable).is_pending());
        provider.seal_admission();
        finish.send(Ok(())).unwrap();
        disable.await.unwrap();
        assert!(reenable.await.is_err());
        assert!(admitted.is_cancelled());
        assert!(provider.community_admission().is_err());
        provider.close().await.unwrap();
        assert_eq!(
            provider.handle().snapshot(),
            (ProviderState::Disabled, generation)
        );
        assert!(matches!(
            provider.ensure_ready().await,
            Err(SandboxError::Disabled)
        ));
    }

    #[tokio::test]
    async fn managed_wait_uses_receipt_before_both_output_pipes_are_drained() {
        let (job, requests) = transport::connected_test_job().await;
        let (writer, mut reader) = tokio::io::duplex(1024);
        let requests = tokio::spawn(requests.write_to(writer));
        let id = job.id;
        let connection = job.connection.clone();
        let mut process = RemoteProcess::start(job, 456);
        let pipes = process.take_stdio();
        let chunks = [(OutputStream::Stdout, b'a'), (OutputStream::Stderr, b'b')];
        for (stream, byte) in chunks {
            connection
                .receive_test_event(SandboxEvent::Output {
                    id,
                    stream,
                    chunk: StreamChunk::new(vec![byte; MAX_STREAM_BYTES]).unwrap(),
                })
                .unwrap();
        }
        let mut credited = [false; 2];
        for _ in chunks {
            let frame = tokio::time::timeout(
                Duration::from_secs(2),
                aleph_sandbox_provider_ipc::read_frame(&mut reader),
            )
            .await
            .unwrap()
            .unwrap();
            let Some(SandboxRequest::OutputCredit { id: actual, stream }) = frame else {
                panic!("expected first output credits: {frame:?}");
            };
            assert_eq!(actual, id);
            credited[stream_index(stream)] = true;
        }
        assert_eq!(credited, [true; 2]);
        for (stream, byte) in chunks {
            connection
                .receive_test_event(SandboxEvent::Output {
                    id,
                    stream,
                    chunk: StreamChunk::new(vec![byte; 7]).unwrap(),
                })
                .unwrap();
        }
        connection
            .receive_test_event(SandboxEvent::ManagedReaped {
                id,
                exit_code: Some(17),
            })
            .unwrap();
        let exit = tokio::time::timeout(Duration::from_secs(2), process.wait())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(exit.code, Some(17));
        connection
            .receive_test_event(SandboxEvent::OutputEof {
                id,
                stream: OutputStream::Stderr,
            })
            .unwrap();
        connection
            .receive_test_event(SandboxEvent::OutputEof {
                id,
                stream: OutputStream::Stdout,
            })
            .unwrap();
        connection
            .receive_test_event(SandboxEvent::Finished {
                id,
                completion: Completion {
                    spawned: true,
                    reaped: true,
                    exit_code: Some(17),
                    ..Default::default()
                },
            })
            .unwrap();
        drop(process);
        let read = |pipe: Option<super::super::managed::ManagedOutput>, expected| async move {
            let mut bytes = Vec::new();
            pipe.unwrap().read_to_end(&mut bytes).await.unwrap();
            assert_eq!(bytes, vec![expected; MAX_STREAM_BYTES + 7]);
        };
        tokio::time::timeout(Duration::from_secs(2), async {
            tokio::join!(read(pipes.stdout, b'a'), read(pipes.stderr, b'b'));
        })
        .await
        .unwrap();
        requests.abort();
    }

    #[tokio::test]
    async fn managed_wait_refuses_disconnect_and_unconfirmed_terminal() {
        for disconnect in [false, true] {
            let (job, _requests) = transport::connected_test_job().await;
            let id = job.id;
            let connection = job.connection.clone();
            let mut process = RemoteProcess::start(job, 456);
            if disconnect {
                connection.closed.cancel();
            } else {
                for stream in [OutputStream::Stdout, OutputStream::Stderr] {
                    connection
                        .receive_test_event(SandboxEvent::OutputEof { id, stream })
                        .unwrap();
                }
                connection
                    .receive_test_event(SandboxEvent::Finished {
                        id,
                        completion: Completion {
                            spawned: true,
                            reaped: true,
                            ..Default::default()
                        },
                    })
                    .unwrap_err();
            }
            let error = tokio::time::timeout(Duration::from_secs(2), process.wait())
                .await
                .unwrap()
                .unwrap_err();
            assert!(
                error.to_string().contains("cleanup is unconfirmed"),
                "{error}"
            );
        }
    }

    fn test_provider_path() -> io::Result<std::path::PathBuf> {
        let path = std::env::var_os("ALEPH_TEST_SANDBOX_PROVIDER").ok_or_else(|| {
            io::Error::other("set ALEPH_TEST_SANDBOX_PROVIDER to the locally built provider")
        })?;
        Ok(path.into())
    }

    #[tokio::test]
    #[ignore = "requires the locally built provider via ALEPH_TEST_SANDBOX_PROVIDER"]
    async fn sandbox_owner_keeps_launch_after_first_waiter_is_cancelled() {
        use std::future::{poll_fn, Future};
        use std::sync::atomic::{AtomicUsize, Ordering};
        let starts = Arc::new(AtomicUsize::new(0));
        let provider = SandboxProvider::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::Test(Arc::new({
                let starts = starts.clone();
                move |_, _| {
                    starts.fetch_add(1, Ordering::Relaxed);
                    test_provider_path()
                }
            })),
        );
        let mut first = Box::pin(provider.ensure_ready());
        poll_fn(|cx| {
            assert!(first.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        assert_eq!(provider.handle().state(), ProviderState::Starting);
        drop(first);
        let (first, second) = tokio::join!(provider.ensure_ready(), provider.ensure_ready());
        first.unwrap();
        second.unwrap();
        assert_eq!(starts.load(Ordering::Relaxed), 1);
        assert_eq!(provider.connection().unwrap().generation, 1);
        provider.close().await.unwrap();
        assert_eq!(provider.handle().state(), ProviderState::Stopped);
    }

    #[tokio::test]
    #[ignore = "requires the locally built provider via ALEPH_TEST_SANDBOX_PROVIDER"]
    async fn sandbox_compatible_replacement_retires_the_serving_generation() {
        let provider = SandboxProvider::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::Test(Arc::new(|_, _| test_provider_path())),
        );
        let original = provider.ensure_ready().await.unwrap();
        let old_connection = provider.connection().unwrap();
        provider
            .apply_selection(true, Some("bundled"))
            .await
            .unwrap();
        assert_eq!(provider.status().generation, original);
        assert!(Arc::ptr_eq(
            &provider.connection().unwrap(),
            &old_connection
        ));

        provider
            .apply_selection(true, Some("revision-2"))
            .await
            .unwrap();
        let status = provider.status();
        assert_eq!(status.state, ProviderState::Cold);
        assert_eq!(status.generation, original);
        assert_eq!(status.selected_revision, "revision-2");
        assert!(status.active_revision.is_none());
        assert!(old_connection.closed.is_cancelled());
        assert!(provider.handle().acquire_call(original).is_err());

        let replacement = provider.ensure_ready().await.unwrap();
        assert_eq!(replacement, original + 1);
        let status = provider.status();
        assert_eq!(status.state, ProviderState::Ready);
        assert_eq!(status.active_revision.as_deref(), Some("revision-2"));
        assert!(provider.handle().acquire_call(original).is_err());
        provider.close().await.unwrap();
    }

    #[cfg(windows)]
    #[tokio::test]
    #[ignore = "requires the locally built provider via ALEPH_TEST_SANDBOX_PROVIDER"]
    async fn real_provider_returns_output_and_terminal_result_to_core() {
        let provider = SandboxProvider::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::Test(Arc::new(|_, _| test_provider_path())),
        );
        provider.ensure_ready().await.unwrap();
        let root = tempfile::tempdir().unwrap();
        let policy = ExecutionPolicy {
            capabilities: super::super::SandboxCapabilities {
                network: super::super::NetworkPolicy::AllowAll,
                spawn_subprocess: true,
                ..super::super::SandboxCapabilities::strict()
            },
            root: root.path().to_owned(),
            dispatch_paths: None,
            provider_generation: Some(provider.handle().generation()),
        };
        let command = std::env::var("COMSPEC").expect("Windows command interpreter");
        let generation = provider.handle().generation();
        for expected in ["sandbox-completed", "sandbox-reused"] {
            let output = provider
                .run_job(
                    plan(
                        ExecutionMode::ControlledShell,
                        &command,
                        &[
                            "/D".into(),
                            "/C".into(),
                            format!("echo {expected} & echo sandbox-stderr 1>&2"),
                        ],
                        &HashMap::new(),
                        root.path(),
                        &policy,
                        Duration::from_secs(10),
                        4096,
                    ),
                    &policy,
                    None,
                    None,
                )
                .await
                .unwrap();
            assert_eq!(output.exit_code, Some(0));
            assert_eq!(String::from_utf8(output.stdout).unwrap().trim(), expected);
            let stderr = String::from_utf8(output.stderr).unwrap();
            let child_stderr: Vec<_> = stderr
                .lines()
                .map(str::trim_end)
                .filter(|line| {
                    !(line.starts_with("aleph sandbox-init-windows: AppContainer setup failed (")
                        && line.ends_with("); falling back to restricted-token path"))
                })
                .collect();
            assert_eq!(child_stderr, ["sandbox-stderr"], "{stderr}");
            assert_eq!(provider.handle().state(), ProviderState::Ready);
            assert_eq!(provider.handle().generation(), generation);
        }
        provider.close().await.unwrap();
        assert_eq!(provider.handle().state(), ProviderState::Stopped);
    }

    #[tokio::test]
    #[ignore = "requires the locally built provider via ALEPH_TEST_SANDBOX_PROVIDER"]
    async fn confirmed_startup_failure_retries_but_serving_disconnect_seals_admission() {
        let provider = SandboxProvider::with_launcher(
            SandboxConfig::default(),
            transport::Launcher::Test(Arc::new(|generation, _| {
                if generation == 1 {
                    return Err(io::Error::other("test launch failure"));
                }
                test_provider_path()
            })),
        );
        assert!(provider
            .ensure_ready()
            .await
            .unwrap_err()
            .to_string()
            .contains("test launch failure"));
        assert_eq!(provider.handle().state(), ProviderState::Failed);
        provider.ensure_ready().await.unwrap();
        let connection = provider.connection().unwrap();
        assert_eq!(connection.generation, 2);
        #[cfg(windows)]
        let mut dispatched = {
            let root = tempfile::tempdir().unwrap();
            let policy = ExecutionPolicy {
                capabilities: super::super::SandboxCapabilities {
                    network: super::super::NetworkPolicy::AllowAll,
                    spawn_subprocess: true,
                    ..super::super::SandboxCapabilities::strict()
                },
                root: root.path().to_owned(),
                dispatch_paths: None,
                provider_generation: Some(provider.handle().generation()),
            };
            let mut job = provider
                .start_job(
                    plan(
                        ExecutionMode::ControlledShell,
                        &std::env::var("COMSPEC").expect("Windows command interpreter"),
                        &[
                            "/D".into(),
                            "/C".into(),
                            "for /L %i in (1,1,1000000) do @echo no-replay".into(),
                        ],
                        &HashMap::new(),
                        root.path(),
                        &policy,
                        Duration::from_secs(10),
                        4096,
                    ),
                    &policy,
                    None,
                )
                .await
                .unwrap();
            let first = tokio::time::timeout(Duration::from_secs(5), job.next())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(first.event, SandboxEvent::Ready { id, .. } if id == job.id));
            (job, root)
        };
        #[cfg(unix)]
        {
            // SAFETY: this is the privately spawned fixture process.
            assert_eq!(
                unsafe { libc::kill(connection.pid as i32, libc::SIGKILL) },
                0
            );
        }
        #[cfg(windows)]
        {
            use windows_sys::Win32::Foundation::CloseHandle;
            use windows_sys::Win32::System::Threading::{
                OpenProcess, TerminateProcess, PROCESS_TERMINATE,
            };
            // SAFETY: the handle belongs to the privately spawned fixture process.
            unsafe {
                let process = OpenProcess(PROCESS_TERMINATE, 0, connection.pid);
                assert!(!process.is_null());
                assert_ne!(TerminateProcess(process, 17), 0);
                CloseHandle(process);
            }
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            while provider.handle().state() != ProviderState::Failed {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        #[cfg(windows)]
        tokio::time::timeout(Duration::from_secs(5), async {
            while dispatched.0.next().await.is_ok() {}
        })
        .await
        .unwrap();
        assert!(provider.ensure_ready().await.is_err());
        assert!(provider.close().await.is_err());
        assert_eq!(provider.handle().generation(), 2);
    }
}
