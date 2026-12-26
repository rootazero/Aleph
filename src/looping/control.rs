//! Scoped control and discovery for the session wakeup Task capability.

use aleph_protocol::loop_wakeups::{
    LoopAction, LoopKey, LoopOperation, LoopOperationResult, LoopView,
};
use async_trait::async_trait;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::builtin_tools::LoopTool;
use crate::capability::backend::TOOL_NAMESPACE;
use crate::capability::descriptor::{CapabilityFacet, CapabilityId, CapabilityKind};
use crate::capability::facade::{BackendLease, Reference, ResolveError};
use crate::capability::ownership::{OwnerRef, VisibilityScope};
use crate::capability::policy_runtime::{CapabilityCallContext, ResourceUse};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
};
use crate::capability::special::{
    CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall, SpecialRegistration,
};
use crate::capability::special_dispatch::CapabilityInvocationOrigin;
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::types::policies::SessionMode;
use crate::gateway::caller_identity::{
    current_caller_conn_id, current_caller_role, current_session_control_user,
};
use crate::gateway::handoff::{desktop_key, AdmittedTurn};
use crate::gateway::router::SessionKey;
use crate::gateway::session_manager::{SessionMetadata, SessionState};
use crate::gateway::session_store::SessionStore;
use crate::scope::authority::{FireAuthority, FireSubject};
use crate::sync_primitives::Arc;
use crate::tools::turn_context::{current_session_mode, current_turn_context, role_is_operator};

use super::{LoopRegistry, LoopState, LoopStatus, StoredLoop, TransitionOutcome};

const CAPABILITY_NAME: &str = "session_wakeup";
const TASK_SOURCE_NAME: &str = "session_wakeup_task_settlement";
const NO_SESSION: &str = "Session not found or unavailable for this operation";

pub(crate) struct LoopBinding {
    pub(crate) principal: String,
    pub(crate) agent_binding: Option<aleph_protocol::chat_handoff::AgentBinding>,
    pub(crate) inherited_mode: Option<SessionMode>,
    pub(crate) role: Option<String>,
    pub(crate) channel_tool_permissions: Option<String>,
    pub(crate) project_root: Option<std::path::PathBuf>,
    pub(crate) workspace_evidence: Option<crate::session::events::WorkspaceEvidence>,
    pub(crate) owner: Option<String>,
    pub(crate) scope: Option<String>,
    pub(crate) created_at: i64,
    pub(crate) source_channel: Option<String>,
    pub(crate) task_watch: Option<super::task_events::TaskWatch>,
    pub(crate) process_watch: Option<super::monitor::ProcessWatch>,
    pub(crate) workflow_watch: Option<super::workflow::WorkflowWatch>,
    pub(crate) batch_watch: Option<super::batch::BatchWatch>,
}

struct WakeupControl {
    registry: Arc<LoopRegistry>,
    sessions: Arc<dyn SessionStore>,
    tasks: Option<super::task_events::TaskEvents>,
}

#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
struct TaskSubscriptionRequest {
    session: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    binding_revision: Option<u64>,
    selector: aleph_protocol::loop_wakeups::TaskSettlementSelector,
}

struct TaskSettlementSource(Arc<WakeupControl>);

/// One mounted source for this Gateway lifetime. A restart resolves its new
/// runtime binding, while a live withdrawal cannot be replaced in place.
pub(super) struct TaskSettlementLease {
    facade: Arc<ZahirFacade>,
    lease: BackendLease,
}

impl TaskSettlementLease {
    pub(super) fn resolve(facade: Arc<ZahirFacade>) -> Result<Self, ResolveError> {
        let context = CapabilityCallContext::from_trusted_parts(
            OwnerRef::Runtime,
            None,
            None,
            None,
            None,
            uuid::Uuid::new_v4().to_string(),
        );
        let lease = facade.resolve_special_for_call(
            &Reference {
                id: capability_id(TASK_SOURCE_NAME),
                visibility: VisibilityScope::default(),
            },
            &context,
        )?;
        Ok(Self { facade, lease })
    }

    pub(super) fn admit_notification(&self) -> Result<(), ResolveError> {
        self.facade.admit_subscription_notification(&self.lease)
    }
}

pub fn mount(
    host: &crate::capability::projection_host::ProjectionHost,
    sessions: Arc<dyn SessionStore>,
    tasks: Option<super::task_events::TaskEvents>,
) -> Result<CapabilityId, String> {
    let registry = super::global().ok_or("Session wakeup registry is unavailable")?;
    register(host, registry, sessions, tasks)
}

