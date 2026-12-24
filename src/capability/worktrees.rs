//! RPC and agent calls resolve the same mounted, revocable worktree provider.
use super::{
    backend::TOOL_NAMESPACE,
    descriptor::{CapabilityId, CapabilityKind},
    facade::Reference,
    ownership::{OwnerRef, VisibilityScope},
    policy_runtime::{CapabilityCallContext, ResourceUse},
    projection_host::projection_host,
    provider::{ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport},
    special::{
        CapabilityDispatchError, CapabilityHandler, CapabilityHandlerCall, SpecialRegistration,
    },
    special_dispatch::{CapabilityInvocationError, CapabilityInvocationOrigin},
};
use crate::{
    gateway::{caller_identity, event_bus::GatewayEventBus, security::store::SecurityStore},
    projects::{
        authz::{self, WorktreeAction},
        worktrees::{lifecycle::LifecycleResources, preview::Previews, WorktreeService},
        ProjectStatus, ProjectStore,
    },
};
use aleph_protocol::worktrees::*;
use async_trait::async_trait;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Debug, serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum WorktreeCommand {
    Archive(LifecycleRequest),
    Restore(LifecycleRequest),
    Merge(ReviewRequest),
    Remove(ReviewRequest),
    Reviews(ReviewQuery),
    Create(CreateWorktree),
    SessionsCreate(CreateWorktreeSession),
    List(ListWorktrees),
    Refresh(ListWorktrees),
    Rename(RenameWorktree),
    Get(WorktreeRequest),
    Changes(WorktreeChanges),
    Diff(WorktreeDiff),
    PreviewStart(StartPreview),
    PreviewStop(StopPreview),
    PreviewList(WorktreeRequest),
    PreviewViewer(PreviewViewer),
    Reconcile(WorktreeRequest),
    SettingsGet(ListWorktrees),
    SettingsSet(SetWorktreeSettings),
}

pub(crate) const DESCRIPTION: &str = "Manage Git worktrees. list/refresh/settings_get by project_id, rename by id/revision/operation_id/title, get/reconcile by worktree_id, create by project_id/title/operation_id, sessions_create by id/operation_id. Review changes by id/revision and diff by id/generation/file_id. Use next_cursor as cursor. Managers use settings_set with expected_revision. Preview_start requires id/operation_id/command and human approval. Preview_list by worktree_id, preview_stop by id/operation_id/process_id. Archive/restore by id/revision/operation_id. Propose merge/remove with the same fields. Managers list reviews by project_id and explicitly confirm tickets in the client. Reuse operation_id on retry.";
const NAME: &str = "worktrees";
fn id() -> CapabilityId {
    CapabilityId {
        namespace: TOOL_NAMESPACE.into(),
        name: NAME.into(),
    }
}

pub struct WorktreeCapabilitySource {
    service: WorktreeService,
    previews: Previews,
    terminal: Arc<super::tool_adapters::TerminalCapabilitySource>,
    execution: Option<Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>>,
    store: Arc<ProjectStore>,
    users: Arc<SecurityStore>,
}

impl WorktreeCapabilitySource {
    pub fn new(
        store: Arc<ProjectStore>,
        users: Arc<SecurityStore>,
        bus: Arc<GatewayEventBus>,
        browser: Arc<super::browser_source::BrowserCapabilitySource>,
        approvals: Arc<crate::exec::ExecApprovalManager>,
        config: Arc<tokio::sync::RwLock<crate::config::Config>>,
        sessions: Arc<dyn crate::gateway::session_store::SessionStore>,
        terminal: Arc<super::tool_adapters::TerminalCapabilitySource>,
        execution: Option<Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>>,
    ) -> Self {
        Self {
            terminal,
            execution,
            previews: Previews::new(
                store.clone(),
                users.clone(),
                browser,
                approvals,
                config,
                sessions,
            ),
            service: WorktreeService::new(store.clone()).with_events(bus),
            store,
            users,
        }
    }

