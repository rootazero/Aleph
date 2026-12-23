//! Private authority composition for a paired Shell input attempt.

use std::time::{Duration, Instant};

#[cfg(test)]
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::approval::operator_requester::OperatorApprovalRequester;
use crate::builtin_tools::process_registry::{
    encode_session_label, process_registry, RegisterOutcome,
};
use crate::builtin_tools::{code_exec, process_completion};
use crate::capability::facade::BackendLease;
use crate::capability::zahir_facade::ZahirFacade;
#[cfg(test)]
use crate::config::types::policies::EXEC_TIER_SESSION_KEY;
use crate::extension::PermissionAction;
#[cfg(test)]
use crate::gateway::agent_instance::{AgentInstance, AgentRegistry};

#[cfg(test)]
use crate::gateway::router::SessionKey;
#[cfg(test)]
use crate::gateway::server::connection::dispatch::PanelShellOrigin;
use crate::gateway::session_store::file_backend::{ShellSessionGuard, ShellSessionIdentity};
#[cfg(test)]
use crate::gateway::session_store::SessionStore;
use crate::sandbox::context::LIVE_TAIL;
use crate::sandbox::live_tail::LiveTail;
use crate::sandbox::shell_input::{
    ShellEffectDenied, ShellEffectResult, ShellInputAction, ShellPipeAttempt, JSONL_ARGS,
    JSONL_PROGRAM,
};
use crate::sandbox::shell_lifecycle::ShellLifecycle;
use crate::sandbox::{
    Sandbox, SandboxCommand, SandboxError, SandboxOutput, ShellPolicy, ShellWorkspace,
};
use crate::session::tool_execution::{ToolExecutionInputEvidence, ToolExecutionSettlement};
use crate::sync_primitives::Arc;
use crate::tools::execution_journal::ExecutionJournal;
use crate::tools::scoped::ScopedToolService;
use crate::tools::service::ToolError;

pub(crate) use super::shell_authority::PairedShellRoute;
use super::turn_permissions;
#[cfg(test)]
use super::RunRequest;

impl PairedShellRoute {
    pub(crate) fn can_offer(&self) -> bool {
        let Ok(config) = self.config.try_read() else {
            return false;
        };
        self.agent.is_tool_allowed("bash")
            && self.sandbox.can_run_fixed_jsonl(&config)
            && self.agents.try_shell_agent_guard(&self.agent).is_ok()
            && self
                .origin
                .try_effect_guard()
                .is_ok_and(|guard| guard.role_at_effect().is_some())
    }

    pub(crate) async fn launch(
        &self,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<u64, ShellEffectDenied> {
        if timeout.is_zero() || timeout > Duration::from_secs(4 * 60 * 60) {
            return Err(ShellEffectDenied::Expired);
        }
        let job = Arc::new(ShellLifecycle::default());
        let deadline = Instant::now() + timeout;
        let path = self.agent.workspace().to_path_buf();
        let workspace = tokio::task::spawn_blocking(move || ShellWorkspace::pin(&path))
            .await
            .map_err(|_| ShellEffectDenied::Stale)?
            .map_err(|_| ShellEffectDenied::Stale)?;
        let launch = SandboxCommand {
            session_id: self.session.clone(),
            tool_name: "bash".into(),
            program: JSONL_PROGRAM.into(),
            args: JSONL_ARGS.into_iter().map(str::to_owned).collect(),
            cwd: Some(workspace.path().to_path_buf()),
            env: Default::default(),
            capabilities: crate::sandbox::SandboxCapabilities {
                max_memory_mb: Some(256),
                ..Default::default()
            },
            stdin: None,
            timeout: Some(timeout),
        };
        let authority = Arc::new(
            ShellInputAuthority::bind(
                self.clone(),
                launch,
                service,
                workspace,
                job.clone(),
                deadline,
            )
            .await?,
        );
        let approved_until = authority
            .authorize_launch(service, approval, cancel)
            .await?;
        authority.check_launch(approved_until).await?;
        if cancel.is_cancelled() || Instant::now() >= deadline {
            return Err(ShellEffectDenied::Expired);
        }
        let registry = process_registry();
        let label = "jq (jsonl_inspect)";
        let id = match registry.reserve_shell(
            label,
            Some(encode_session_label(&self.session)),
            job.clone(),
        ) {
            RegisterOutcome::Registered(id) => id,
            RegisterOutcome::TooManyRunning { .. } | RegisterOutcome::AdmissionClosed => {
                return Err(ShellEffectDenied::Busy);
            }
        };
        let live = Arc::new(LiveTail::for_shell());
        registry.attach_live(id, live.clone());
        if !registry.attach_shell_input(id, &job, authority.clone()) {
            job.request_cancel();
            let _ = job.cancel_before_spawn();
            let output = code_exec::sandbox_result_to_output(
                Err(SandboxError::ExecutionFailed(
                    "fixed JSONL reservation lost".into(),
                )),
                "bash".into(),
                timeout.as_secs(),
            );
            registry.complete(id, output);
            return Err(ShellEffectDenied::Stale);
        }
        let identity = crate::approval::current_call_identity();
        let turn = crate::tools::turn_context::current_turn_context();
        let originator = crate::tools::turn_context::current_originator();
        let delivery_locale = crate::gateway::i18n::current_delivery_locale();
        let launch_journal = ExecutionJournal::in_handler();
        let session = self.session.clone();
        let _publisher = tokio::spawn(async move {
            use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace, SESSION_ID};
            use crate::tools::turn_context::{with_originator, TURN_CONTEXT};

            let workspace = ExecWorkspace::Directory(authority.workspace.path().to_path_buf());
            let run = async {
                let Some(parent) = launch_journal else {
                    authority
                        .check_launch(approved_until)
                        .await
                        .map_err(|error| {
                            SandboxError::ExecutionFailed(format!(
                                "fixed JSONL launch denied: {error:?}"
                            ))
                        })?;
                    return authority.run().await;
                };
                parent
                    .dispatch_child("bash.jsonl.launch", async {
                        ExecutionJournal::invoke(
                            ExecutionJournal::current(),
                            authority.lease.descriptor.id.clone(),
                            ToolExecutionInputEvidence::Withheld,
                            Some(authority.lease.owner_generation.0),
                            || Ok(()),
                            async {
                                authority
                                    .check_launch(approved_until)
                                    .await
                                    .map_err(|error| ToolError::PermissionDenied {
                                        name: "bash".into(),
                                        reason: format!("{error:?}"),
                                    })?;
                                authority.run().await.map_err(|error| ToolError::Execution {
                                    name: "bash".into(),
                                    cause: error.to_string(),
                                })
                            },
                        )
                        .await
                    })
                    .await
                    .map_err(|error| SandboxError::ExecutionFailed(error.to_string()))
            };
            let execute = SESSION_ID.scope(
                session.clone(),
                LIVE_TAIL.scope(live, with_exec_workspace_binding(Some(workspace), run)),
            );
            let execute =
                crate::approval::with_call_identity(identity, with_originator(originator, execute));
            let execute = crate::gateway::i18n::with_delivery_locale(delivery_locale, execute);
            let result = match turn {
                Some(turn) => TURN_CONTEXT.scope(turn, execute).await,
                None => execute.await,
            };
            let output =
                code_exec::sandbox_result_to_output(result, "bash".into(), timeout.as_secs());
            let event = process_completion::completion_event(
                id,
                label,
                output.exit_code,
                &output.stdout,
                &output.stderr,
            );
            if registry.complete(id, output) {
                process_completion::broadcast(&session, event).await;
            }
        });
        #[cfg(feature = "test-helpers")]
        process_registry().track_shell_publisher(id, _publisher);
        Ok(id)
    }