fn register(
    host: &crate::capability::projection_host::ProjectionHost,
    registry: Arc<LoopRegistry>,
    sessions: Arc<dyn SessionStore>,
    tasks: Option<super::task_events::TaskEvents>,
) -> Result<CapabilityId, String> {
    let schema = serde_json::to_value(schemars::schema_for!(LoopOperation))
        .map_err(|error| error.to_string())?;
    let descriptor = crate::capability::tool_adapters::descriptor(
        CapabilityKind::Task,
        &schema,
        capability_id(CAPABILITY_NAME),
    );
    let provider = ProviderHandle::new(ProviderLifecycle::ready(
        ProviderId::new(CAPABILITY_NAME).expect("static provider ID"),
        ProviderTransport::InProcess,
    ));
    let control = Arc::new(WakeupControl {
        registry,
        sessions,
        tasks,
    });
    let mut registrations = vec![SpecialRegistration::new(
        descriptor,
        schema,
        control.clone(),
        provider.clone(),
    )];
    if control.tasks.is_some() {
        let schema = serde_json::to_value(schemars::schema_for!(TaskSubscriptionRequest))
            .map_err(|error| error.to_string())?;
        let mut source = crate::capability::tool_adapters::descriptor(
            CapabilityKind::EventSource,
            &schema,
            capability_id(TASK_SOURCE_NAME),
        );
        source.facets = source
            .facets
            .with(CapabilityFacet::EventSource)
            .with(CapabilityFacet::Subscription);
        registrations.push(SpecialRegistration::new(
            source,
            schema,
            Arc::new(TaskSettlementSource(control)),
            provider,
        ));
    }
    host.mount_runtime_specials(registrations)?;
    Ok(capability_id(CAPABILITY_NAME))
}

pub(crate) async fn invoke_tool(
    mut operation: LoopOperation,
) -> Result<LoopOperationResult, String> {
    let mut turn =
        current_turn_context().ok_or("Session wakeup operations require a conversation turn")?;
    let invoke_current = |operation| {
        invoke(
            operation,
            CapabilityCallContext::for_current_turn(uuid::Uuid::new_v4().to_string()),
            CapabilityInvocationOrigin::CanonicalIngress,
        )
    };
    let Some(proof) = AdmittedTurn::capture_tool(&turn.run_id, &turn.session_key) else {
        return invoke_current(operation).await;
    };
    if operation
        .session
        .as_ref()
        .is_some_and(|target| *target == turn.session_key.to_key_string())
    {
        operation.session = None;
    }
    turn.session_key = proof.chat_key;
    crate::tools::turn_context::TURN_CONTEXT
        .scope(turn, async { invoke_current(operation).await })
        .await
}

pub(crate) async fn invoke_rpc(operation: LoopOperation) -> Result<LoopOperationResult, String> {
    let context = CapabilityCallContext::from_trusted_parts(
        OwnerRef::Runtime,
        current_session_control_user(),
        None,
        None,
        current_caller_conn_id(),
        uuid::Uuid::new_v4().to_string(),
    );
    invoke(
        operation,
        context,
        CapabilityInvocationOrigin::GatewayDomain,
    )
    .await
}

async fn invoke(
    operation: LoopOperation,
    context: CapabilityCallContext,
    origin: CapabilityInvocationOrigin,
) -> Result<LoopOperationResult, String> {
    let input = serde_json::to_value(operation).map_err(|error| error.to_string())?;
    let result = invoke_named(
        CAPABILITY_NAME,
        input,
        context,
        origin,
        CancellationToken::new(),
    )
    .await?;
    serde_json::from_value(result).map_err(|error| error.to_string())
}

fn capability_id(name: &str) -> CapabilityId {
    CapabilityId {
        namespace: TOOL_NAMESPACE.into(),
        name: name.into(),
    }
}

async fn invoke_named(
    name: &str,
    input: Value,
    context: CapabilityCallContext,
    origin: CapabilityInvocationOrigin,
    cancel: CancellationToken,
) -> Result<Value, String> {
    let host = crate::capability::projection_host::projection_host()
        .ok_or("Session wakeup capability is unavailable")?;
    let facade = host.facade();
    let lease = facade
        .resolve_special_for_call(
            &Reference {
                id: capability_id(name),
                visibility: VisibilityScope::default(),
            },
            &context,
        )
        .map_err(|error| format!("Session wakeup capability is unavailable ({error:?})"))?;
    facade
        .invoke_special(
            &lease,
            input,
            CapabilityHandlerCall::new(context, Vec::new()),
            origin,
            ResourceUse::Existing,
            cancel,
        )
        .await
        .map_err(|error| error.to_string())
}