    pub(crate) fn registration(self: Arc<Self>) -> Result<SpecialRegistration, String> {
        let schema = serde_json::to_value(schemars::schema_for!(WorktreeCommand))
            .map_err(|e| e.to_string())?;
        let descriptor = super::tool_adapters::descriptor(CapabilityKind::Task, &schema, id());
        let provider = ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new(NAME).expect("static provider ID"),
            ProviderTransport::InProcess,
        ));
        Ok(SpecialRegistration::new(descriptor, schema, self, provider))
    }

    pub async fn reconcile_startup(&self) {
        if let Err(error) = self.service.reconcile_startup(&self.users).await {
            tracing::warn!(?error, "worktree startup reconciliation incomplete");
        }
    }

    fn project(&self, actor: &str, project: &ProjectId) -> Result<(), WorktreeError> {
        authz::project_for(&self.store, &project.0, Some(actor))
            .filter(|room| room.status == ProjectStatus::Active)
            .map(|_| ())
            .ok_or(WorktreeError::Forbidden)
    }

    fn read(&self, actor: &str, tree: WorktreeSnapshot) -> Result<Value, WorktreeError> {
        authz::authorize_worktree(actor, &tree, WorktreeAction::Read, &self.store)?;
        if !authz::may_choose_worktree_directory() {
            return Err(WorktreeError::Forbidden);
        }
        Ok(json!(tree))
    }

    async fn execute(&self, actor: &str, command: WorktreeCommand) -> Result<Value, WorktreeError> {
        if !authz::is_active_principal(&self.users, actor) {
            return Err(WorktreeError::Forbidden);
        }
        let lifecycle = self.service.lifecycle(&self.users, self);
        let refresh = matches!(&command, WorktreeCommand::Refresh(_));
        match command {
            WorktreeCommand::Archive(input) => Ok(json!(
                lifecycle
                    .apply(actor, LifecycleAction::Archive, &input, None)
                    .await?
            )),
            WorktreeCommand::Restore(input) => Ok(json!(
                lifecycle
                    .apply(actor, LifecycleAction::Restore, &input, None)
                    .await?
            )),
            WorktreeCommand::Reviews(input) => {
                let reviews = match input.ticket {
                    Some(ticket) => {
                        lifecycle
                            .patch(actor, &input.project_id, &ticket, input.cursor)
                            .await?
                    }
                    None if input.cursor.is_some() => return Err(WorktreeError::InvalidRequest),
                    None => lifecycle.reviews(actor, &input.project_id)?,
                };
                Ok(json!(reviews))
            }
            WorktreeCommand::Merge(input) => {
                self.review(actor, LifecycleAction::Merge, input).await
            }
            WorktreeCommand::Remove(input) => {
                self.review(actor, LifecycleAction::Remove, input).await
            }
            WorktreeCommand::PreviewStart(input) => {
                self.previews.start(&self.service, actor, input).await
            }
            WorktreeCommand::PreviewStop(input) => self.previews.stop(actor, input).await,
            WorktreeCommand::PreviewList(input) => {
                self.previews.list(actor, &input.worktree_id).await
            }
            WorktreeCommand::PreviewViewer(input) => self.previews.viewer(actor, input).await,
            WorktreeCommand::Rename(input) => {
                self.read(actor, self.service.rename(actor, &input).await?)
            }
            WorktreeCommand::List(input) | WorktreeCommand::Refresh(input) => {
                self.project(actor, &input.project_id)?;
                let ids = self.store.worktree_ids_for(actor, &input.project_id.0)?;
                if !authz::may_choose_worktree_directory() {
                    return Ok(json!([]));
                }
                let mut trees = Vec::with_capacity(ids.len());
                for id in ids {
                    let id = WorktreeId(id);
                    if refresh {
                        self.service.refresh(actor, &id).await?;
                    }
                    let tree = self.store.worktree(&id)?;
                    authz::authorize_worktree(actor, &tree, WorktreeAction::Read, &self.store)?;
                    trees.push(tree);
                }
                self.project(actor, &input.project_id)?;
                Ok(json!(trees))
            }
            WorktreeCommand::SettingsGet(input) => {
                self.project(actor, &input.project_id)?;
                if !authz::may_choose_worktree_directory() {
                    return Err(WorktreeError::Forbidden);
                }
                Ok(json!(self.store.worktree_settings(&input.project_id)?))
            }
            WorktreeCommand::SettingsSet(input) => {
                authz::require_worktree_execution()?;
                Ok(json!(
                    self.service.set_settings(actor, &self.users, input).await?
                ))
            }
            WorktreeCommand::SessionsCreate(input) => {
                let key = self
                    .service
                    .create_session(actor, &input.id, &input.operation_id)
                    .await?;
                Ok(json!({"session_key": key}))
            }
            WorktreeCommand::Create(input) => {
                self.read(actor, self.service.create(actor, input).await?)
            }
            WorktreeCommand::Changes(input) => {
                Ok(json!(self.service.changes(actor, &input).await?))
            }
            WorktreeCommand::Diff(input) => Ok(json!(self.service.diff(actor, &input).await?)),
            WorktreeCommand::Get(input) => {
                self.read(actor, self.store.worktree(&input.worktree_id)?)
            }
            WorktreeCommand::Reconcile(input) => {
                if self.store.worktree(&input.worktree_id)?.creator_id != actor {
                    return Ok(json!(
                        lifecycle
                            .reconcile_departed(actor, &input.worktree_id)
                            .await?
                    ));
                }
                self.read(
                    actor,
                    self.service.reconcile(actor, &input.worktree_id).await?,
                )
            }
        }
    }
    async fn review(
        &self,
        actor: &str,
        action: LifecycleAction,
        input: ReviewRequest,
    ) -> Result<Value, WorktreeError> {
        let lifecycle = self.service.lifecycle(&self.users, self);
        let request = LifecycleRequest {
            id: input.id,
            revision: input.revision,
            operation_id: input.operation_id,
        };
        if let Some(ticket) = input.ticket {
            Ok(json!(
                lifecycle
                    .apply(actor, action, &request, Some(&ticket))
                    .await?
            ))
        } else {
            Ok(json!(lifecycle.review(actor, action, &request).await?))
        }
    }
}