    pub(crate) async fn input(
        &self,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        id: u64,
        cancel: &CancellationToken,
        action: ShellInputAction,
    ) -> Result<ShellEffectResult, ShellEffectDenied> {
        let authority = process_registry()
            .shell_input(id, &self.session, matches!(action, ShellInputAction::Close))
            .ok_or(ShellEffectDenied::Stale)?;
        authority
            .apply(
                self,
                service,
                approval,
                id,
                authority.deadline,
                cancel,
                action,
            )
            .await
    }
}

pub(crate) struct ShellInputAuthority {
    route: PairedShellRoute,
    session: ShellSessionIdentity,
    workspace: ShellWorkspace,
    sandbox: Arc<dyn Sandbox>,
    policy: Arc<ShellPolicy>,
    launch: SandboxCommand,
    facade: Arc<ZahirFacade>,
    lease: BackendLease,
    job: Arc<ShellLifecycle>,
    deadline: Instant,
}

/// Stop the stream if a worker can no longer hand its receipt to the caller.
/// Created inside the worker so dropping a queued, unexecuted attempt does not
/// stop an otherwise healthy job.
struct UnobservedDelivery(Option<Arc<ShellLifecycle>>);

impl UnobservedDelivery {
    fn disarm(&mut self) {
        self.0 = None;
    }
}

impl Drop for UnobservedDelivery {
    fn drop(&mut self) {
        if let Some(job) = &self.0 {
            job.request_cancel();
        }
    }
}

impl ShellInputAuthority {
    /// Bootstrap from the admitted launch, before exposing its input handle.
    #[allow(clippy::too_many_arguments)]
    async fn bind(
        route: PairedShellRoute,
        launch: SandboxCommand,
        service: &ScopedToolService,
        workspace: ShellWorkspace,
        job: Arc<ShellLifecycle>,
        deadline: Instant,
    ) -> Result<Self, ShellEffectDenied> {
        if launch.session_id != route.session
            || launch.tool_name != "bash"
            || launch.program != JSONL_PROGRAM
            || !launch.args.iter().map(String::as_str).eq(JSONL_ARGS)
            || !launch.env.is_empty()
            || launch.stdin.is_some()
        {
            return Err(ShellEffectDenied::Stale);
        }
        let (facade, lease) = service.capture_paired_shell()?;
        let sandbox = route.sandbox.clone();
        let policy = sandbox
            .fixed_jsonl_policy()
            .ok_or(ShellEffectDenied::UnverifiedPolicy)?;
        let session = route.session_guard(None).await?;
        route.check_session(&session)?;
        let identity = session.identity().clone();
        drop(session);
        if launch.cwd.as_deref() != Some(workspace.path()) {
            return Err(ShellEffectDenied::Stale);
        }
        Ok(Self {
            route,
            session: identity,
            workspace,
            sandbox,
            policy,
            launch,
            facade,
            lease,
            job,
            deadline,
        })
    }

    async fn authorize_launch(
        &self,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        cancel: &CancellationToken,
    ) -> Result<Option<Instant>, ShellEffectDenied> {
        use crate::sandbox::exec_approval::{
            gate::record_gate_decision, ApprovalAction, ApprovalOutcome,
        };
        let tier = service.shell_effect_permission(
            crate::config::types::policies::exec_tier::ShellEffect::Launch,
        );
        if tier == PermissionAction::Deny {
            return Err(ShellEffectDenied::PolicyBlocked);
        }
        let session = self.route.session_guard(Some(&self.session)).await?;
        let card = ApprovalAction::for_shell_effect("Start a fixed JSONL inspection job".into());
        let deadline = self
            .deadline
            .min(Instant::now() + OperatorApprovalRequester::ONCE_WINDOW);
        let pending = self.with_authority(session, |account, permission| {
            if permission == PermissionAction::Allow && tier == PermissionAction::Allow {
                return Ok(None);
            }
            self.facade.commit_shell_effect(&self.lease, || {
                account.role_at_effect().ok_or(ShellEffectDenied::Expired)?;
                approval
                    .begin_operator_once(&card, cancel.clone(), deadline.into(), || Some(()))
                    .map(Some)
                    .map_err(|_| ShellEffectDenied::ApprovalRequired)
            })
        })?;
        let Some(pending) = pending else {
            return Ok(None);
        };
        let decision = pending.wait().await;
        if decision.outcome != ApprovalOutcome::Approved {
            return Err(ShellEffectDenied::ApprovalRequired);
        }
        record_gate_decision(&card, &decision).await;
        Ok(Some(deadline))
    }

