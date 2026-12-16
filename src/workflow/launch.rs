//! One launch path for tools and ordered loop watches.
use super::{
    admission::{self, LaunchPlan, UserTurn},
    compile, ClarifyContext, WorkflowManifest,
};
use crate::error::{AlephError, Result};
use crate::tasks::coordination::{CompiledLaunch, CoordTask, CoordTaskStore, MaterializedWorkflow};
use crate::tools::turn_context::current_user_turn;
use std::sync::Arc;

pub(crate) struct LaunchContext {
    pub archive: (String, bool),
    pub agents: Arc<crate::agents::AgentRegistry>,
    pub project: Option<std::path::PathBuf>,
    pub provider: Arc<dyn crate::providers::AiProvider>,
    pub sessions: Arc<dyn crate::gateway::session_store::SessionStore>,
    pub subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
    pub channels: crate::tasks::shared::targets::ChannelRegistryCell,
}

fn unavailable() -> AlephError {
    AlephError::invalid_input("Workflow launch requires explicit user intent in an authorized live session with Subagents enabled")
}

pub(crate) fn archive_partition(
    agent: &str,
    scope: &str,
    project_scoped: bool,
    workspace: Option<&std::path::Path>,
    selected: Option<&std::path::Path>,
) -> Option<String> {
    let scope = crate::scope::ScopeId::parse(scope)?;
    Some(crate::memory::project_scope::write_id(
        agent,
        Some(&scope),
        project_scoped,
        workspace,
        selected,
    ))
}

#[cfg(test)]
#[test]
fn command_archive_uses_authenticated_scope_without_ambient_context() {
    use crate::scope::ScopeId;
    let personal = ScopeId::Personal("owner".into()).render();
    let root = std::path::Path::new("/workspace");
    let base = archive_partition("agent", &personal, false, None, None).unwrap();
    assert_eq!(
        base,
        crate::memory::project_scope::scoped_agent_id("agent", "owner")
    );
    let project = archive_partition("agent", &personal, false, None, Some(root)).unwrap();
    assert_ne!(project, base);
    assert_ne!(project, "agent");
    assert!(archive_partition("agent", "invalid", false, None, None).is_none());
}

#[test]
fn launch_rechecks_access_and_incarnation_after_model_decisions() {
    let mut session = crate::gateway::session_store::types::SessionMetadata {
        owner_user_id: Some("alice".into()),
        created_at: 42,
        ..Default::default()
    };
    let check = |s: &crate::gateway::session_store::types::SessionMetadata| {
        verify_origin(s, "alice", "personal:alice", Some(42))
    };
    assert_eq!(check(&session).unwrap(), 42);
    session.owner_user_id = Some("bob".into());
    assert!(check(&session).is_err());
    session.owner_user_id = Some("alice".into());
    session.created_at += 1;
    assert!(check(&session).is_err());
    session.created_at = 42;
    session.scope_id = Some("personal:bob".into());
    assert!(check(&session).is_err());
}

#[test]
fn notification_requires_a_real_matching_session_route() {
    use crate::gateway::session_store::types::{SessionMetadata, ORIGIN_CONVERSATION_KEY};
    let mut session = SessionMetadata {
        key: "root".into(),
        ..Default::default()
    };
    assert!(!verified_route(&session, "telegram", "123"));
    let mut identity = crate::gateway::session_manager::SessionIdentityMeta::owner("telegram");
    identity
        .custom
        .insert(ORIGIN_CONVERSATION_KEY.into(), serde_json::json!("123"));
    session.identity_meta = Some(identity);
    assert!(verified_route(&session, "telegram", "123"));
    assert!(!verified_route(&session, "other", "123"));
    assert!(!verified_route(&session, "telegram", "456"));
    session.key = "123".into();
    assert!(!verified_route(&session, "telegram", "123"));
}

/// Panel requests may supply a channel name and use the session key as a
/// synthetic conversation. Neither confers authority to send outside Core.
pub(super) fn verified_route(
    session: &crate::gateway::session_store::types::SessionMetadata,
    channel: &str,
    conversation: &str,
) -> bool {
    conversation != session.key
        && !conversation.trim().is_empty()
        && session.origin_channel().as_deref() == Some(channel)
        && session.origin_conversation().as_deref() == Some(conversation)
}

fn verify_origin(
    session: &crate::gateway::session_store::types::SessionMetadata,
    principal: &str,
    expected_scope: &str,
    expected_created: Option<i64>,
) -> Result<i64> {
    let scope = session
        .scope_id
        .clone()
        .unwrap_or_else(|| crate::scope::ScopeId::Personal(principal.to_owned()).render());
    if scope != expected_scope
        || expected_created.is_some_and(|created| created != session.created_at)
        || !crate::gateway::visibility::session_visible_to(session, principal)
    {
        return Err(unavailable());
    }
    Ok(session.created_at)
}

impl LaunchContext {
    async fn verified_session(
        &self,
        turn: &UserTurn,
        expected: Option<i64>,
    ) -> Result<crate::gateway::session_store::types::SessionMetadata> {
        let key = crate::routing::session_key::SessionKey::from_key_string(turn.root())
            .ok_or_else(unavailable)?;
        let session = self
            .sessions
            .get_metadata(&key)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        verify_origin(&session, turn.principal(), turn.scope(), expected)?;
        Ok(session)
    }