fn caller_role(context: &CapabilityCallContext) -> Option<String> {
    if context.session_key().is_some() {
        current_turn_context().and_then(|turn| turn.caller_role)
    } else {
        current_caller_role()
    }
}

#[async_trait]
impl CapabilityHandler for TaskSettlementSource {
    async fn invoke(
        &self,
        input: Value,
        call: CapabilityHandlerCall,
        cancel: CancellationToken,
    ) -> Result<Value, CapabilityDispatchError> {
        let request: TaskSubscriptionRequest = serde_json::from_value(input)
            .map_err(|error| CapabilityDispatchError::InvalidInput(error.to_string()))?;
        let context = call.context();
        let principal = context.principal().ok_or_else(|| execution(NO_SESSION))?;
        let session = self
            .0
            .metadata(&request.session)
            .await?
            .ok_or_else(|| execution(NO_SESSION))?;
        if !can_own(
            &session,
            principal,
            context.session_key() == Some(request.session.as_str()),
        ) {
            return Err(execution(NO_SESSION));
        }
        let grant = verify_principal(&session, principal, caller_role(context).as_deref())?;
        let tasks = self
            .0
            .tasks
            .clone()
            .ok_or_else(|| execution("Task event source is unavailable"))?;
        let root = if let Some(revision) = request.binding_revision {
            let key = SessionKey::from_key_string(&request.session)
                .filter(desktop_key)
                .ok_or_else(|| execution(NO_SESSION))?;
            let binding = self
                .0
                .sessions
                .chat_binding(&key)
                .await
                .map_err(execution)?
                .filter(|live| live.revision == revision)
                .ok_or_else(|| execution("Desktop chat agent changed before task subscription"))?;
            super::monitor::tool_session_key(&key, Some(&binding)).to_key_string()
        } else {
            request.session
        };
        let watch = tokio::select! {
            _ = cancel.cancelled() => return Err(CapabilityDispatchError::Cancelled),
            watch = grant.carried().reestablish(async move { tasks.subscribe(&root, request.selector).await }) => watch.map_err(execution)?,
        };
        serde_json::to_value(watch).map_err(execution)
    }
}

#[async_trait]
impl CapabilityHandler for WakeupControl {
    async fn invoke(
        &self,
        input: Value,
        call: CapabilityHandlerCall,
        cancel: CancellationToken,
    ) -> Result<Value, CapabilityDispatchError> {
        let mut operation: LoopOperation = serde_json::from_value(input)
            .map_err(|error| CapabilityDispatchError::InvalidInput(error.to_string()))?;
        let context = call.context();
        let principal = context.principal().ok_or_else(|| {
            CapabilityDispatchError::Execution(
                "A verified person is required for session wakeups".into(),
            )
        })?;
        let role = caller_role(context);
        let result = if matches!(operation.action, LoopAction::List | LoopAction::StopAll) {
            self.collection(
                operation.action,
                principal,
                context.session_key(),
                role.as_deref(),
                &cancel,
            )
            .await
        } else {
            let target = operation
                .session
                .take()
                .or_else(|| context.session_key().map(str::to_owned))
                .ok_or_else(|| {
                    CapabilityDispatchError::InvalidInput("A session key is required".into())
                })?;
            self.session_operation(operation, &target, context, role, &cancel)
                .await
        }?;
        serde_json::to_value(result).map_err(execution)
    }
}

impl WakeupControl {
    async fn metadata(
        &self,
        target: &str,
    ) -> Result<Option<SessionMetadata>, CapabilityDispatchError> {
        let Some(key) = SessionKey::from_key_string(target).filter(|key| !key.is_tool_operation())
        else {
            return Ok(None);
        };
        self.sessions.get_metadata(&key).await.map_err(execution)
    }