    async fn check_launch(&self, approved_until: Option<Instant>) -> Result<(), ShellEffectDenied> {
        let session = self.route.session_guard(Some(&self.session)).await?;
        self.with_authority(session, |_, permission| {
            if approved_until.is_some_and(|deadline| Instant::now() >= deadline) {
                return Err(ShellEffectDenied::Expired);
            }
            if permission != PermissionAction::Allow && approved_until.is_none() {
                return Err(ShellEffectDenied::ApprovalRequired);
            }
            self.facade
                .validate_completion(&self.lease)
                .map_err(|_| ShellEffectDenied::Stale)
        })
    }

    fn check_permission(
        &self,
        config: &crate::Config,
        metadata: &crate::gateway::session_store::types::SessionMetadata,
        role: crate::gateway::security::store::UserRole,
    ) -> Result<PermissionAction, ShellEffectDenied> {
        let permission = turn_permissions::panel_shell_permission(
            config,
            self.route.origin.ingress(),
            crate::config::types::policies::exec_tier::ShellEffect::Launch,
            metadata,
            &self.route.agent,
            role,
        )?;
        if !self.route.agent.is_tool_allowed("bash") || permission == PermissionAction::Deny {
            return Err(ShellEffectDenied::Stale);
        }
        Ok(permission)
    }

    /// Run the native child using the exact workspace and policy-bearing
    /// sandbox captured for subsequent approved input effects.
    pub(super) async fn run(&self) -> Result<SandboxOutput, SandboxError> {
        self.sandbox
            .execute_fixed_jsonl(
                self.launch.clone(),
                &self.workspace,
                &self.job,
                self.deadline.into(),
            )
            .await
    }

    pub(super) async fn apply(
        self: &Arc<Self>,
        current: &PairedShellRoute,
        service: &ScopedToolService,
        approval: &OperatorApprovalRequester,
        job_id: u64,
        deadline: Instant,
        cancel: &CancellationToken,
        action: ShellInputAction,
    ) -> Result<ShellEffectResult, ShellEffectDenied> {
        if !self.route.same_owners(current) {
            return Err(ShellEffectDenied::Stale);
        }
        let (facade, lease) = service.capture_paired_shell()?;
        if !Arc::ptr_eq(&self.facade, &facade) || self.lease != lease {
            return Err(ShellEffectDenied::Stale);
        }
        let attempt_cancel = cancel.child_token();
        // Also stop pending work if the enclosing future is abandoned before
        // its blocking task reaches the job fence.
        let _cancel_on_drop = attempt_cancel.clone().drop_guard();
        let admission = self.route.session_guard(Some(&self.session)).await?;
        let attempt = ShellPipeAttempt::prepare(
            self.job.clone(),
            job_id,
            &self.policy,
            &self.launch,
            move |card, prefix_bytes, cancel, expires| {
                self.with_authority(admission, |account, _| {
                    self.facade.commit_shell_effect(&self.lease, || {
                        self.job.with_pending_input(prefix_bytes, || {
                            account.role_at_effect().ok_or(ShellEffectDenied::Expired)?;
                            approval
                                .begin_operator_once(card, cancel, expires, || Some(()))
                                .map_err(|_| ShellEffectDenied::ApprovalRequired)
                        })
                    })
                })
            },
            deadline.min(self.deadline),
            attempt_cancel,
            action,
        )
        .await?;
        let session = self.route.session_guard(Some(&self.session)).await?;
        let authority = self.clone();
        let parent = ExecutionJournal::in_handler();
        let worker = async move {
            let blocking = tokio::task::spawn_blocking(move || {
                let mut delivery = UnobservedDelivery(Some(authority.job.clone()));
                let result = authority.commit(session, attempt);
                // A dropped waiter can no longer observe input or EOF. The
                // delivery guard stops that process unless the waiter receives it.
                match &result {
                    Err(_) | Ok(ShellEffectResult::AlreadyClosed) => delivery.disarm(),
                    Ok(
                        ShellEffectResult::Written(_)
                        | ShellEffectResult::Closed
                        | ShellEffectResult::Ambiguous,
                    ) => {}
                }
                result.map(|result| (result, Some(delivery)))
            });
            match blocking.await {
                Ok(result) => result,
                Err(error) if error.is_cancelled() => Err(ShellEffectDenied::Expired),
                Err(_) => Ok((ShellEffectResult::Ambiguous, None)),
            }
        };
        let (result, delivery) = if let Some(parent) = parent {
            let owner = tokio::spawn(async move {
                parent
                    .dispatch_child_typed(
                        "bash.jsonl.pipe",
                        async {
                            ExecutionJournal::invoke_typed(
                                ExecutionJournal::current(),
                                crate::capability::descriptor::CapabilityId {
                                    namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                                    name: "bash".into(),
                                },
                                ToolExecutionInputEvidence::Withheld,
                                Some(lease.owner_generation.0),
                                || Ok(()),
                                worker,
                                |_| ShellEffectDenied::JournalUnavailable,
                                |result| match result {
                                    Ok((ShellEffectResult::Ambiguous, _)) => {
                                        ToolExecutionSettlement::OutcomeUnknown
                                    }
                                    Ok(_) => ToolExecutionSettlement::Succeeded,
                                    Err(ShellEffectDenied::Expired) => {
                                        ToolExecutionSettlement::Cancelled
                                    }
                                    Err(_) => ToolExecutionSettlement::Failed,
                                },
                            )
                            .await
                        },
                        |_| ShellEffectDenied::JournalUnavailable,
                    )
                    .await
            });
            owner
                .await
                .unwrap_or(Ok((ShellEffectResult::Ambiguous, None)))?
        } else {
            worker.await?
        };
        if let Some(mut delivery) = delivery {
            delivery.disarm();
        }
        Ok(result)
    }