    async fn preflight(
        &self,
        turn: &UserTurn,
        plan: &LaunchPlan,
        clarification: Option<&ClarifyContext>,
    ) -> Result<()> {
        self.subagents
            .ensure_enabled()
            .await
            .map_err(|_| unavailable())?;
        if let Some(reason) =
            crate::gateway::goal_budget::tree_budget_refusal(&self.sessions, turn.root()).await
        {
            return Err(AlephError::invalid_input(reason));
        }
        for step in &plan.definition.steps {
            if step.kind.is_agent()
                && self
                    .agents
                    .resolve_spawnable(&step.agent, self.project.as_deref())
                    .is_none()
            {
                return Err(AlephError::invalid_input(format!(
                    "Step '{}' requires an available subagent '{}'",
                    step.id, step.agent
                )));
            }
            if step.is_clarify() {
                let missing =
                    || AlephError::invalid_input("A clarify step requires an interactive channel");
                let route = clarification.ok_or_else(missing)?;
                self.channels
                    .get()
                    .ok_or_else(missing)?
                    .get(&crate::gateway::channel::ChannelId::new(&route.channel_id))
                    .await
                    .ok_or_else(missing)?;
            }
        }
        Ok(())
    }
}

async fn existing(
    store: &dyn CoordTaskStore,
    plan: &LaunchPlan,
    turn: &Arc<UserTurn>,
    created: i64,
) -> Result<Option<MaterializedWorkflow>> {
    let saved = store
        .replay_launch(
            turn.root(),
            turn.principal(),
            turn.scope(),
            turn.message_id(),
            created,
            &plan.digest()?,
        )
        .await?;
    if !current_user_turn().is_some_and(|live| Arc::ptr_eq(&live, turn)) {
        return Err(unavailable());
    }
    Ok(saved)
}

pub(crate) async fn replay_ordered(
    store: &dyn CoordTaskStore,
    plan: &LaunchPlan,
) -> Result<Option<MaterializedWorkflow>> {
    let turn = current_user_turn().ok_or_else(unavailable)?;
    let ctx = turn.launch_context.get().ok_or_else(unavailable)?;
    existing(
        store,
        plan,
        &turn,
        ctx.verified_session(&turn, None).await?.created_at,
    )
    .await
}

pub(crate) async fn owned_tasks(
    store: &dyn CoordTaskStore,
    root: &str,
    run: &str,
) -> Result<Vec<CoordTask>> {
    if let Some(turn) = current_user_turn() {
        if turn.root() != root {
            return Err(unavailable());
        }
        return store
            .launch_tasks(root, turn.principal(), turn.scope(), run)
            .await;
    }
    store.observe_launch(root, run).await
}

pub(crate) async fn launch<F, Fut>(
    manifest: WorkflowManifest,
    plan: LaunchPlan,
    clarification: Option<ClarifyContext>,
    store: &dyn CoordTaskStore,
    plan_strategy: F,
) -> Result<MaterializedWorkflow>
where
    F: FnOnce(super::WorkflowDef, String) -> Fut,
    Fut: std::future::Future<Output = Option<crate::strategy::Strategy>>,
{
    let turn = current_user_turn().ok_or_else(unavailable)?;
    let ctx = turn.launch_context.get().ok_or_else(unavailable)?;
    let session_created_at = ctx.verified_session(&turn, None).await?.created_at;
    if let Some(saved) = existing(store, &plan, &turn, session_created_at).await? {
        return Ok(saved);
    }
    if turn.replay_only() {
        return Err(unavailable());
    }
    let grant = admission::admit(&turn, &plan, Some(ctx.provider.as_ref())).await?;
    let plan = grant.plan();
    let routing = crate::tools::turn_context::current_turn_context().ok_or_else(unavailable)?;
    ctx.preflight(grant.turn(), plan, clarification.as_ref())
        .await?;
    let snapshot = serde_json::json!({
        "manifest":manifest,"input":plan.inputs.input,"args":plan.inputs.args,
        "ordered":plan.ordered,"digest":grant.digest(),"reason":grant.reason(),
        "caller_role":routing.caller_role, "channel_tool_permissions":routing.channel_tool_permissions,
        "workspace":ctx.project, "inherited_mode":crate::tools::turn_context::current_session_mode(),
        "session_created_at":session_created_at,
    });
    let mut graph = CompiledLaunch::new(
        turn.root(),
        turn.principal(),
        turn.scope(),
        turn.message_id(),
        &plan.revision,
        (&ctx.archive.0, ctx.archive.1),
        snapshot,
    )?;
    let strategy = plan_strategy(plan.definition.clone(), plan.inputs.input.clone()).await;
    compile::lower_session(
        &mut graph,
        &manifest,
        &plan.inputs,
        plan.ordered,
        clarification.as_ref(),
        strategy.as_ref(),
    )?;
    let session = ctx
        .verified_session(&turn, Some(session_created_at))
        .await?;
    if !plan.ordered
        && routing.session_key.to_key_string() == turn.root()
        && verified_route(&session, &routing.channel_id, &routing.conversation_id)
    {
        graph.snapshot["notification_origin"] =
            serde_json::json!([routing.channel_id, routing.conversation_id]);
    }
    if !current_user_turn().is_some_and(|live| Arc::ptr_eq(&live, &turn)) {
        return Err(unavailable());
    }
    store.commit_launch(&graph).await
}