    async fn session_operation(
        &self,
        operation: LoopOperation,
        target: &str,
        context: &CapabilityCallContext,
        role: Option<String>,
        cancel: &CancellationToken,
    ) -> Result<LoopOperationResult, CapabilityDispatchError> {
        let principal = context.principal().ok_or_else(|| execution(NO_SESSION))?;
        let origin = context.session_key();
        let in_session = origin == Some(target);
        let inherited_mode = if in_session && operation.action == LoopAction::Start {
            current_session_mode()
        } else {
            None
        };
        let key = SessionKey::from_key_string(target)
            .filter(|key| !key.is_tool_operation())
            .ok_or_else(|| execution(NO_SESSION))?;
        let session = self
            .sessions
            .get_metadata(&key)
            .await
            .map_err(execution)?
            .ok_or_else(|| execution(NO_SESSION))?;
        let operator = role_is_operator(role.as_deref());
        let previous = self.registry.read(target).map_err(execution)?;
        let owned = can_own(&session, principal, in_session);
        let visible = owned
            || (operator && crate::gateway::visibility::session_visible_to(&session, principal));
        if !visible {
            return Err(execution(NO_SESSION));
        }
        let action = operation.action;
        if action != LoopAction::Start
            && previous
                .as_ref()
                .is_some_and(|row| !same_session(&row.state, &session))
        {
            return Err(execution(NO_SESSION));
        }
        if matches!(
            action,
            LoopAction::Start | LoopAction::Update | LoopAction::Resume | LoopAction::Pause
        ) {
            if !owned || session.state == Some(SessionState::Stopped) {
                return Err(execution(NO_SESSION));
            }
            verify_principal(&session, principal, role.as_deref())?;
            if let Some(previous) = previous.as_ref() {
                let state = &previous.state;
                let replacing_inactive =
                    action == LoopAction::Start && state.status == LoopStatus::Stopped;
                if !replacing_inactive && !binding_matches(state, &session, principal) {
                    return Err(execution(
                        "The session wakeup is bound to a different creator or session",
                    ));
                }
            }
        }
        if action != LoopAction::Start && previous.is_none() {
            return Ok(LoopOperationResult::Row {
                row: None,
                success: false,
                message: "No wakeup in this session".into(),
            });
        }
        if cancel.is_cancelled() {
            return Err(CapabilityDispatchError::Cancelled);
        }
        let agent_binding = if desktop_key(&key)
            && matches!(
                action,
                LoopAction::Start | LoopAction::Update | LoopAction::Resume
            ) {
            let live = self
                .sessions
                .chat_binding(&key)
                .await
                .map_err(execution)?
                .ok_or_else(|| execution("Desktop chat binding is unavailable"))?;
            let expected = if action == LoopAction::Start {
                match context.actor() {
                    OwnerRef::Run(id) if in_session => {
                        let proof = AdmittedTurn::capture(&id.0, &key)
                            .filter(|turn| turn.owner_user_id == principal)
                            .ok_or_else(|| {
                                execution("Start the wakeup in a verified desktop chat turn")
                            })?;
                        Some(proof.binding)
                    }
                    _ => None,
                }
            } else {
                previous
                    .as_ref()
                    .and_then(|row| row.state.agent_binding.clone())
            };
            if !expected.as_ref().map_or_else(
                || live.revision == 0 && live.agent_id == key.agent_id(),
                |binding| binding == &live,
            ) {
                return Err(execution(
                    "Desktop chat agent changed. Start a new wakeup in the current chat turn.",
                ));
            }
            Some(live)
        } else {
            None
        };
        if action == LoopAction::Update && operation.next_wake.is_some() {
            let current =
                current_turn_context().filter(|turn| turn.session_key.to_key_string() == target);
            let wake = previous.as_ref().and_then(|row| row.state.wakeup.as_ref());
            if !matches!((current.as_ref(), wake), (Some(turn), Some(wake)) if wake.admitted_at_ms.is_some() && wake.origin.run_id == turn.run_id)
            {
                return Err(execution(
                    "next_wake requires the currently admitted wakeup turn",
                ));
            }
        }
        use aleph_protocol::loop_wakeups::{LoopTrigger, TaskSettlementSelector};
        let task_selector = match &operation.trigger {
            Some(LoopTrigger::Event { id, .. }) => Some(TaskSettlementSelector {
                id: id.clone(),
                outcomes: Vec::new(),
            }),
            Some(LoopTrigger::ClockAndTask { task, .. }) => Some(task.clone()),
            _ => None,
        };
        let task_watch = match (task_selector, action) {
            (Some(selector), LoopAction::Start | LoopAction::Update) => {
                if selector.id.trim().is_empty() {
                    return Err(execution("A task ID is required"));
                }
                let request = TaskSubscriptionRequest {
                    session: target.to_owned(),
                    binding_revision: agent_binding.as_ref().map(|binding| binding.revision),
                    selector,
                };
                let invocation = if context.session_key().is_some() {
                    CapabilityInvocationOrigin::CanonicalIngress
                } else {
                    CapabilityInvocationOrigin::GatewayDomain
                };
                let input = serde_json::to_value(request).map_err(execution)?;
                let watch = invoke_named(
                    TASK_SOURCE_NAME,
                    input,
                    context.clone(),
                    invocation,
                    cancel.child_token(),
                )
                .await
                .map_err(execution)?;
                Some(serde_json::from_value(watch).map_err(execution)?)
            }
            _ => None,
        };
        let process_watch = match (&operation.trigger, action) {
            (
                Some(aleph_protocol::loop_wakeups::LoopTrigger::Process { id, idle_ms }),
                LoopAction::Start | LoopAction::Update,
            ) => {
                verify_principal(&session, principal, role.as_deref())?;
                let owner = super::monitor::tool_session_key(&key, agent_binding.as_ref());
                Some(
                    super::monitor::ProcessWatch::attach(&owner, *id, *idle_ms)
                        .map_err(execution)?,
                )
            }
            _ => None,
        };
        let workspace = crate::sandbox::context::current_exec_workspace_binding();
        if action == LoopAction::Start
            && workspace
                .as_ref()
                .is_some_and(|workspace| workspace.is_owned_worktree())
        {
            return Err(execution(
                "A session wakeup cannot outlive its owned worktree",
            ));
        }
        let workflow_watch = match (&operation.trigger, action) {
            (
                Some(aleph_protocol::loop_wakeups::LoopTrigger::Workflow { team_id, selection }),
                LoopAction::Start | LoopAction::Update,
            ) => {
                if !matches!(
                    selection,
                    aleph_protocol::loop_wakeups::WorkflowSelection::Attach { .. }
                ) {
                    if !in_session {
                        return Err(execution(
                            "A new workflow requires the originating session and its initiating conversation turn",
                        ));
                    }
                    crate::workflow::launch::check_loop_selection(
                        team_id.as_deref().unwrap_or_default(),
                        selection,
                    )
                    .map_err(execution)?;
                }
                let grant = verify_principal(&session, principal, role.as_deref())?;
                let tasks = self
                    .tasks
                    .clone()
                    .ok_or_else(|| execution("Workflow source is unavailable"))?;
                let scope = session.scope_id.clone().unwrap_or_else(|| {
                    crate::scope::ScopeId::Personal(principal.to_owned()).render()
                });
                if in_session && team_id.is_none() {
                    if let Some(row) = previous
                        .as_ref()
                        .filter(|row| binding_matches(&row.state, &session, principal))
                    {
                        if let Some(watch) = row.state.workflow_watch.as_ref() {
                            if watch
                                .matches_replay(&tasks, selection.clone())
                                .await
                                .map_err(execution)?
                            {
                                return Ok(LoopOperationResult::Row {
                                    row: previous.map(|row| {
                                        view(
                                            row,
                                            action_permissions(
                                                &session,
                                                principal,
                                                in_session,
                                                role.as_deref(),
                                            ),
                                        )
                                    }),
                                    success: true,
                                    message: "Workflow already registered".into(),
                                });
                            }
                        }
                    }
                }
                LoopTool::validate_workflow_registration(
                    &operation,
                    previous.as_ref().map(|row| &row.state),
                )
                .map_err(execution)?;
                let clarification = if matches!(
                    selection,
                    aleph_protocol::loop_wakeups::WorkflowSelection::Attach { .. }
                ) {
                    None
                } else {
                    let turn = current_turn_context()
                        .filter(|turn| {
                            in_session
                                && turn.session_key.to_key_string() == target
                                && !turn.unattended
                                && !previous
                                    .as_ref()
                                    .and_then(|row| row.state.wakeup.as_ref())
                                    .is_some_and(|wake| wake.origin.run_id == turn.run_id)
                        })
                        .ok_or_else(|| {
                            execution("Workflow launch requires the initiating conversation turn")
                        })?;
                    turn.is_channel_routable()
                        .then(|| crate::workflow::clarify::ClarifyContext {
                            channel_id: turn.channel_id,
                            conversation_id: turn.conversation_id,
                            session_key: target.to_owned(),
                        })
                };
                let root = target.to_owned();
                let principal = principal.to_owned();
                let (team_id, selection) = (team_id.clone(), selection.clone());
                Some(
                    grant
                        .carried()
                        .reestablish(async move {
                            super::workflow::WorkflowWatch::prepare(
                                &tasks,
                                &root,
                                (&principal, &scope),
                                team_id,
                                selection,
                                clarification,
                            )
                            .await
                        })
                        .await
                        .map_err(execution)?,
                )
            }
            _ => None,
        };
        let editable = action_permissions(&session, principal, in_session, role.as_deref());
        let batch_watch = match (&operation.trigger, action) {
            (
                Some(aleph_protocol::loop_wakeups::LoopTrigger::Batch { items }),
                LoopAction::Start | LoopAction::Update,
            ) => {
                verify_principal(&session, principal, role.as_deref())?;
                Some(super::batch::BatchWatch::new(items.clone()).map_err(execution)?)
            }
            _ => None,
        };
        let project_root = crate::projects::current_project_root();
        let workspace_evidence = project_root.as_deref().map(|root| {
            crate::sandbox::context::current_exec_workspace_for(Some(root))
                .as_ref()
                .map_or_else(
                    || crate::session::events::WorkspaceEvidence::capture(Some(root)),
                    crate::sandbox::context::ExecWorkspace::workspace_evidence,
                )
        });
        let binding = LoopBinding {
            agent_binding,
            principal: principal.to_owned(),
            inherited_mode,
            role,
            channel_tool_permissions: current_turn_context()
                .and_then(|turn| turn.channel_tool_permissions),
            project_root,
            workspace_evidence,
            source_channel: source_channel(&session).map(str::to_owned),
            owner: session.owner_user_id.clone(),
            scope: session.scope_id.clone(),
            created_at: session.created_at,
            task_watch,
            process_watch,
            workflow_watch,
            batch_watch,
        };
        let tool = LoopTool::new(self.registry.clone());
        let output = tool
            .apply_authorized(
                origin.unwrap_or(target),
                target,
                operation,
                previous,
                binding,
            )
            .map_err(execution)?;
        let row = self
            .registry
            .read(target)
            .map_err(execution)?
            .filter(|row| same_session(&row.state, &session))
            .map(|row| {
                let editable = editable && binding_matches(&row.state, &session, principal);
                view(row, editable)
            });
        Ok(LoopOperationResult::Row {
            row,
            success: output.success,
            message: output.message,
        })
    }