impl LifecycleResources for WorktreeCapabilitySource {
    async fn stop(&self, tree: &WorktreeSnapshot) -> Result<(), WorktreeError> {
        use crate::routing::session_key::SessionKey;
        use tokio::time::{timeout, Duration};
        timeout(Duration::from_secs(15), async {
            if let Some(engine) = &self.execution {
                let mut keys = std::collections::HashSet::new();
                for resource in &tree.resources {
                    let WorktreeResource::Session(raw) = resource else {
                        continue;
                    };
                    let session = SessionKey::parse(&raw.0).ok_or(WorktreeError::Conflict)?;
                    keys.insert(raw.0.clone());
                    if let Some(side) = crate::gateway::btw::side_session_of(&session) {
                        keys.insert(side.to_key_string());
                    }
                    engine
                        .cancel_session(&session)
                        .await
                        .map_err(|_| WorktreeError::Conflict)?;
                }
                engine
                    .wait_for_worktree_runs(&keys)
                    .await
                    .map_err(|_| WorktreeError::Conflict)?;
            }
            if let Some(manager) = self.terminal.manager() {
                if !manager.stop_worktree(&tree.creator_id, &tree.id).await {
                    return Err(WorktreeError::Conflict);
                }
            }
            self.previews
                .stop_worktree(tree)
                .await
                .then_some(())
                .ok_or(WorktreeError::Conflict)
        })
        .await
        .map_err(|_| WorktreeError::Conflict)?
    }
}

#[async_trait]
impl CapabilityHandler for WorktreeCapabilitySource {
    async fn invoke(
        &self,
        input: Value,
        call: CapabilityHandlerCall,
        cancel: CancellationToken,
    ) -> Result<Value, CapabilityDispatchError> {
        if cancel.is_cancelled() {
            return Err(CapabilityDispatchError::Cancelled);
        }
        let actor = call
            .context()
            .principal()
            .ok_or(CapabilityDispatchError::Unavailable)?;
        let operation = serde_json::from_value(input).map_err(|_| {
            CapabilityDispatchError::InvalidInput("invalid worktree request".into())
        })?;
        // A model acting for a manager cannot supply human confirmation.
        if call.context().session_key().is_some()
            && matches!(
                &operation,
                WorktreeCommand::Merge(ReviewRequest {
                    ticket: Some(_),
                    ..
                }) | WorktreeCommand::Remove(ReviewRequest {
                    ticket: Some(_),
                    ..
                })
            )
        {
            return Err(CapabilityDispatchError::Unavailable);
        }
        let result = self.execute(actor, operation).await;
        if !authz::is_active_principal(&self.users, actor) {
            return Err(CapabilityDispatchError::Unavailable);
        }
        result.map_err(|error| CapabilityDispatchError::CodedExecution {
            code: json!(error).as_str().unwrap_or("storage").into(),
            message: "worktree request refused".into(),
            retryable: false,
        })
    }
}

pub(crate) async fn invoke_rpc(command: WorktreeCommand) -> Result<Value, WorktreeError> {
    let principal =
        caller_identity::current_session_control_user().ok_or(WorktreeError::Forbidden)?;
    let context = CapabilityCallContext::from_trusted_parts(
        OwnerRef::Runtime,
        Some(principal),
        None,
        None,
        caller_identity::current_caller_conn_id(),
        uuid::Uuid::new_v4().to_string(),
    );
    invoke(command, context, CapabilityInvocationOrigin::GatewayDomain).await
}

pub(crate) async fn invoke_tool(command: WorktreeCommand) -> Result<Value, WorktreeError> {
    let context = CapabilityCallContext::for_current_turn(uuid::Uuid::new_v4().to_string());
    if context.session_key().is_none() || matches!(command, WorktreeCommand::PreviewViewer(_)) {
        return Err(WorktreeError::Forbidden);
    }
    invoke(
        command,
        context,
        CapabilityInvocationOrigin::CanonicalIngress,
    )
    .await
}

async fn invoke(
    command: WorktreeCommand,
    context: CapabilityCallContext,
    origin: CapabilityInvocationOrigin,
) -> Result<Value, WorktreeError> {
    let facade = projection_host().ok_or(WorktreeError::Storage)?.facade();
    let lease = facade
        .resolve_special_for_call(
            &Reference {
                id: id(),
                visibility: VisibilityScope::default(),
            },
            &context,
        )
        .map_err(|_| WorktreeError::Forbidden)?;
    facade
        .invoke_special(
            &lease,
            json!(command),
            CapabilityHandlerCall::new(context, Vec::new()),
            origin,
            ResourceUse::Existing,
            CancellationToken::new(),
        )
        .await
        .map_err(|error| match error {
            CapabilityInvocationError::Handler(CapabilityDispatchError::CodedExecution {
                code,
                ..
            }) => serde_json::from_value(Value::String(code)).unwrap_or(WorktreeError::Storage),
            CapabilityInvocationError::Handler(CapabilityDispatchError::InvalidInput(_)) => {
                WorktreeError::InvalidRequest
            }
            CapabilityInvocationError::Policy(_) | CapabilityInvocationError::Resolve(_) => {
                WorktreeError::Forbidden
            }
            _ => WorktreeError::Storage,
        })
}