    fn commit(
        &self,
        session: ShellSessionGuard,
        attempt: ShellPipeAttempt,
    ) -> Result<ShellEffectResult, ShellEffectDenied> {
        self.with_authority(session, |account, _| {
            self.facade
                .commit_shell_pipe_attempt(&self.lease, account.bound_attempt(attempt)?)
        })
    }

    // Reacquire for every publication and effect. Never retain a reservation
    // across human consent, nor reuse a successful publication as permission.
    fn with_authority<T>(
        &self,
        session: ShellSessionGuard,
        effect: impl FnOnce(
            &crate::gateway::server::connection::dispatch::PanelShellGuard<'_>,
            PermissionAction,
        ) -> Result<T, ShellEffectDenied>,
    ) -> Result<T, ShellEffectDenied> {
        // Session acquisition reads metadata before entering the blocking
        // operation. Every other lock here is try-only. Device revocation
        // already orders connection before the SQLite store.
        let metadata = self.route.check_session(&session)?;
        let _archive = self
            .route
            .agent_manager
            .try_workspace_archive_guard()
            .map_err(|error| {
                if crate::utils::atomic_io::is_lock_contended(&error) {
                    ShellEffectDenied::Busy
                } else {
                    ShellEffectDenied::Stale
                }
            })?;
        let config = self
            .route
            .config
            .try_read()
            .map_err(|_| ShellEffectDenied::Busy)?;
        let _agent = self.route.agents.try_shell_agent_guard(&self.route.agent)?;
        if !self.policy.matches_config(&config) {
            return Err(ShellEffectDenied::UnverifiedPolicy);
        }
        if !self
            .workspace
            .is_current(self.route.agent.workspace())
            .unwrap_or(false)
        {
            return Err(ShellEffectDenied::Stale);
        }
        let account = self.route.origin.try_effect_guard()?;
        let role = account.role_at_effect().ok_or(ShellEffectDenied::Expired)?;
        effect(&account, self.check_permission(&config, metadata, role)?)
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::gateway::busy_queue::paired_shell_owners_for_run;

    #[test]
    fn shell_workspace_witness_rejects_replacement_at_the_same_path() {
        let root = tempfile::tempdir().unwrap();
        let workspace = root.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        let witness = ShellWorkspace::pin(&workspace).unwrap();
        assert!(witness.is_current(&workspace).unwrap());

        std::fs::rename(&workspace, root.path().join("archived")).unwrap();
        assert!(witness.is_current(&workspace).is_err());
        std::fs::create_dir(&workspace).unwrap();
        assert!(!witness.is_current(&workspace).unwrap());
    }

    #[tokio::test]
    async fn shell_unobserved_commit_closes_input_and_stops() {
        use crate::sandbox::shell_input::{nonblocking_test_pipe, JsonlFrame};
        use std::io::{ErrorKind, Read};
        use std::time::Duration;

        let (mut reader, writer) = nonblocking_test_pipe();
        let job = Arc::new(ShellLifecycle::default());
        job.spawn(|| Ok(())).unwrap();
        job.ready_with_input(writer).unwrap();
        let attempt = ShellPipeAttempt::new_for_test(
            job.clone(),
            0,
            Instant::now() + Duration::from_secs(5),
            ShellInputAction::Write(JsonlFrame::from_record(&serde_json::Value::Null).unwrap()),
        );
        let (committed, committed_rx) = tokio::sync::oneshot::channel();
        let worker_job = job.clone();
        let worker = tokio::task::spawn_blocking(move || {
            let delivery = UnobservedDelivery(Some(worker_job));
            assert_eq!(attempt.consume(), Ok(ShellEffectResult::Written(5)));
            committed.send(()).unwrap();
            delivery
        });
        committed_rx.await.unwrap();
        // Dropping a JoinHandle detaches its worker and discards its receipt.
        drop(worker);
        tokio::time::timeout(Duration::from_secs(5), job.cancelled())
            .await
            .expect("unclaimed receipt must stop the stream");
        // The test pipe has no provider. Verify the writer stays open but
        // fenced until the missing peer's InputRetired boundary is modeled.
        let mut delivered = Vec::new();
        assert_eq!(
            reader.read_to_end(&mut delivered).unwrap_err().kind(),
            ErrorKind::WouldBlock
        );
        assert_eq!(delivered, b"null\n");
        assert!(matches!(job.live_guard(), Err(ShellEffectDenied::Stale)));
        job.retire_input();
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                match reader.read_to_end(&mut delivered) {
                    Ok(_) => break,
                    Err(error) if error.kind() == ErrorKind::WouldBlock => {
                        tokio::task::yield_now().await;
                    }
                    Err(error) => panic!("could not observe closed input: {error}"),
                }
            }
        })
        .await
        .expect("the writer must be closed");
        assert_eq!(delivered, b"null\n");
    }

    /// The Panel RPC fixture supplies the origin; the sandbox factory supplies
    /// the policy. The native variant also owns a real Workspace child.
    pub(crate) async fn assert_paired_shell_effect_order(
        origin: PanelShellOrigin,
        account_store: &crate::gateway::security::SecurityStore,
        native: bool,
        case: &str,
    ) {
        use crate::capability::ownership::OwnershipTree;
        use crate::config::types::policies::ExecTier;
        use crate::exec::{socket::ApprovalDecisionType, ExecApprovalManager};
        use crate::gateway::agent_instance::AgentInstanceConfig;
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::gateway::events::GatewayEventFrame;
        use crate::gateway::security::store::UserStatus;
        use crate::gateway::session_store::file_backend::{
            FileSessionStore, FileSessionStoreConfig,
        };
        use crate::gateway::session_store::types::SessionPatch;
        use crate::sandbox::exec_approval::gate::ApprovalGate;
        use crate::sandbox::provider::SandboxProvider;
        use crate::sandbox::shell_input::{nonblocking_test_pipe, JsonlFrame};
        use crate::tools::adapters::mcp_adapter::McpRegistryTool;
        use crate::tools::descriptor::ToolCapabilityDescriptor;
        use crate::tools::handlers::{builtin::BuiltinHandler, ToolHandler};
        use crate::tools::registry::ToolHandlerRegistry;
        use crate::tools::runtime::LoopToolRegistry;
        use std::io::{ErrorKind, Read};
        use std::time::Duration;

        let root = tempfile::tempdir().unwrap();
        let config_path = root.path().join("aleph.toml");
        let workspace_root = root.path().join("workspaces");
        let workspace = workspace_root.join("main");
        let agents_root = root.path().join("agents");
        let agent_manager = Arc::new(crate::AgentManager::new(
            config_path.clone(),
            workspace_root,
            agents_root.clone(),
            root.path().join("trash"),
        ));
        crate::utils::atomic_io::with_file_lock(&config_path.with_extension("toml.lock"), |_| {
            Ok(())
        })
        .unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: root.path().join("sessions"),
                ..Default::default()
            })
            .unwrap(),
        );
        let session = SessionKey::main("main");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal(origin.user_id())),
            store.get_or_create(&session),
        )
        .await
        .unwrap();
        let agents = Arc::new(AgentRegistry::new());
        agents
            .register(
                AgentInstance::new(
                    AgentInstanceConfig {
                        workspace: workspace.clone(),
                        agent_dir: agents_root.join("main"),
                        ..Default::default()
                    },
                    store.clone(),
                )
                .unwrap(),
            )
            .await;
        let agent = agents.get("main").await.unwrap();
        let mut config = crate::Config::default();
        config.security.enable_custom_patterns = false;
        config
            .policies
            .tool_permissions
            .overrides
            .insert("bash".into(), PermissionAction::Allow);
        config.sandbox.enabled = true;
        config.sandbox.linux.cpu_quota_percent = Some(50);
        config.sandbox.linux.max_pids = Some(16);
        config.sandbox.workspace_root = root.path().join("sandbox");
        let sandbox = crate::sandbox::build_sandbox(
            &config.sandbox,
            SandboxProvider::new(config.sandbox.clone()),
            Arc::new(ApprovalGate::new(None)),
            Default::default(),
            &config.security,
        );
        let mut metadata = std::collections::HashMap::new();
        crate::scope::stamp_metadata(
            &mut metadata,
            &crate::scope::ScopeAttribution::personal(origin.user_id()),
        );
        let request = RunRequest {
            run_id: "shell-fixture".into(),
            input: String::new(),
            session_key: session.clone(),
            timeout_secs: None,
            metadata,
            attachments: Vec::new(),
            pending_media: Default::default(),
            workspace_override: None,
            max_iterations_override: None,
            model_override: None,
            telecom_public: None,
            telecom_authority: None,
        };
        let owners = crate::gateway::busy_queue::PanelShellOwners {
            agents,
            config: Arc::new(RwLock::new(config)),
            agent_manager,
            sessions: store,
            sandbox: sandbox.clone(),
        };
        assert!(PairedShellRoute::for_turn(&request, agent.clone()).is_none());
        let current =
            crate::gateway::busy_queue::with_paired_shell_worker_fixture(&request, owners, async {
                let mut wrong_run = request.clone();
                wrong_run.run_id.push_str("-nested");
                assert!(PairedShellRoute::for_turn(&wrong_run, agent.clone()).is_none());

                let mut wrong_session = request.clone();
                wrong_session.session_key = SessionKey::main("other");
                assert!(paired_shell_owners_for_run(&wrong_session).is_none());

                let mut wrong_scope = request.clone();
                crate::scope::stamp_metadata(
                    &mut wrong_scope.metadata,
                    &crate::scope::ScopeAttribution::personal("other-user"),
                );
                assert!(PairedShellRoute::for_turn(&wrong_scope, agent.clone()).is_none());

                let mut requested = request.clone();
                requested
                    .metadata
                    .insert(EXEC_TIER_SESSION_KEY.into(), "full".into());
                let pending = PairedShellRoute::for_turn(&requested, agent.clone()).unwrap();
                assert!(
                    pending.session_guard(None).await.is_err(),
                    "requested Full was not saved"
                );
                requested
                    .metadata
                    .insert(EXEC_TIER_SESSION_KEY.into(), "invalid".into());
                assert!(PairedShellRoute::for_turn(&requested, agent.clone()).is_none());
                PairedShellRoute::for_turn(&request, agent).unwrap()
            })
            .await;
        let registry = Arc::new(ToolHandlerRegistry::new());
        let handler = Arc::new(BuiltinHandler::new(
            "bash".into(),
            Arc::new(crate::builtin_tools::BashExecTool::new()),
        ));
        let descriptor = ToolCapabilityDescriptor::from_definition(&handler.definition(), 0);
        registry
            .register(descriptor.clone(), handler.clone())
            .unwrap();
        let facade = ZahirFacade::new(registry.as_ref().clone(), Arc::new(OwnershipTree::new()));
        let mut projection = LoopToolRegistry::new();
        projection.bind_canonical_registry(registry, Arc::new(|_| false));
        assert!(projection.bind_canonical_facade(facade));
        projection.register(Box::new(McpRegistryTool::from_registry_entry(
            handler,
            &descriptor,
        )));
        let projection = Arc::new(projection);
        let filtered = ScopedToolService::new(projection.clone(), ["other".into()].into());
        assert!(matches!(
            filtered.capture_paired_shell(),
            Err(ShellEffectDenied::Stale)
        ));
        let bus = Arc::new(GatewayEventBus::new());
        let mut events = bus.subscribe_typed();
        let approvals = Arc::new(ExecApprovalManager::new());
        let requester = Arc::new(OperatorApprovalRequester::for_config_tier(
            approvals.clone(),
            bus,
        ));
        let service = ScopedToolService::new(projection, ["bash".into()].into())
            .with_paired_shell(Some(current.clone()))
            .with_operator_approval(requester.clone())
            .with_turn_context(crate::tools::turn_context::TurnContext {
                session_key: request.session_key.clone(),
                run_id: request.run_id.clone(),
                channel_id: String::new(),
                conversation_id: String::new(),
                caller_role: Some("member".into()),
                channel_tool_permissions: None,
                unattended: false,
                plan_gate: None,
                side_question: false,
                telecom_authority: None,
            });
        let deadline = Instant::now() + Duration::from_secs(10);
        let cancel = CancellationToken::new();
        let set_status = |status| {
            account_store
                .update_user(current.origin.user_id(), None, None, Some(status))
                .unwrap();
        };

        #[derive(Clone, Copy, Debug)]
        enum Mutation {
            ToolPermission,
            SessionTier,
            MountedPolicy,
        }
        let mutate = async |mutation, revoked| match mutation {
            Mutation::ToolPermission => {
                current
                    .config
                    .write()
                    .await
                    .policies
                    .tool_permissions
                    .overrides
                    .insert(
                        "bash".into(),
                        if revoked {
                            PermissionAction::Deny
                        } else {
                            PermissionAction::Allow
                        },
                    );
            }
            Mutation::SessionTier => {
                let tier = if revoked {
                    ExecTier::Plan
                } else {
                    ExecTier::Ask
                };
                current
                    .store
                    .patch_session(
                        &current.session,
                        &SessionPatch {
                            metadata: Some(serde_json::json!({ EXEC_TIER_SESSION_KEY: tier.id() })),
                            ..Default::default()
                        },
                    )
                    .await
                    .unwrap();
            }
            Mutation::MountedPolicy => {
                current.config.write().await.security.enable_custom_patterns = revoked;
            }
        };
        let write = |value| ShellInputAction::Write(JsonlFrame::from_record(&value).unwrap());
        // Session identity is read asynchronously. Stop polling the effect
        // at publication so revocation can deterministically win before use.
        type InputFuture<'a> = std::pin::Pin<
            &'a mut (dyn std::future::Future<Output = Result<ShellEffectResult, ShellEffectDenied>>
                         + Send
                         + 'a),
        >;
        let approve = async |events: &mut tokio::sync::broadcast::Receiver<GatewayEventFrame>,
                             effect: InputFuture<'_>| {
            let GatewayEventFrame::ApprovalRequested { approval_id, .. } = (tokio::select! {
                frame = events.recv() => frame.unwrap(),
                result = effect => panic!("effect settled before approval: {result:?}"),
                _ = tokio::time::sleep_until(deadline.into()) => panic!("missing approval"),
            }) else {
                panic!("expected operator approval");
            };
            assert!(approvals.resolve(&approval_id, ApprovalDecisionType::AllowOnce, None));
        };
        let check_resolved = |events: &mut tokio::sync::broadcast::Receiver<GatewayEventFrame>| {
            assert!(matches!(
                events.try_recv(),
                Ok(GatewayEventFrame::ApprovalResolved { .. })
            ));
        };

        if native {
            use crate::builtin_tools::process_registry::{ReadOutcome, WaitOutcome};

            let mut launch =
                Box::pin(service.launch_paired_shell(Duration::from_secs(15), &cancel));
            let GatewayEventFrame::ApprovalRequested { approval_id, .. } = (tokio::select! {
                event = events.recv() => event.unwrap(),
                result = &mut launch => panic!("Ask launch settled before approval: {result:?}"),
                _ = tokio::time::sleep_until(deadline.into()) => panic!("missing launch approval"),
            }) else {
                panic!("expected launch approval")
            };
            assert!(approvals.resolve(&approval_id, ApprovalDecisionType::AllowOnce, None));
            let id = launch
                .await
                .expect("reserve fixed jq through the scoped dispatcher");
            check_resolved(&mut events);
            let registry = process_registry();
            let caller = encode_session_label(&current.session);
            assert!(registry
                .shell_input(id, &SessionKey::main("other"), false)
                .is_none());
            let authority = registry.shell_input(id, &current.session, false).unwrap();
            let job = authority.job.clone();
            tokio::time::timeout_at(deadline.into(), async {
                while job.input_progress_for_test().is_err() {
                    assert!(registry.shell_input(id, &current.session, false).is_some());
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("fixed consumer never attached");

            // Closing the input on cancellation can let jq exit normally before
            // the provider receives Cancel. Both outcomes require a reap receipt.
            let check_cleanup = async |expected: &str| {
                job.request_cancel();
                match registry
                    .wait(id, Some(&caller), Duration::from_secs(4))
                    .await
                {
                    WaitOutcome::Killed => assert!(job.stopped()),
                    WaitOutcome::Done(output) => {
                        assert!(job.started() && job.settled());
                        assert_eq!(output.exit_code, 0);
                        assert_eq!(output.stdout.trim_end(), expected);
                        assert!(output.stderr.is_empty());
                    }
                    _ => panic!("missing terminal receipt for {case}"),
                }
                assert!(!job.has_explicit_eof());
            };
            let apply = |action| Box::pin(service.input_paired_shell(id, &cancel, action));
            if matches!(case, "withdraw-write" | "withdraw-eof") {
                let action = if case == "withdraw-eof" {
                    ShellInputAction::Close
                } else {
                    write(serde_json::json!([1]))
                };
                let mut denied = apply(action);
                approve(&mut events, denied.as_mut()).await;
                set_status(UserStatus::Deactivated);
                set_status(UserStatus::Active);
                assert_eq!(denied.await, Err(ShellEffectDenied::Stale));
                check_resolved(&mut events);
                assert_eq!(job.input_progress_for_test().unwrap(), (0, false));
                check_cleanup("").await;
                return;
            }
            for (mutation, error) in [
                (Mutation::ToolPermission, ShellEffectDenied::Stale),
                (Mutation::SessionTier, ShellEffectDenied::Stale),
                (Mutation::MountedPolicy, ShellEffectDenied::UnverifiedPolicy),
            ] {
                // Both effects must leave the *same live stream* untouched.
                for action in [write(serde_json::json!([1, 2, 3])), ShellInputAction::Close] {
                    let mut denied = apply(action);
                    approve(&mut events, denied.as_mut()).await;
                    mutate(mutation, true).await;
                    assert_eq!(denied.await.as_ref(), Err(&error), "{mutation:?}");
                    assert_eq!(job.input_progress_for_test().unwrap(), (0, false));
                    check_resolved(&mut events);
                    mutate(mutation, false).await;
                }
            }

            let mut busy = apply(write(serde_json::json!([1, 2, 3])));
            approve(&mut events, busy.as_mut()).await;
            let config_writer = current.config.write().await;
            assert_eq!(busy.await, Err(ShellEffectDenied::Busy));
            check_resolved(&mut events);
            drop(config_writer);

            let pending = CancellationToken::new();
            let mut abandoned = Box::pin(service.input_paired_shell(
                id,
                &pending,
                write(serde_json::json!([1, 2, 3])),
            ));
            approve(&mut events, abandoned.as_mut()).await;
            pending.cancel();
            assert_eq!(abandoned.await, Err(ShellEffectDenied::Expired));
            assert!(matches!(
                events.try_recv(),
                Ok(GatewayEventFrame::ApprovalExpired { .. })
            ));
            assert_eq!(job.input_progress_for_test().unwrap(), (0, false));

            let mut accepted = apply(write(serde_json::json!([1, 2])));
            approve(&mut events, accepted.as_mut()).await;
            assert_eq!(accepted.await, Ok(ShellEffectResult::Written(6)));
            if case == "withdraw-after" {
                set_status(UserStatus::Deactivated);
            }
            let cursor = tokio::time::timeout_at(deadline.into(), async {
                loop {
                    let ReadOutcome::View {
                        stdout,
                        next_cursor,
                        ..
                    } = registry.read(id, &current.session, None)
                    else {
                        panic!("fixed consumer output is unavailable");
                    };
                    if !stdout.text.is_empty() {
                        assert_eq!(stdout.text.trim_end(), r#"{"kind":"array","count":2}"#);
                        break next_cursor;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("fixed consumer should emit before EOF");
            assert!(matches!(
                events.try_recv(),
                Ok(GatewayEventFrame::ApprovalResolved { .. })
            ));
            if case == "withdraw-after" {
                for state in [UserStatus::Deactivated, UserStatus::Active] {
                    set_status(state);
                    for action in [write(serde_json::json!([0])), ShellInputAction::Close] {
                        assert_eq!(apply(action).await, Err(ShellEffectDenied::Stale));
                        assert!(events.is_empty());
                    }
                }
                assert_eq!(job.input_progress_for_test().unwrap(), (6, false));
                check_cleanup(r#"{"kind":"array","count":2}"#).await;
                return;
            }

            let mut another = apply(write(serde_json::json!({"private_marker": 42})));
            approve(&mut events, another.as_mut()).await;
            assert_eq!(another.await, Ok(ShellEffectResult::Written(22)));
            check_resolved(&mut events);
            let next = tokio::time::timeout_at(deadline.into(), async {
                loop {
                    let ReadOutcome::View {
                        stdout,
                        next_cursor,
                        ..
                    } = registry.read(id, &current.session, Some(&cursor))
                    else {
                        panic!("second fixed consumer record is unavailable");
                    };
                    if !stdout.text.is_empty() {
                        assert_eq!(stdout.text.trim_end(), r#"{"kind":"object","count":1}"#);
                        break next_cursor;
                    }
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .expect("second record should be processed before EOF");

            let mut eof = apply(ShellInputAction::Close);
            approve(&mut events, eof.as_mut()).await;
            assert_eq!(eof.await, Ok(ShellEffectResult::Closed));
            let WaitOutcome::Done(output) = registry
                .wait(id, Some(&caller), Duration::from_secs(4))
                .await
            else {
                panic!("native child should settle after EOF");
            };
            assert_eq!(output.exit_code, 0);
            assert_eq!(
                output.stdout.lines().collect::<Vec<_>>(),
                [
                    r#"{"kind":"array","count":2}"#,
                    r#"{"kind":"object","count":1}"#,
                ]
            );
            assert!(output.stderr.is_empty());
            assert!(
                matches!(registry.read(id, &current.session, Some(&next)), ReadOutcome::View { stdout, .. } if stdout.text.is_empty())
            );
            assert!(registry.shell_input(id, &current.session, false).is_none());
            return;
        }

        let workspace = ShellWorkspace::pin(&workspace).unwrap();
        let launch = SandboxCommand {
            session_id: session,
            tool_name: "bash".into(),
            program: JSONL_PROGRAM.into(),
            args: JSONL_ARGS.into_iter().map(str::to_owned).collect(),
            cwd: Some(workspace.path().to_path_buf()),
            env: Default::default(),
            capabilities: crate::sandbox::SandboxCapabilities {
                max_memory_mb: Some(256),
                ..Default::default()
            },
            stdin: None,
            timeout: Some(Duration::from_secs(15)),
        };
        let job = Arc::new(ShellLifecycle::default());
        let authority = Arc::new(
            ShellInputAuthority::bind(
                current.clone(),
                launch,
                &service,
                workspace,
                job.clone(),
                deadline,
            )
            .await
            .unwrap(),
        );
        let (mut reader, writer) = nonblocking_test_pipe();
        job.spawn(|| Ok(())).unwrap();
        job.ready_with_input(writer).unwrap();
        if case != "attached" {
            let apply = |action| {
                Box::pin(
                    authority.apply(&current, &service, &requester, 1, deadline, &cancel, action),
                )
            };
            let action = if case == "withdraw-eof" {
                ShellInputAction::Close
            } else {
                write(serde_json::Value::Null)
            };
            let mut effect = apply(action);
            approve(&mut events, effect.as_mut()).await;
            if case == "withdraw-after" {
                assert_eq!(effect.await, Ok(ShellEffectResult::Written(5)));
                let mut bytes = [0; 5];
                reader.read_exact(&mut bytes).unwrap();
                assert_eq!(&bytes, b"null\n");
            } else {
                set_status(UserStatus::Deactivated);
                set_status(UserStatus::Active);
                assert_eq!(effect.await, Err(ShellEffectDenied::Stale));
            }
            check_resolved(&mut events);
            for state in [UserStatus::Deactivated, UserStatus::Active] {
                set_status(state);
                for action in [write(serde_json::Value::Null), ShellInputAction::Close] {
                    let mut denied = apply(action);
                    tokio::select! {
                        biased;
                        _ = events.recv() => panic!("retired account was offered approval"),
                        result = &mut denied => assert_eq!(result, Err(ShellEffectDenied::Stale)),
                    }
                    assert!(events.is_empty());
                    assert_eq!(
                        reader.read(&mut [0]).unwrap_err().kind(),
                        ErrorKind::WouldBlock
                    );
                }
            }
            return;
        }
        // A refusal already in force must not even offer an approval card.
        for (mutation, expected) in [
            (Mutation::ToolPermission, ShellEffectDenied::Stale),
            (Mutation::SessionTier, ShellEffectDenied::Stale),
            (Mutation::MountedPolicy, ShellEffectDenied::UnverifiedPolicy),
        ] {
            mutate(mutation, true).await;
            for action in [write(serde_json::json!([1, 2])), ShellInputAction::Close] {
                let mut denied = Box::pin(
                    authority.apply(&current, &service, &requester, 1, deadline, &cancel, action),
                );
                let result = tokio::select! {
                    biased;
                    frame = events.recv() => panic!("approval event before refusal: {mutation:?}, event={}", frame.is_ok()),
                    result = &mut denied => result,
                };
                assert_eq!(result.as_ref(), Err(&expected), "{mutation:?}");
                assert!(events.is_empty());
                assert_eq!(job.input_progress_for_test().unwrap(), (0, false));
                assert_eq!(
                    reader.read(&mut [0]).unwrap_err().kind(),
                    ErrorKind::WouldBlock
                );
            }
            mutate(mutation, false).await;
        }
        // Revocation wins each independent authority before either write or
        // close. Run the successful write and close last on the same stream.
        let orders = [
            (Some(Mutation::ToolPermission), false),
            (Some(Mutation::ToolPermission), true),
            (Some(Mutation::SessionTier), false),
            (Some(Mutation::SessionTier), true),
            (None, false),
            (None, true),
        ];
        for (mutate_first, close) in orders {
            let action = if close {
                ShellInputAction::Close
            } else {
                ShellInputAction::Write(JsonlFrame::from_record(&serde_json::Value::Null).unwrap())
            };
            let mut effect = Box::pin(
                authority.apply(&current, &service, &requester, 1, deadline, &cancel, action),
            );
            approve(&mut events, effect.as_mut()).await;
            if let Some(mutation) = mutate_first {
                mutate(mutation, true).await;
                assert_eq!(effect.await, Err(ShellEffectDenied::Stale));
                assert_eq!(
                    reader.read(&mut [0]).unwrap_err().kind(),
                    ErrorKind::WouldBlock
                );
                mutate(mutation, false).await;
            } else if close {
                assert_eq!(effect.await, Ok(ShellEffectResult::Closed));
                assert_eq!(reader.read(&mut [0]).unwrap(), 0);
            } else {
                assert_eq!(effect.await, Ok(ShellEffectResult::Written(5)));
                let mut bytes = [0; 5];
                reader.read_exact(&mut bytes).unwrap();
                assert_eq!(&bytes, b"null\n");
            }
            assert!(matches!(
                events.try_recv(),
                Ok(GatewayEventFrame::ApprovalResolved { .. })
            ));
        }
        let repeat_eof = || {
            authority.apply(
                &current,
                &service,
                &requester,
                1,
                deadline,
                &cancel,
                ShellInputAction::Close,
            )
        };
        assert_eq!(repeat_eof().await, Ok(ShellEffectResult::AlreadyClosed));
        mutate(Mutation::ToolPermission, true).await;
        assert_eq!(repeat_eof().await, Err(ShellEffectDenied::Stale));
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        mutate(Mutation::ToolPermission, false).await;
    }
}