    async fn collection(
        &self,
        action: LoopAction,
        principal: &str,
        origin: Option<&str>,
        role: Option<&str>,
        cancel: &CancellationToken,
    ) -> Result<LoopOperationResult, CapabilityDispatchError> {
        let operator = role_is_operator(role);
        if action == LoopAction::StopAll && !operator {
            return Err(execution(
                "Stopping all session wakeups requires operator authorization",
            ));
        }
        let mut rows = Vec::new();
        let mut stopped = 0;
        for row in self.registry.list_rows().map_err(execution)? {
            let target = &row.state.session_id;
            let Some(session) = self.metadata(target).await? else {
                continue;
            };
            let in_session = origin == Some(target.as_str());
            let visible = can_own(&session, principal, in_session)
                || (operator
                    && crate::gateway::visibility::session_visible_to(&session, principal));
            if !visible || !same_session(&row.state, &session) {
                continue;
            }
            if cancel.is_cancelled() {
                return Err(CapabilityDispatchError::Cancelled);
            }
            if action == LoopAction::List {
                let editable = action_permissions(&session, principal, in_session, role)
                    && binding_matches(&row.state, &session, principal);
                rows.push(view(row, editable));
            } else if let Some(TransitionOutcome::Applied { .. }) = self
                .registry
                .transition_at_revision(
                    target,
                    row.revision,
                    LoopStatus::Stopped,
                    Some("Stopped by the operator".into()),
                )
                .map_err(execution)?
            {
                LoopTool::clear_stopped_strategy(target);
                stopped += 1;
            }
        }
        rows.sort_by(|left, right| left.key.session_id.cmp(&right.key.session_id));
        let message = if action == LoopAction::List {
            if rows.is_empty() {
                "No session wakeups".into()
            } else {
                rows.iter()
                    .map(|row| format!("{}: {} ({})", row.key.session_id, row.prompt, row.status))
                    .collect::<Vec<_>>()
                    .join("\n")
            }
        } else {
            format!("Stopped {stopped} session wakeups")
        };
        Ok(LoopOperationResult::Rows {
            rows,
            success: true,
            message,
        })
    }
}

fn source_channel(session: &SessionMetadata) -> Option<&str> {
    session
        .identity_meta
        .as_ref()
        .map(|identity| identity.source_channel.as_str())
}

fn can_own(session: &SessionMetadata, principal: &str, in_session: bool) -> bool {
    match session.owner_user_id.as_deref() {
        Some(owner) => {
            owner == principal && crate::gateway::visibility::session_visible_to(session, principal)
        }
        None => {
            in_session
                && session.scope_id.as_deref().is_none_or(|_| {
                    crate::gateway::visibility::session_visible_to(session, principal)
                })
        }
    }
}

fn same_session(state: &LoopState, session: &SessionMetadata) -> bool {
    state.session_id == session.key
        && state.bound_session_created_at == Some(session.created_at)
        && state.bound_source_channel.as_deref() == source_channel(session)
        && state.owner_user_id == session.owner_user_id
        && state.scope_id == session.scope_id
}

pub(super) fn binding_matches(
    state: &LoopState,
    session: &SessionMetadata,
    principal: &str,
) -> bool {
    state.creator_principal.as_deref() == Some(principal) && same_session(state, session)
}

fn verify_principal(
    session: &SessionMetadata,
    principal: &str,
    role: Option<&str>,
) -> Result<crate::scope::authority::Granted, CapabilityDispatchError> {
    match crate::scope::authority::resolve(&FireSubject {
        owner: session.owner_user_id.as_deref(),
        scope: session.scope_id.as_deref(),
        author: Some(principal),
        carried_role: role,
    }) {
        FireAuthority::Granted(grant) => Ok(grant),
        FireAuthority::Legacy | FireAuthority::Unknown(_) | FireAuthority::Refused(_) => Err(
            execution("The session wakeup creator could not be authorized"),
        ),
    }
}

fn action_permissions(
    session: &SessionMetadata,
    principal: &str,
    in_session: bool,
    role: Option<&str>,
) -> bool {
    can_own(session, principal, in_session)
        && session.state != Some(SessionState::Stopped)
        && verify_principal(session, principal, role).is_ok()
}

fn view(row: StoredLoop, mut editable: bool) -> LoopView {
    let state = row.state;
    let cleanup_pending = state.cleanup_pending();
    use aleph_protocol::loop_wakeups::{LoopTrigger, TaskSettlementSelector};
    let clock_or_trigger = state.cadence.trigger();
    let trigger = match (&state.task_watch, &clock_or_trigger) {
        (
            Some(watch),
            LoopTrigger::Fixed { .. } | LoopTrigger::Calendar { .. } | LoopTrigger::Adaptive,
        ) => LoopTrigger::ClockAndTask {
            clock: Box::new(clock_or_trigger),
            task: TaskSettlementSelector {
                id: watch.task_id.clone(),
                outcomes: watch.outcomes.clone(),
            },
        },
        _ => clock_or_trigger,
    };
    let last_wake_ms = state.last_wake.as_ref().map(|wake| wake.at_ms);
    let mut allowed_actions = vec![LoopAction::Status];
    editable &= state.creator_principal.is_some();
    if state.is_adjustable() {
        allowed_actions.push(LoopAction::Stop);
        if editable {
            allowed_actions.push(LoopAction::Update);
            match state.status {
                LoopStatus::Active => allowed_actions.push(LoopAction::Pause),
                LoopStatus::Paused if !state.token_budget_needs_confirmation => {
                    allowed_actions.push(LoopAction::Resume)
                }
                _ => {}
            }
        }
    }
    LoopView {
        key: LoopKey {
            session_id: state.session_id,
            instance_id: state.instance,
        },
        revision: row.revision,
        prompt: state.prompt,
        status: state.status.as_str().into(),
        cadence: state.cadence.describe(),
        trigger,
        allowed_actions,
        cleanup_pending,
        last_wake_ms,
        observed_status: state
            .task_watch
            .as_ref()
            .map(|watch| watch.status.clone())
            .or_else(|| {
                state
                    .process_watch
                    .as_ref()
                    .map(|watch| watch.status.clone())
            })
            .or_else(|| {
                state
                    .workflow_watch
                    .as_ref()
                    .map(|watch| watch.status.clone())
            })
            .or_else(|| {
                state
                    .batch_watch
                    .as_ref()
                    .map(super::batch::BatchWatch::summary)
            }),
        next_wake_ms: state.next_wake_ms,
        iterations_used: state.iterations_used,
        max_iterations: state.max_iterations,
        deadline_ms: state.deadline_ms,
        token_budget: state.token_budget,
        stop_reason: state.stop_reason,
        scope_id: state.scope_id,
        created_at_ms: state.created_at_ms,
    }
}

fn execution(error: impl ToString) -> CapabilityDispatchError {
    CapabilityDispatchError::Execution(error.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::ownership::OwnershipTree;
    use crate::capability::projection_host::ProjectionHost;
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use crate::tools::registry::ToolHandlerRegistry;

    #[tokio::test]
    async fn loop_task_provider_is_mounted_and_rejects_unverified_control() {
        let temp = tempfile::tempdir().unwrap();
        let host =
            ProjectionHost::mount(ToolHandlerRegistry::new(), Arc::new(OwnershipTree::new()));
        assert!(host.wait_until_ready().await);
        let sessions = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().join("sessions"),
            ..Default::default()
        })
        .unwrap();
        let id = register(
            &host,
            Arc::new(LoopRegistry::default()),
            Arc::new(sessions),
            None,
        )
        .unwrap();
        let facade = host.facade();
        let context = CapabilityCallContext::from_trusted_parts(
            OwnerRef::Runtime,
            None,
            None,
            None,
            None,
            "unverified-loop-test".into(),
        );
        let lease = facade
            .resolve_special_for_call(
                &Reference {
                    id,
                    visibility: VisibilityScope::default(),
                },
                &context,
            )
            .unwrap();
        assert_eq!(lease.descriptor.kind, CapabilityKind::Task);
        let result = facade
            .invoke_special(
                &lease,
                serde_json::json!({"action":"start", "session": "forged", "prompt": "hello"}),
                CapabilityHandlerCall::new(context, Vec::new()),
                CapabilityInvocationOrigin::GatewayDomain,
                ResourceUse::Existing,
                CancellationToken::new(),
            )
            .await;
        assert!(result.unwrap_err().to_string().contains("verified person"));
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn task_notification_rechecks_authority_after_observation() {
        use crate::tasks::coordination::store::SqliteCoordTaskStore;

        let temp = tempfile::tempdir().unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        assert!(host.wait_until_ready().await);
        let sessions = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().join("sessions"),
            ..Default::default()
        })
        .unwrap();
        let tasks = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        register(
            &host,
            Arc::new(LoopRegistry::default()),
            Arc::new(sessions),
            Some(super::super::task_events::TaskEvents::new(
                Arc::new(tasks),
                None,
            )),
        )
        .unwrap();
        let lease = TaskSettlementLease::resolve(host.facade()).unwrap();
        lease.admit_notification().unwrap();
        assert!(tree.revoke(&capability_id(TASK_SOURCE_NAME)));
        assert!(lease.admit_notification().is_err());
        assert!(TaskSettlementLease::resolve(host.facade()).is_err());
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn wakeup_mount_rolls_back_handlers_on_an_incompatible_source_binding() {
        use crate::capability::ownership::{LifetimeScope, TaskId};
        use crate::tasks::coordination::store::SqliteCoordTaskStore;

        let temp = tempfile::tempdir().unwrap();
        let tree = Arc::new(OwnershipTree::new());
        let host = ProjectionHost::mount(ToolHandlerRegistry::new(), tree.clone());
        assert!(host.wait_until_ready().await);
        let source = capability_id(TASK_SOURCE_NAME);
        let control = capability_id(CAPABILITY_NAME);
        let visibility = VisibilityScope::default();
        let incumbent = OwnerRef::Task(TaskId("existing-owner".into()));
        tree.register(
            source.clone(),
            incumbent.clone(),
            LifetimeScope::Task,
            visibility.clone(),
        )
        .unwrap();
        let generation = tree.generation(&source, &visibility).unwrap();
        let sessions = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().join("sessions"),
            ..Default::default()
        })
        .unwrap();
        let tasks = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        let result = register(
            &host,
            Arc::new(LoopRegistry::default()),
            Arc::new(sessions),
            Some(super::super::task_events::TaskEvents::new(
                Arc::new(tasks),
                None,
            )),
        );
        assert!(result.is_err());
        assert!(host.specials().capture(&control).is_none());
        assert!(host.specials().capture(&source).is_none());
        assert_eq!(tree.generation(&control, &visibility), None);
        assert_eq!(tree.owner_of(&source, &visibility), Some(incumbent));
        assert_eq!(tree.generation(&source, &visibility), Some(generation));
        host.close_and_await().await;
    }

    #[test]
    fn ownerless_activation_requires_in_session_binding() {
        let session = SessionMetadata {
            key: "session".into(),
            created_at: 10,
            ..Default::default()
        };
        assert!(!can_own(&session, "creator", false));
        assert!(can_own(&session, "creator", true));
        let mut state = LoopState::new(
            "session",
            "watch",
            super::super::Cadence::Fixed {
                interval_ms: 60_000,
            },
            0,
        );
        state.creator_principal = Some("creator".into());
        state.bound_session_created_at = Some(10);
        assert!(binding_matches(&state, &session, "creator"));
        assert!(!binding_matches(&state, &session, "another-person"));
        let rebound = SessionMetadata {
            created_at: 11,
            ..session
        };
        assert!(!binding_matches(&state, &rebound, "creator"));
    }
}
