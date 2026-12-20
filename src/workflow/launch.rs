//! Parent identity is tied to the original journal entry, never a tool argument.
use super::{WorkflowDef, WorkflowManifest};
use crate::clarification::{
    ClarificationDeps, ClarificationManager, ClarificationOption, ClarificationRequest,
};
use crate::error::{AlephError, Result};
use crate::gateway::{
    channel_registry::ChannelRegistry,
    execution_engine::{is_human_turn, RunRequest, AUTHOR_USER_KEY},
    visibility,
};
use crate::scope::authority::{FireAuthority, FireSubject};
use crate::session::events::{SessionEvent, SessionEventRecord};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::{
    launch::{digest, parse_run_command, RunCommand},
    run::{LaunchAction, RunKind, RunOrigin, RunReceipt, RunSpec, RunTarget},
    CoordTaskStore,
};
use crate::teams::TeamStore;
use crate::tools::turn_context::{current_turn_context, TurnContext};
use serde_json::{json, Value};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub(crate) fn resolve_definition(
    manifest: &WorkflowManifest,
    command: &RunCommand,
    has_team_store: bool,
) -> Result<WorkflowDef> {
    let RunCommand::Workflow {
        name,
        team,
        args,
        role_mapping,
        ..
    } = command
    else {
        return Err(denied());
    };
    let team_id = team.as_deref().unwrap_or_default();
    let mut def = manifest.to_def();
    match def.binding {
        super::def::WorkflowBinding::Members if !role_mapping.is_empty() => {
            return Err(AlephError::invalid_input(
                "role_mapping requires a roles workflow",
            ));
        }
        super::def::WorkflowBinding::Roles => {
            if team_id.trim().is_empty() && !role_mapping.is_empty() {
                return Err(AlephError::invalid_input(
                    "role_mapping requires an explicit team",
                ));
            }
            if !team_id.trim().is_empty() && !has_team_store {
                return Err(AlephError::invalid_input(
                    "roles workflow requires a team roster",
                ));
            }
            for step in def.steps.iter_mut().filter(|step| step.kind.is_agent()) {
                if let Some(member) = role_mapping.get(&step.agent) {
                    step.agent.clone_from(member);
                }
            }
        }
        super::def::WorkflowBinding::Members => {}
    }
    // Fail closed on a missing named arg (P7). An unsupplied
    // `{{region}}` renders as the literal `{{region}}`, which the
    // step's agent then reads as part of its instruction — a run
    // that looks launched, produces output, and answers a question
    // nobody asked. The names come off the prompts, so this cannot
    // demand a var no step uses.
    let missing = def.missing_vars(args);
    if !missing.is_empty() {
        return Err(AlephError::invalid_input(format!(
            "workflow '{name}' needs run args [{}] that were not supplied — its step \
                         prompts reference {{{{{}}}}}. Pass them in `args` (see `vars` in \
                         action='describe').",
            missing.join(", "),
            missing.join("}}, {{"),
        )));
    }
    Ok(def)
}

pub(crate) fn launch_uses_legacy_authority(subject: FireSubject<'_>) -> Result<bool> {
    match crate::scope::authority::resolve(&subject) {
        FireAuthority::Granted(g) if g.role_ceiling.is_none() => Ok(false),
        FireAuthority::Legacy => Ok(true),
        _ => Err(denied()),
    }
}

fn denied() -> AlephError {
    AlephError::invalid_input("A verified original human turn with current team access is required. Use /workflow run <name> --team <id> [--input <text>]")
}

tokio::task_local! {static CHANNEL: Option<ClarificationDeps>;}
pub(crate) async fn with_channel<T>(
    manager: Option<&Arc<ClarificationManager>>,
    channels: Option<&Arc<ChannelRegistry>>,
    call: impl std::future::Future<Output = T>,
) -> T {
    CHANNEL
        .scope(
            manager
                .zip(channels)
                .map(|(m, c)| ClarificationDeps::new(m.clone(), c.clone())),
            call,
        )
        .await
}
#[derive(Clone)]
pub(crate) struct ParentTurn {
    pub(crate) registry: Option<Arc<crate::agents::AgentRegistry>>,
    model: Value,
    workspace: Value,
    pub(crate) sessions: Option<std::sync::Arc<dyn crate::gateway::session_store::SessionStore>>,
    session: String,
    run_id: String,
    text: std::sync::Arc<str>,
    principal: String,
    room: Option<RoomTurn>,
    room_author: Option<String>,
    slash: bool,
    cancel: CancellationToken,
    service: Option<crate::sync_primitives::Arc<dyn crate::session::service::SessionService>>,
    #[cfg(test)]
    events: Option<Vec<SessionEventRecord>>,
}

tokio::task_local! {
    pub(crate) static PARENT: Option<ParentTurn>;
}

impl ParentTurn {
    async fn swarm_spec(
        &self,
        teams: Option<&dyn TeamStore>,
        command: &RunCommand,
    ) -> Result<RunSpec> {
        let RunCommand::Swarm { goal, team } = command else {
            return Err(denied());
        };
        let (origin, proof) = self.verify(teams, team.as_deref(), command, false).await?;
        Self::swarm_binding(Some(self), teams, team, goal, origin, proof).await
    }
    async fn swarm_binding(
        parent: Option<&Self>,
        teams: Option<&dyn TeamStore>,
        team: &Option<String>,
        goal: &str,
        origin: RunOrigin,
        proof: LaunchProof,
    ) -> Result<RunSpec> {
        let mut snapshot = json!({"launch_version":1,"goal":goal,"access":proof.access,"budget":crate::swarm::Budget::default(),"direct":proof.direct});
        let target = if let Some(team_id) = team {
            let store = teams.ok_or_else(denied)?;
            let team = store.get_team(team_id).await?.ok_or_else(denied)?;
            let mut roster = store.get_members(team_id).await?;
            roster.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
            if proof.access["roster"] != digest(json!([team, roster]))
                || team.leader_id.trim().is_empty()
            {
                return Err(denied());
            }
            snapshot["coordinator"] = json!(team.leader_id);
            let members = roster
                .into_iter()
                .map(|m| (m.agent_id, m.role))
                .collect::<std::collections::BTreeMap<_, _>>();
            if members.is_empty() {
                return Err(denied());
            }
            RunTarget::Team {
                team_id: team_id.clone(),
                members,
            }
        } else {
            let parent = parent.ok_or_else(denied)?;
            let agent = current_turn_context()
                .ok_or_else(denied)?
                .session_key
                .agent_id()
                .to_string();
            let roles = parent
                .registry
                .as_ref()
                .ok_or_else(denied)?
                .spawnable_roles(parent.workspace["path"].as_str().map(std::path::Path::new))
                .into_iter()
                .map(|r| (r.id.clone(), crate::agents::RolePin::new(&r)))
                .collect::<std::collections::BTreeMap<_, _>>();
            if roles.is_empty() {
                return Err(denied());
            }
            snapshot["roles"] = json!(roles);
            snapshot["workspace"] = parent.workspace.clone();
            snapshot["coordinator"] = json!(agent);
            snapshot["model"] = if parent.model.is_null() {
                crate::providers::session_model_handle::get_session_model(&parent.session)
                    .map(|p| json!({"provider":p.provider,"model":p.model}))
                    .unwrap_or_default()
            } else {
                parent.model.clone()
            };
            RunTarget::Personal {
                parent_agent: agent,
            }
        };
        let authorization_digest = digest(json!([
            "swarm.launch.v1",
            proof.message,
            origin,
            target,
            snapshot
        ]));
        Ok(RunSpec {
            kind: RunKind::Swarm,
            target,
            origin,
            request_id: proof.message.to_string(),
            authorization_digest,
            snapshot,
            parent_run: None,
            parent_step: None,
        })
    }
}
pub(crate) async fn control_swarm(
    tasks: &dyn CoordTaskStore,
    teams: Option<&dyn TeamStore>,
    args: Value,
) -> Result<Value> {
    let parent = PARENT
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .filter(|p| p.slash)
        .ok_or_else(denied)?;
    let command = parse_run_command(&parent.text)?.ok_or_else(denied)?;
    if command.arguments()? != args {
        return Err(denied());
    }
    let RunCommand::Control { id, team, action } = &command else {
        return Err(denied());
    };
    let (origin, proof) = parent
        .verify(teams, team.as_deref(), &command, false)
        .await?;
    tasks
        .control_swarm(&crate::tasks::coordination::child_run::VerifiedControl {
            origin,
            access: proof.access,
            request: proof.message.to_string(),
            id: id.clone(),
            action: action.clone(),
        })
        .await
}
pub(crate) async fn launch_swarm(
    tasks: &dyn CoordTaskStore,
    teams: Option<&dyn TeamStore>,
    command: RunCommand,
) -> Result<RunReceipt> {
    let parent = PARENT
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(denied)?;
    let _team_lease = if matches!(command, RunCommand::Swarm { team: Some(_), .. }) {
        tasks.admit_template().await?
    } else {
        None
    };
    let spec = parent.swarm_spec(teams, &command).await?;
    if let Some(receipt) = tasks.record_launch(&spec, LaunchAction::Prepare).await? {
        return Ok(receipt);
    }
    if !parent.slash {
        let deps = CHANNEL
            .try_with(Clone::clone)
            .ok()
            .flatten()
            .ok_or_else(denied)?;
        if !current_turn_context().is_some_and(|t| t.is_channel_routable()) {
            return Err(denied());
        }
        let scope = match &spec.target {
            RunTarget::Personal { .. } => format!(
                "当前会话的临时子代理，可选角色 {}",
                spec.snapshot["roles"]
                    .as_object()
                    .ok_or_else(denied)?
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join("、")
            ),
            RunTarget::Team { team_id, members } => format!(
                "与团队 {team_id} 共享，可选成员 {}",
                members.keys().cloned().collect::<Vec<_>>().join("、")
            ),
        };
        let preview = format!(
            "启动 Swarm？目标 {}。{}。{}。协调者可按证据调整分工，全部交付并通过所需审核后汇总到原会话。",
            spec.snapshot["goal"], scope, crate::swarm::help()
        );
        let question = ClarificationRequest::select(
            &preview,
            vec![
                ClarificationOption::new("launch", "确认启动"),
                ClarificationOption::new("decline", "拒绝"),
            ],
        );
        let answer = crate::clarification::ask::ask_author(&deps, &spec.origin.user, question)
            .await
            .map_err(|_| denied())?;
        if !matches!(answer.result.answers.as_slice(),[a] if a.selected_indices==[0] && a.value=="launch")
            || parent.swarm_spec(teams, &command).await? != spec
        {
            tasks.record_launch(&spec, LaunchAction::Decline).await?;
            return Err(denied());
        }
    }
    if parent.cancel.is_cancelled() {
        return Err(denied());
    }
    tasks.commit_run(&spec, vec![]).await
}

impl ParentTurn {
    pub(crate) fn from_request(
        request: &RunRequest,
        run_id: &str,
        slash: bool,
        cancel: CancellationToken,
        sessions: std::sync::Arc<dyn crate::gateway::session_store::SessionStore>,
        service: crate::sync_primitives::Arc<dyn crate::session::service::SessionService>,
        registry: Option<Arc<crate::agents::AgentRegistry>>,
    ) -> Option<Self> {
        let room=request.metadata.get("team_room_origin").and_then(|v|serde_json::from_str::<RoomTurn>(v).ok()).filter(|room|matches!(&request.session_key,crate::routing::session_key::SessionKey::Task{task_type,task_id,..} if crate::teams::room_session::is_chat_type(task_type) && task_id==&room.team));
        if (!is_human_turn(request) && room.is_none()) || request.run_id != run_id {
            return None;
        }
        let principal = request
            .metadata
            .get(AUTHOR_USER_KEY)
            .or_else(|| request.metadata.get(crate::scope::OWNER_META_KEY))
            .filter(|p| !p.is_empty())?
            .clone();
        Some(Self {
            registry,
            model: json!(request.model_override),
            workspace: json!({
                "path":request.workspace_path(),
                "directory":request.metadata.get(crate::projects::DIRECTORY_KEY),
                "allowed_tools":request.metadata.get(crate::gateway::execution_engine::slash_skill_scope::SLASH_SKILL_ALLOWED_TOOLS_KEY),
                "evidence":request.workspace_override.as_ref().map(|w| w.workspace_evidence()),
                "unsupported":request.telecom_public.is_some() || request.workspace_override.as_ref().is_some_and(|w| w.is_owned_worktree()),
            }),
            session: request.session_key.to_key_string(),
            run_id: run_id.into(),
            text: request.input.as_str().into(),
            principal,
            room,
            room_author: crate::scope::room_author_from_metadata(&request.metadata),
            slash,
            cancel,
            service: Some(service),
            sessions: Some(sessions),
            #[cfg(test)]
            events: None,
        })
    }

    async fn history(&self, turn: &TurnContext) -> Result<Vec<SessionEventRecord>> {
        #[cfg(test)]
        if let Some(events) = &self.events {
            return Ok(events.clone());
        }
        let service = self.service.as_ref().ok_or_else(denied)?;
        let id = &turn.session_key;
        {
            let head = service
                .attach(id.clone())
                .await
                .map_err(|_| denied())?
                .head_seq;
            let from = head.saturating_sub(15);
            // Keep the upper bound open to see arrivals after the head read.
            let tail = service
                .get_events(id, Some(from), None)
                .await
                .map_err(|_| denied())?;
            if from == 0 || self.current_message(&tail).is_some() {
                return Ok(tail);
            }
        }
        // Long turns can push the original message out of the tail.
        service
            .get_events(id, None, None)
            .await
            .map_err(|_| denied())
    }

    fn current_message(&self, history: &[SessionEventRecord]) -> Option<(usize, Uuid)> {
        let (index, current) = history
            .iter()
            .enumerate()
            .rev()
            .find_map(|(index, r)| match &r.event {
                SessionEvent::RunStarted {
                    run_id,
                    envelope: Some(e),
                    ..
                } if run_id == &self.run_id => Some((index, e.human_turn_id?)),
                _ => None,
            })?;
        let message = human_message(&history[..index], current, self.room_author.as_deref())?;
        (message == self.text.as_ref()).then_some((index, current))
    }
}
fn human_message<'a>(
    events: &'a [SessionEventRecord],
    turn_id: Uuid,
    author: Option<&str>,
) -> Option<&'a str> {
    events.iter().find_map(|r| match &r.event {
        SessionEvent::UserMessage {
            turn_id: id,
            synthetic: false,
            author_user_id,
            content,
            ..
        } if *id == turn_id && author_user_id.as_deref() == author => Some(content.text.as_str()),
        _ => None,
    })
}

#[derive(Clone)]
struct LaunchProof {
    message: Uuid,
    direct: bool,
    access: Value,
}

/// A slash grant covers only the workflow selection in the original loop operation.
pub(crate) fn check_loop_selection(
    team: &str,
    selection: &aleph_protocol::loop_wakeups::WorkflowSelection,
) -> Result<()> {
    use aleph_protocol::loop_wakeups::{LoopOperation, LoopTrigger};
    let parent = PARENT
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(denied)?;
    if parent.slash {
        let (_, args) = parent
            .text
            .trim()
            .split_once(char::is_whitespace)
            .ok_or_else(denied)?;
        let operation: LoopOperation = serde_json::from_str(args).map_err(|_| denied())?;
        if !matches!(operation.trigger,Some(LoopTrigger::Workflow{team_id,selection:ref submitted}) if team_id.as_deref().unwrap_or_default()==team && submitted==selection)
        {
            return Err(denied());
        }
    }
    Ok(())
}

impl ParentTurn {
    async fn verify(
        &self,
        teams: Option<&dyn TeamStore>,
        team_id: Option<&str>,
        request: &RunCommand,
        ordered: bool,
    ) -> Result<(RunOrigin, LaunchProof)> {
        let turn = current_turn_context().ok_or_else(denied)?;
        if turn.unattended
            || turn.side_question
            || self.cancel.is_cancelled()
            || turn.session_key.to_key_string() != self.session
            || turn.run_id != self.run_id
            || visibility::ambient_principal().is_some_and(|user| user != self.principal)
        {
            return Err(denied());
        }
        let events = self.history(&turn).await?;
        let (index, message) = self.current_message(&events).ok_or_else(denied)?;
        if events[index + 1..].iter().any(|e| {
            matches!(
                e.event,
                SessionEvent::UserMessage { .. }
                    | SessionEvent::RunStarted { .. }
                    | SessionEvent::RunFinished { .. }
            )
        }) {
            return Err(denied());
        }
        if self.slash {
            if ordered {
                if self.text.split_whitespace().next() != Some("/loop") {
                    return Err(denied());
                }
            } else if parse_run_command(&self.text)?.as_ref() != Some(request) {
                return Err(denied());
            }
        }
        let row = self
            .sessions
            .as_ref()
            .ok_or_else(denied)?
            .get_metadata(&turn.session_key)
            .await
            .map_err(|_| denied())?
            .ok_or_else(denied)?;
        if !visibility::session_visible_to(&row, &self.principal) {
            return Err(denied());
        }
        let legacy = launch_uses_legacy_authority(FireSubject {
            owner: row.owner_user_id.as_deref(),
            author: Some(&self.principal),
            carried_role: turn.caller_role.as_deref(),
            ..Default::default()
        })?;
        let project = row.scope_id.clone().filter(|s| {
            matches!(
                crate::scope::ScopeId::parse(s),
                Some(crate::scope::ScopeId::Project(_))
            )
        });
        let roster = if let Some(team_id) = team_id {
            let teams = teams.ok_or_else(denied)?;
            let team = teams
                .get_team(team_id)
                .await?
                .filter(|t| t.status == crate::teams::TeamStatus::Active)
                .ok_or_else(denied)?;
            if !visibility::owner_and_scope_visible_to(
                team.owner_user_id.as_deref(),
                team.scope_id.as_deref(),
                &self.principal,
            ) || project.is_some() && project != team.scope_id
            {
                return Err(denied());
            }
            let mut members = teams.get_members(team_id).await?;
            members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
            if let RunCommand::Workflow { team, .. } = request {
                if team.as_deref() != Some(team_id) {
                    return Err(denied());
                }
            }
            Some(digest(json!([team, members])))
        } else {
            if ordered || self.room_author.is_some() || self.workspace["unsupported"] == true {
                return Err(denied());
            }
            None
        };
        let directory = row.identity_meta.as_ref().map(|meta| {
            digest(json!([
                meta.custom.get(crate::projects::DIRECTORY_KEY),
                meta.custom.get("project_root"),
            ]))
        });
        let access = json!({
            "directory":directory,
            "legacy":legacy,
            "owner":row.owner_user_id,
            "scope":row.scope_id,
            "role":turn.caller_role,
            "permissions":turn.channel_tool_permissions,
            "roster":roster,
        });
        let origin = RunOrigin {
            user: self.principal.clone(),
            session: self.session.clone(),
            project: if team_id.is_none() {
                project.and_then(|scope| match crate::scope::ScopeId::parse(&scope) {
                    Some(crate::scope::ScopeId::Project(id)) => Some(id),
                    _ => None,
                })
            } else {
                project
            },
            reply_to: Some(
                json!({"channel_id":turn.channel_id,"conversation_id":turn.conversation_id,"session_key":self.session}),
            ),
        };
        let message = crate::tools::turn_context::current_user_turn()
            .filter(|turn| {
                turn.root() == origin.session
                    && turn.principal() == origin.user
                    && turn.matches_text(&self.text)
            })
            .and_then(|turn| Uuid::parse_str(turn.message_id().split('.').next()?).ok())
            .unwrap_or(message);
        Ok((
            origin,
            LaunchProof {
                message,
                direct: self.slash,
                access,
            },
        ))
    }
}

pub(crate) struct LaunchService<'a> {
    store: &'a dyn CoordTaskStore,
    teams: Option<&'a dyn TeamStore>,
    manifest: &'a WorkflowManifest,
    definition: &'a WorkflowDef,
    ordered: bool,
    registered: bool,
    pub(crate) planner: Option<&'a Arc<dyn crate::providers::AiProvider>>,
    pending: std::sync::OnceLock<PendingLaunch>,
}

pub(crate) enum LaunchDecision {
    Pending(String),
    Started(RunReceipt),
    Declined(String),
    // Ordered loops persist this authorization until the first eligible tick.
    Scheduled(RunSpec),
}
struct PendingLaunch {
    command: RunCommand,
    spec: RunSpec,
    expires: tokio::time::Instant,
    strategy: tokio::sync::OnceCell<Option<crate::strategy::Strategy>>,
}

pub(crate) fn manifest_revision(manifest: &WorkflowManifest) -> Result<String> {
    use sha2::{Digest, Sha256};
    Ok(hex::encode(Sha256::digest(
        serde_json::to_vec(manifest).map_err(|_| denied())?,
    )))
}

impl<'a> LaunchService<'a> {
    pub(crate) fn new(
        store: &'a dyn CoordTaskStore,
        teams: Option<&'a dyn TeamStore>,
        manifest: &'a WorkflowManifest,
        definition: &'a WorkflowDef,
    ) -> Self {
        Self {
            store,
            teams,
            manifest,
            definition,
            ordered: false,
            registered: true,
            planner: None,
            pending: Default::default(),
        }
    }
    pub(crate) fn inline_plan(mut self) -> Result<Self> {
        // A named slash command cannot authorize an inline replacement.
        if self.parent()?.slash {
            return Err(denied());
        }
        self.registered = false;
        Ok(self)
    }
    #[cfg(test)]
    pub(crate) fn unregistered(mut self) -> Self {
        self.registered = false;
        self
    }
    pub(crate) fn ordered(mut self, registered: bool) -> Self {
        self.ordered = true;
        self.registered = registered;
        self
    }
    fn specification(
        &self,
        origin: &RunOrigin,
        request: &RunCommand,
        proof: &LaunchProof,
    ) -> Result<RunSpec> {
        let RunCommand::Workflow {
            team, role_mapping, ..
        } = request
        else {
            return Err(denied());
        };
        let mut roles = std::collections::BTreeMap::new();
        let mut workspace = Value::Null;
        let target = if let Some(team_id) = team {
            let members = self
                .definition
                .steps
                .iter()
                .filter(|s| s.kind.is_agent())
                .map(|s| (s.id.clone(), s.agent.clone()))
                .collect();
            RunTarget::Team {
                team_id: team_id.clone(),
                members,
            }
        } else {
            if self.definition.binding != super::def::WorkflowBinding::Roles
                || !role_mapping.is_empty()
                || self.ordered
            {
                return Err(AlephError::invalid_input(
                    "Select a team using /workflow run <name> --team <id>",
                ));
            }
            let parent = self.parent()?;
            workspace = parent.workspace;
            let root = workspace["path"].as_str().map(std::path::Path::new);
            for step in self
                .definition
                .steps
                .iter()
                .filter(|step| step.kind.is_agent())
            {
                let role = parent
                    .registry
                    .as_ref()
                    .and_then(|r| r.resolve_spawnable(&step.agent, root))
                    .ok_or_else(|| {
                        AlephError::invalid_input(format!("Unavailable role {}", step.agent))
                    })?;
                roles.insert(step.id.clone(), crate::agents::RolePin::new(&role));
            }
            RunTarget::Personal {
                parent_agent: current_turn_context()
                    .ok_or_else(denied)?
                    .session_key
                    .agent_id()
                    .to_string(),
            }
        };
        let revision = manifest_revision(self.manifest)?;
        let mut snapshot = json!({
            "launch_version":1,
            "revision":revision,
            "registered":self.registered,
            "request":request.arguments()?,
            "definition":self.definition,
            "ordered":self.ordered,
            "access":proof.access,
            "direct":proof.direct,
            "budget":self.definition.steps.iter().map(|s|json!([s.id,s.timeout_seconds,s.max_retries])).collect::<Vec<_>>(),
        });
        if matches!(target, RunTarget::Personal { .. }) {
            snapshot["roles"] = json!(roles);
            snapshot["workspace"] = workspace;
            if let Some(turn) = crate::tools::turn_context::current_user_turn()
                .filter(|t| t.root() == origin.session && t.principal() == origin.user)
            {
                if let Some(ctx) = turn.launch_context.get() {
                    snapshot["archive"] = json!(ctx.archive);
                }
            }
            if !self.registered && !self.ordered {
                snapshot["inline_manifest"] = json!(self.manifest);
            }
        }
        let authorization_digest = digest(json!([
            "workflow.launch.v1",
            proof.message,
            origin,
            target,
            snapshot
        ]));
        Ok(RunSpec {
            kind: RunKind::Workflow,
            origin: origin.clone(),
            target,
            request_id: proof.message.to_string(),
            authorization_digest,
            snapshot,
            parent_run: None,
            parent_step: None,
        })
    }
    async fn pinned_specification(
        &self,
        origin: &RunOrigin,
        request: &RunCommand,
        proof: &LaunchProof,
    ) -> Result<RunSpec> {
        let mut spec = self.specification(origin, request, proof)?;
        if self
            .definition
            .steps
            .iter()
            .any(|s| matches!(s.kind, super::WorkflowStepKind::Swarm { .. }))
        {
            let RunCommand::Workflow { team, .. } = request else {
                return Err(denied());
            };
            let parent = self.parent().ok();
            let binding = ParentTurn::swarm_binding(
                parent.as_ref(),
                self.teams,
                team,
                "",
                origin.clone(),
                proof.clone(),
            )
            .await?;
            spec.snapshot["swarm_target"] = json!(binding.target);
            spec.snapshot["swarm_binding"] = binding.snapshot;
            spec.authorization_digest = digest(json!([spec.authorization_digest, spec.snapshot]));
        }
        Ok(spec)
    }
    async fn prepare(
        &self,
        origin: &RunOrigin,
        request: RunCommand,
        proof: LaunchProof,
    ) -> Result<LaunchDecision> {
        let spec = self.pinned_specification(origin, &request, &proof).await?;
        if let Some(receipt) = self
            .store
            .record_launch(&spec, LaunchAction::Prepare)
            .await?
        {
            return Ok(LaunchDecision::Started(receipt));
        }
        let request_id = spec.request_id.clone();
        let visibility = if matches!(spec.target, RunTarget::Personal { .. }) {
            "由原会话的临时子代理执行。"
        } else {
            "输入、任务及产出将对团队可见。"
        };
        let preview = format!(
            "启动工作流 {}？{visibility}\n{}\n执行步骤及预算：{}\n结果返回：{}",
            self.definition.name,
            request.arguments()?,
            json!(self.definition.steps),
            origin.session
        );
        self.pending
            .set(PendingLaunch {
                command: request,
                spec,
                expires: tokio::time::Instant::now()
                    + crate::clarification::DEFAULT_CLARIFY_TIMEOUT,
                strategy: Default::default(),
            })
            .map_err(|_| denied())?;
        if proof.direct {
            return self.confirm(origin, &request_id, true).await;
        }
        Ok(LaunchDecision::Pending(preview))
    }

    fn parent(&self) -> Result<ParentTurn> {
        PARENT
            .try_with(Clone::clone)
            .ok()
            .flatten()
            .ok_or_else(denied)
    }

    async fn attest(&self, command: &RunCommand) -> Result<(RunOrigin, LaunchProof)> {
        let RunCommand::Workflow { team, .. } = command else {
            return Err(denied());
        };
        self.parent()?
            .verify(self.teams, team.as_deref(), command, self.ordered)
            .await
    }

    pub(crate) async fn launch(&self, command: RunCommand) -> Result<LaunchDecision> {
        #[cfg(test)]
        if FIXTURE.try_with(|_| ()).is_ok() {
            let origin = RunOrigin {
                user: "tester".into(),
                session: "test".into(),
                project: None,
                reply_to: None,
            };
            let spec = self.specification(
                &origin,
                &command,
                &LaunchProof {
                    message: Uuid::new_v4(),
                    direct: true,
                    access: Value::Null,
                },
            )?;
            self.store
                .record_launch(&spec, LaunchAction::Prepare)
                .await?;
            return self.commit(&command, spec, None).await;
        }
        let _team_lease = if matches!(command, RunCommand::Workflow { team: Some(_), .. }) {
            self.store.admit_template().await?
        } else {
            None
        };
        let (origin, proof) = self.attest(&command).await?;
        let request_id = proof.message.to_string();
        let decision = self.prepare(&origin, command, proof).await?;
        let LaunchDecision::Pending(preview) = decision else {
            return Ok(decision);
        };
        let deps = CHANNEL
            .try_with(Clone::clone)
            .ok()
            .flatten()
            .ok_or_else(denied)?;
        if !current_turn_context().is_some_and(|t| t.is_channel_routable()) {
            return Err(denied());
        }
        let question = ClarificationRequest::select(
            &preview,
            vec![
                ClarificationOption::new("launch", "确认启动"),
                ClarificationOption::new("decline", "拒绝"),
            ],
        );
        let answer=crate::clarification::ask::ask_author(&deps,&origin.user,question).await.map_err(|error| AlephError::invalid_input(format!("{error}. To launch explicitly use /workflow run <name> --team <id> [--input <text>]")))?;
        let accepted = matches!(answer.result.answers.as_slice(),[a] if a.selected_indices==[0] && a.value=="launch");
        self.confirm(&origin, &request_id, accepted).await
    }

    async fn confirm(
        &self,
        origin: &RunOrigin,
        request_id: &str,
        accepted: bool,
    ) -> Result<LaunchDecision> {
        let pending = self.pending.get().ok_or_else(denied)?;
        if pending.spec.request_id != request_id || &pending.spec.origin != origin {
            return Err(denied());
        }
        if !accepted || pending.expires <= tokio::time::Instant::now() {
            self.store
                .record_launch(&pending.spec, LaunchAction::Decline)
                .await?;
            return Ok(LaunchDecision::Declined(
                "Workflow launch declined or expired".into(),
            ));
        }
        let RunCommand::Workflow { name, input, .. } = &pending.command else {
            return Err(denied());
        };
        let strategy = pending
            .strategy
            .get_or_init(|| plan_workflow_strategy(self.planner, self.definition, input))
            .await;
        let (current, proof) = self.attest(&pending.command).await?;
        let fresh = self
            .pinned_specification(&current, &pending.command, &proof)
            .await?;
        if self.parent()?.cancel.is_cancelled()
            || fresh != pending.spec
            || (self.registered && super::store::load(name)? != *self.manifest)
        {
            self.store
                .record_launch(&pending.spec, LaunchAction::Decline)
                .await?;
            return Err(denied());
        }
        if self.ordered {
            if let Some(receipt) = self
                .store
                .record_launch(&fresh, LaunchAction::Schedule)
                .await?
            {
                return Ok(LaunchDecision::Started(receipt));
            }
            return Ok(LaunchDecision::Scheduled(fresh));
        }
        self.commit(&pending.command, fresh, strategy.as_ref())
            .await
    }
    async fn commit(
        &self,
        command: &RunCommand,
        spec: RunSpec,
        strategy: Option<&crate::strategy::Strategy>,
    ) -> Result<LaunchDecision> {
        let RunCommand::Workflow {
            team, input, args, ..
        } = command
        else {
            return Err(denied());
        };
        let inputs = super::RunInputs {
            input: input.clone(),
            args: args.clone(),
        };
        let pins = self.manifest.step_pins();
        let origin_session = spec.origin.session.clone();
        let clarify = current_turn_context()
            .filter(|t| t.is_channel_routable())
            .map(|t| super::ClarifyContext {
                channel_id: t.channel_id,
                conversation_id: t.conversation_id,
                session_key: origin_session.clone(),
            });
        let request_id = spec.request_id.clone();
        let mat = super::compile::materialize_bound(
            self.definition,
            &inputs,
            team.as_deref().unwrap_or_default(),
            self.store,
            clarify.as_ref(),
            Some(&pins),
            strategy,
            Some(&origin_session),
            Some(spec),
        )
        .await?;
        Ok(LaunchDecision::Started(RunReceipt {
            request_id,
            run_id: mat.run_id,
            task_ids: mat.task_ids,
        }))
    }
}

/// Tool-free planner for a workflow run, fail-soft. Returns `None` when no
/// provider is injected or the planner self-gates/errs. The objective is the
/// run input (the user's request for this workflow execution).
pub(crate) async fn plan_workflow_strategy(
    provider: Option<&Arc<dyn crate::providers::AiProvider>>,
    def: &WorkflowDef,
    input: &str,
) -> Option<crate::strategy::Strategy> {
    let provider = provider?;
    let objective = if input.trim().is_empty() {
        format!("Run workflow '{}'", def.name)
    } else {
        input.to_string()
    };
    let ctx = crate::strategy::planner::PlannerContext {
        tool_descriptions: Vec::new(),
        env_summary: crate::strategy::planner::env_summary(),
        lessons: Vec::new(),
    };
    crate::strategy::planner::plan_strategy(provider, &objective, &ctx, None).await
}
#[cfg(test)]
tokio::task_local! {pub(crate) static FIXTURE: ();}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::gateway::router::SessionKey;
    use crate::session::events::{MessageContent, RunEnvelopeSnapshot, SessionEventRecord};
    use crate::tasks::coordination::store::SqliteCoordTaskStore;
    use rusqlite::Connection;
    use serde_json::json;
    pub(crate) fn read_only_workspace(parent: &mut ParentTurn, dir: &std::path::Path) {
        parent.workspace =
            json!({"path":dir,"evidence":crate::session::events::WorkspaceEvidence::Unverified});
    }
    pub(crate) fn pin_model(parent: &mut ParentTurn, provider: &str, model: &str) {
        parent.model = json!({"provider":provider,"model":model});
    }
    pub(crate) fn parent(text: &str, slash: bool) -> (TurnContext, ParentTurn) {
        parent_in_session(text, slash, SessionKey::main("main"))
    }
    pub(crate) fn parent_in_session(
        text: &str,
        slash: bool,
        session_key: SessionKey,
    ) -> (TurnContext, ParentTurn) {
        let turn = TurnContext {
            session_key,
            run_id: Uuid::new_v4().to_string(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let id = Uuid::new_v4();
        let mut envelope = RunEnvelopeSnapshot::from_knobs(None, None, None, None);
        envelope.human_turn_id = Some(id);
        let [start, user] = SessionEvent::user_turn(
            id,
            MessageContent {
                text: text.into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            None,
            1,
        );
        let events = [
            start,
            user,
            SessionEvent::RunStarted {
                workspace_evidence: None,
                run_id: turn.run_id.clone(),
                at: 1,
                project_root: None,
                envelope: Some(envelope),
                telecom_provenance: Default::default(),
            },
        ]
        .into_iter()
        .enumerate()
        .map(|(i, event)| SessionEventRecord {
            seq: i as u64 + 1,
            event,
            created_at_ms: 1,
        })
        .collect();
        let origin = ParentTurn {
            registry: Some(Arc::new(crate::agents::AgentRegistry::with_builtins())),
            model: Value::Null,
            workspace: json!({}),
            session: turn.session_key.to_key_string(),
            run_id: turn.run_id.clone(),
            text: text.into(),
            principal: visibility::owner_or_legacy(None).into(),
            room: None,
            room_author: None,
            slash,
            cancel: CancellationToken::new(),
            service: None,
            events: Some(events),
            sessions: None,
        };
        (turn, origin)
    }
    pub(crate) async fn human_turn<T>(
        text: &str,
        slash: bool,
        invoke: impl std::future::Future<Output = T>,
    ) -> T {
        let (mut turn, parent) = parent(text, slash);
        turn.channel_id = "telegram".into();
        turn.conversation_id = "test".into();
        with_parent_session(turn, parent, invoke).await
    }

    async fn with_parent_session<T>(
        turn: TurnContext,
        mut parent: ParentTurn,
        invoke: impl std::future::Future<Output = T>,
    ) -> T {
        use crate::gateway::session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        };
        let tmp = tempfile::tempdir().unwrap();
        let sessions = std::sync::Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_path_buf(),
                ..Default::default()
            })
            .unwrap(),
        );
        sessions.get_or_create(&turn.session_key).await.unwrap();
        parent.sessions = Some(sessions);
        crate::tools::turn_context::TURN_CONTEXT
            .scope(turn, PARENT.scope(Some(parent), invoke))
            .await
    }

    fn definition() -> WorkflowDef {
        serde_json::from_value(json!({"name":"report","steps":[{"id":"one","agent":"leader","prompt":"summarize {input}"}]})).unwrap()
    }
    fn command(team: &str) -> RunCommand {
        parse_run_command(&format!(
            "/workflow run report --team {team} --input selected"
        ))
        .unwrap()
        .unwrap()
    }
    async fn create_team(store: &dyn TeamStore, name: &str) -> String {
        store
            .create_team(crate::teams::types::NewTeam {
                name: name.into(),
                description: String::new(),
                leader_id: "leader".into(),
            })
            .await
            .unwrap()
            .id
    }
    #[tokio::test]
    async fn swarm_tool_binds_control_to_the_original_command_and_session() {
        use crate::builtin_tools::swarm::launch;
        let tasks = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        tasks.migrate().await.unwrap();
        let receipt = human_turn(
            "/swarm compare",
            true,
            launch(&tasks, None, json!({"goal":"compare"})),
        )
        .await
        .unwrap();
        let command = format!(
            "/swarm --control {} status",
            receipt["run_id"].as_str().unwrap()
        );
        let args = parse_run_command(&command)
            .unwrap()
            .unwrap()
            .arguments()
            .unwrap();
        assert!(
            human_turn(&command, true, launch(&tasks, None, args.clone()))
                .await
                .is_ok()
        );
        let cancel = command.replace(" status", " cancel");
        assert!(
            human_turn(&cancel, true, launch(&tasks, None, args.clone()))
                .await
                .is_err()
        );
        let (turn, origin) = parent_in_session(&command, true, SessionKey::peer("main", "other"));
        let error = with_parent_session(turn, origin, launch(&tasks, None, args))
            .await
            .unwrap_err();
        assert!(
            error.to_string().contains("Only the original requester"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn swarm_tool_checks_team_selection_in_room_and_panel_previews() {
        use crate::builtin_tools::swarm::launch;
        let tasks = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        tasks.migrate().await.unwrap();
        let teams = crate::teams::SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let team = create_team(&teams, "alpha").await;
        let other = create_team(&teams, "beta").await;
        let foreign = crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("u-other")),
            create_team(&teams, "foreign"),
        )
        .await;
        for id in [&team, &other, &foreign] {
            teams
                .add_member(crate::teams::types::NewTeamMember::for_agent(
                    id.clone(),
                    "worker",
                    "writer",
                ))
                .await
                .unwrap();
        }
        let (turn, mut origin) = parent("please compare", false);
        let propose =
            |id: &str| launch(&tasks, Some(&teams), json!({"goal":"compare","team_id":id}));
        with_parent_session(turn, origin.clone(), async {
            assert!(propose(&foreign).await.is_err());
            assert_eq!(propose(&team).await.unwrap()["status"], "pending");
        })
        .await;
        origin.room = Some(RoomTurn {
            team: team.clone(),
            speaker: origin.principal.clone(),
            message: Uuid::new_v4().to_string(),
        });
        PARENT
            .scope(Some(origin), async {
                assert!(propose(&other).await.is_err());
                assert_eq!(propose(&team).await.unwrap()["status"], "pending");
            })
            .await;
        assert!(tasks.next_decision().await.unwrap().is_none());
    }
    #[tokio::test]
    async fn launch_requires_original_human() {
        let (_, mut p) = parent("/workflow run report", true);
        let mut events = p.events.take().unwrap();
        assert!(p.current_message(&events).is_some());
        p.text = "/workflow run other".into();
        assert!(p.current_message(&events).is_none());
        p.text = "/workflow run report".into();
        if let SessionEvent::UserMessage { synthetic, .. } = &mut events[1].event {
            *synthetic = true;
        }
        assert!(p.current_message(&events).is_none());
        use crate::clarification::session::{REPLY_AUTHOR, REQUIRED_AUTHOR};
        let manager = ClarificationManager::new();
        let req = ClarificationRequest::select(
            "launch?",
            vec![
                ClarificationOption::new("launch", "Start"),
                ClarificationOption::new("decline", "Decline"),
            ],
        );
        let (id, rx): (String, _) = REQUIRED_AUTHOR
            .scope(
                "alice".into(),
                manager.register_with_identity(
                    "s",
                    req.clone(),
                    crate::clarification::DEFAULT_CLARIFY_TIMEOUT,
                    "r",
                ),
            )
            .await;
        let reply = || manager.resolve_many_expected("s", &["1"], &id, &req.questions()[0].id);
        assert!(!REPLY_AUTHOR
            .scope(Some("bob".into()), reply())
            .await
            .consumed());
        assert!(!reply().await.consumed());
        assert!(REPLY_AUTHOR
            .scope(Some("alice".into()), reply())
            .await
            .consumed());
        assert_eq!(rx.await.unwrap().answers[0].value, "launch");
    }
    #[tokio::test]
    async fn task14_round1_production_role_overlay_confirms_and_rejects_replacement() {
        let home = tempfile::tempdir().unwrap();
        let dir = home.path().join("data/agents");
        std::fs::create_dir_all(&dir).unwrap();
        let write = |id: &str| {
            std::fs::write(dir.join(format!("{id}.md")),format!("---\nid: {id}\ndescription: limited\nwhen_to_use: test\nallowed_tools: [file_read]\n---\nlimited")).unwrap()
        };
        write("my-reviewer");
        let teams = crate::teams::SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        for changed in [false, true] {
            human_turn("make a plan", false, async {
                let registry = PARENT.with(|p| p.as_ref().unwrap().registry.clone().unwrap());
                registry.register_from_dirs(home.path(), None).unwrap();
                let command = RunCommand::Swarm {
                    goal: "plan".into(),
                    team: None,
                };
                preview_swarm(&db, None, &command).await.unwrap();
                let rows = db
                    .run_records(
                        visibility::owner_or_legacy(None),
                        crate::tasks::coordination::run::RunQuery::Pending,
                    )
                    .await
                    .unwrap();
                let spec = &rows[0].spec;
                assert_eq!(spec.snapshot["roles"]["my-reviewer"]["source"], "user");
                if changed {
                    write("coder");
                }
                let result = confirm_panel(&db, &teams, spec, Some(&registry)).await;
                assert_eq!(result.is_err(), changed, "{result:?}");
            })
            .await;
        }
    }

    #[tokio::test]
    async fn personal_preview_has_one_claim_domain_and_one_archive_dispatch() {
        use crate::tasks::coordination::{run::TaskSelection, ScheduledClaim};
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        let teams = crate::teams::SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        let mut def = definition();
        def.binding = super::super::def::WorkflowBinding::Roles;
        def.steps[0].agent = "coder".into();
        let manifest = WorkflowManifest::from_def(&def);
        let service = LaunchService::new(&db, None, &manifest, &def).unregistered();
        human_turn("please run report",false,async {
            let command=parse_run_command("/workflow run report selected").unwrap().unwrap();
            let (origin,proof)=service.attest(&command).await.unwrap();
            let mut spec=service.pinned_specification(&origin,&command,&proof).await.unwrap();
            spec.snapshot["archive"]=json!(["owner",true]);
            save_preview(&db,&mut spec,&command).await.unwrap();
            assert!(db.list_tasks(Default::default()).await.unwrap().is_empty());
            let registry=service.parent().unwrap().registry.unwrap();
            let receipt=confirm_panel(&db,&teams,&spec,Some(&registry)).await.unwrap();
            let selected=db.select_tasks(Default::default(),TaskSelection::Scheduler).await.unwrap();
            assert_eq!(selected.len(),1);
            let task=&selected[0];
            assert!(crate::tasks::coordination::scheduler::is_dispatcher_managed(task));
            assert!(db.claim_scoped(&task.scope,task,ScheduledClaim::Run).await.unwrap().is_none());
            let (timer,event)=tokio::join!(db.claim_scheduled_task(task,ScheduledClaim::Run),db.claim_scheduled_task(task,ScheduledClaim::Run));
            assert_eq!([timer.unwrap(),event.unwrap()].into_iter().flatten().count(),1);
            let conn=db.connection_handle();
            let conn=conn.lock().await;
            let counts:(i64,i64)=conn.query_row("SELECT count(*),count(d.dispatch) FROM coord_run_steps s JOIN coord_task_runs a USING(task_id) LEFT JOIN workflow_archive_dispatches d ON a.id=d.dispatch AND d.run=s.run_id WHERE s.run_id=?1",[receipt["run_id"].as_str().unwrap()],|row| Ok((row.get(0)?,row.get(1)?))).unwrap();
            assert_eq!(counts,(1,1));
        }).await;
    }

    #[tokio::test]
    async fn personal_preview_rejects_role_replacement_and_cancelled_parent() {
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        let mut def = definition();
        def.binding = super::super::def::WorkflowBinding::Roles;
        def.steps[0].agent = "coder".into();
        let manifest = WorkflowManifest::from_def(&def);
        for cancel in [false, true] {
            let service = LaunchService::new(&db, None, &manifest, &def).unregistered();
            human_turn("please run report",false, async {
                let command = parse_run_command("/workflow run report").unwrap().unwrap();
                let (origin,proof)=service.attest(&command).await.unwrap();
                let request=proof.message.to_string();
                assert!(matches!(service.prepare(&origin,command,proof).await.unwrap(), LaunchDecision::Pending(text) if text.contains("临时子代理")));
                let parent=service.parent().unwrap();
                if cancel {parent.cancel.cancel();} else {
                    let registry=parent.registry.unwrap();
                    registry.register(registry.get("coder").unwrap().with_description("replacement"));
                }
                assert!(service.confirm(&origin,&request,true).await.is_err());
            }).await;
        }
        assert!(db.list_tasks(Default::default()).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn launch_confirm_rechecks_snapshot() {
        use crate::gateway::session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        };
        let tmp = tempfile::tempdir().unwrap();
        let sessions = std::sync::Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_path_buf(),
                ..Default::default()
            })
            .unwrap(),
        );
        let (turn, mut parent) = parent("please run report", false);
        sessions.get_or_create(&turn.session_key).await.unwrap();
        parent.sessions = Some(sessions);
        let teams = crate::teams::SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let a = create_team(&teams, "alpha").await;
        let b = create_team(&teams, "beta").await;
        let db = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        db.migrate().await.unwrap();
        let def = definition();
        let manifest = WorkflowManifest::from_def(&def);
        let make_service = || {
            let mut service = LaunchService::new(&db, Some(&teams), &manifest, &def);
            service.registered = false;
            service
        };
        let service = make_service();
        let verify = async {
            let (origin, proof) = service.attest(&command(&a)).await.unwrap();
            let spec = service
                .specification(&origin, &command(&a), &proof)
                .unwrap();
            assert!(
                matches!(service.prepare(&origin,command(&a),proof.clone()).await.unwrap(),LaunchDecision::Pending(text) if text.contains("selected") && text.contains(&a))
            );
            let conn = db.connection_handle();
            let count = |c: &Connection| {
                c.query_row(
                    "SELECT (SELECT count(*) FROM coord_runs),(SELECT count(*) FROM coord_tasks)",
                    [],
                    |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)),
                )
                .unwrap()
            };
            let (runs_before_confirm, tasks_before_confirm) = count(&*conn.lock().await);
            assert_eq!((runs_before_confirm, tasks_before_confirm), (0, 0));
            let mut forged = origin.clone();
            forged.user = "bob".into();
            assert!(service
                .confirm(&forged, &spec.request_id, true)
                .await
                .is_err());
            forged = origin.clone();
            forged.project = Some("new".into());
            assert!(service
                .confirm(&forged, &spec.request_id, true)
                .await
                .is_err());
            assert!(service.confirm(&origin, "forged", true).await.is_err());
            let mut changed = def.clone();
            changed.steps[0].agent = "other".into();
            let replaced = WorkflowManifest::from_def(&changed);
            let changed_service = LaunchService::new(&db, Some(&teams), &replaced, &changed);
            assert!(changed_service
                .prepare(&origin, command(&a), proof.clone())
                .await
                .is_err());
            let mut changed_proof = proof.clone();
            changed_proof.access["role"] = json!("guest");
            assert!(make_service()
                .prepare(&origin, command(&a), changed_proof)
                .await
                .is_err());
            let start = || async {
                let LaunchDecision::Started(receipt) = service
                    .confirm(&origin, &spec.request_id, true)
                    .await
                    .unwrap()
                else {
                    panic!("expected receipt")
                };
                receipt
            };
            let (first, replay) = tokio::join!(start(), start());
            assert_eq!(first.run_id, replay.run_id);
            assert_eq!(count(&*conn.lock().await), (1, 1));
            assert!(
                matches!(make_service().prepare(&origin,command(&a),proof.clone()).await.unwrap(),LaunchDecision::Started(r) if r.run_id==first.run_id)
            );
            assert!(make_service()
                .prepare(&origin, command(&b), proof.clone())
                .await
                .is_err());
            human_turn("switch to beta", false, async {
                let changed = make_service();
                let (user, grant) = changed.attest(&command(&b)).await.unwrap();
                let id = grant.message.to_string();
                changed.prepare(&user, command(&b), grant).await.unwrap();
                teams
                    .add_member(crate::teams::types::NewTeamMember::for_agent(
                        b.clone(),
                        "other",
                        "writer",
                    ))
                    .await
                    .unwrap();
                assert!(changed.confirm(&user, &id, true).await.is_err());
                assert_eq!(count(&*conn.lock().await), (1, 1));
            })
            .await;
            human_turn("share selected with beta", false, async {
                let selected = make_service();
                let (user, grant) = selected.attest(&command(&b)).await.unwrap();
                assert_eq!(user.user, origin.user);
                let id = grant.message.to_string();
                selected.prepare(&user, command(&b), grant).await.unwrap();
                let LaunchDecision::Started(receipt) =
                    selected.confirm(&user, &id, true).await.unwrap()
                else {
                    panic!("expected a new run")
                };
                assert_ne!(receipt.run_id, first.run_id);
                let old = db.get_task(&first.task_ids[0]).await.unwrap().unwrap();
                let new = db.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
                assert_eq!(old.team_id.as_deref(), Some(a.as_str()));
                assert_eq!(new.team_id.as_deref(), Some(b.as_str()));
                let stored: String = conn
                    .lock()
                    .await
                    .query_row(
                        "SELECT spec FROM coord_runs WHERE run_id=?1",
                        [&receipt.run_id],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(!stored.contains(&first.run_id) && !stored.contains(&a));
                let spec: RunSpec = serde_json::from_str(&stored).unwrap();
                assert_eq!(spec.snapshot["request"]["input"], "selected");
                assert_eq!(count(&*conn.lock().await), (2, 2));
            })
            .await;
            for expire in [false, true] {
                let mut new_proof = proof.clone();
                new_proof.message = Uuid::new_v4();
                let mut next = make_service();
                let new = next
                    .specification(&origin, &command(&b), &new_proof)
                    .unwrap();
                assert_eq!(new.snapshot["request"]["input"], "selected");
                assert!(!new.snapshot.to_string().contains(&a));
                assert!(matches!(
                    next.prepare(&origin, command(&b), new_proof).await.unwrap(),
                    LaunchDecision::Pending(_)
                ));
                if expire {
                    next.pending.get_mut().unwrap().expires = tokio::time::Instant::now();
                }
                assert!(matches!(
                    next.confirm(&origin, &new.request_id, expire)
                        .await
                        .unwrap(),
                    LaunchDecision::Declined(_)
                ));
                assert!(db.record_launch(&new, LaunchAction::Prepare).await.is_err());
            }
        };
        crate::tools::turn_context::TURN_CONTEXT
            .scope(turn, PARENT.scope(Some(parent), verify))
            .await;
    }
    #[tokio::test]
    async fn launch_round1_independent_plans_share_one_receipt() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("tasks.db");
        let db = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
        db.migrate().await.unwrap();
        let other = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
        let teams = crate::teams::SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let team = create_team(&teams, "report").await;
        let def = definition();
        let manifest = WorkflowManifest::from_def(&def);
        let mut first = LaunchService::new(&db, Some(&teams), &manifest, &def);
        let mut second = LaunchService::new(&other, Some(&teams), &manifest, &def);
        first.registered = false;
        second.registered = false;
        human_turn("prepare a report", false, async {
            let (origin, proof) = first.attest(&command(&team)).await.unwrap();
            let request_id = proof.message.to_string();
            for (service, objective) in [(&first, "first plan"), (&second, "second plan")] {
                assert!(matches!(
                    service
                        .prepare(&origin, command(&team), proof.clone())
                        .await
                        .unwrap(),
                    LaunchDecision::Pending(_)
                ));
                service
                    .pending
                    .get()
                    .unwrap()
                    .strategy
                    .set(Some(crate::strategy::Strategy {
                        objective: objective.into(),
                        approach: String::new(),
                        phases: vec![],
                        guardrails: vec![],
                        success_criteria: String::new(),
                        goal_id: None,
                    }))
                    .unwrap();
            }
            let (a, b) = tokio::join!(
                first.confirm(&origin, &request_id, true),
                second.confirm(&origin, &request_id, true)
            );
            let (LaunchDecision::Started(a), LaunchDecision::Started(b)) = (a.unwrap(), b.unwrap())
            else {
                panic!("missing launch receipt")
            };
            assert_eq!(a, b);
            let tasks = other.list_tasks(Default::default()).await.unwrap();
            assert_eq!(tasks.len(), 1);
            assert_eq!(tasks[0].id, a.task_ids[0]);
            let frame = tasks[0].metadata[crate::workflow::compile::WORKFLOW_STRATEGY_KEY]
                .as_str()
                .unwrap();
            assert!(frame.contains("first plan") || frame.contains("second plan"));
            let mut changed = command(&team);
            if let RunCommand::Workflow { input, .. } = &mut changed {
                *input = "different".into();
            }
            assert!(second
                .prepare(&origin, changed, proof.clone())
                .await
                .is_err());
            let mut denied = proof;
            denied.access["role"] = json!("guest");
            assert!(second
                .prepare(&origin, command(&team), denied)
                .await
                .is_err());
        })
        .await;
    }
}

// The room transport pins the authenticated speaker and message before fan-out.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub(crate) struct RoomTurn {
    pub team: String,
    pub speaker: String,
    pub message: String,
}

pub(crate) enum RoomSubmission<'a> {
    Preview,
    Direct(&'a dyn crate::gateway::session_store::SessionStore),
    Confirm(
        &'a dyn crate::gateway::session_store::SessionStore,
        &'a RunSpec,
    ),
}

impl RoomTurn {
    pub(crate) fn current() -> Option<Self> {
        PARENT
            .try_with(|p| {
                p.as_ref()
                    .filter(|p| !p.cancel.is_cancelled())
                    .and_then(|p| p.room.clone())
            })
            .ok()
            .flatten()
    }
    pub(crate) async fn submit(
        &self,
        tasks: &dyn CoordTaskStore,
        teams: &dyn TeamStore,
        mut command: RunCommand,
        submission: RoomSubmission<'_>,
    ) -> Result<Value> {
        let (direct, expected, sessions) = match submission {
            RoomSubmission::Preview => (false, None, None),
            RoomSubmission::Direct(store) => (true, None, Some(store)),
            RoomSubmission::Confirm(store, spec) => (false, Some(spec), Some(store)),
        };
        // Confirmation already holds the outer RPC lease. Never queue a second
        // read behind a stopping writer while holding the first read.
        let _team_lease = if expected.is_none() {
            tasks.admit_template().await?
        } else {
            None
        };
        let id = &self.team;
        let selected = match &mut command {
            RunCommand::Swarm { team, .. } | RunCommand::Workflow { team, .. } => team,
            _ => return Err(denied()),
        };
        if selected.as_ref().is_some_and(|t| t != id)
            || self.message.trim().is_empty()
            || self.speaker.trim().is_empty()
        {
            return Err(denied());
        }
        *selected = Some(id.clone());
        let team = teams
            .get_team(id)
            .await?
            .filter(|t| t.status == crate::teams::TeamStatus::Active)
            .ok_or_else(denied)?;
        if !visibility::owner_and_scope_visible_to(
            team.owner_user_id.as_deref(),
            team.scope_id.as_deref(),
            &self.speaker,
        ) {
            return Err(denied());
        }
        let mut members = teams.get_members(id).await?;
        members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
        // A tool preview runs inside the authenticated member turn. Read the
        // same store as confirmation, without creating a session on preview.
        let parent_sessions = PARENT
            .try_with(|p| p.as_ref().and_then(|turn| turn.sessions.clone()))
            .ok()
            .flatten();
        let session_key = match sessions.or(parent_sessions.as_deref()) {
            Some(store) => crate::teams::room_session::resolve(store, &team, &team.leader_id)
                .await
                .ok_or_else(denied)?,
            None => crate::routing::session_key::SessionKey::task(
                &team.leader_id,
                crate::teams::run_mode::TEAM_CHAT_TASK_TYPE,
                id,
            ),
        };
        let origin = RunOrigin {
            user: self.speaker.clone(),
            session: session_key.to_key_string(),
            project: team.scope_id.clone(),
            reply_to: None,
        };
        let role = crate::gateway::caller_identity::current_caller_role();
        let mut access = json!({
            "owner": team.owner_user_id,
            "scope": team.scope_id,
            "roster": digest(json!([team, members])),
            "role": role,
        });
        if matches!(command, RunCommand::Workflow { .. }) {
            access["legacy"] = json!(launch_uses_legacy_authority(FireSubject {
                owner: team.owner_user_id.as_deref(),
                scope: team.scope_id.as_deref(),
                author: Some(&self.speaker),
                carried_role: role.as_deref(),
            })?);
        }
        let key = digest(json!(["room", id, self.speaker, self.message]));
        let message = Uuid::parse_str(&key[..32]).map_err(|_| denied())?;
        let proof = LaunchProof {
            message,
            direct,
            access,
        };
        let manifest = match &command {
            RunCommand::Workflow { name, .. } => Some(super::store::load(name)?),
            _ => None,
        };
        let definition = manifest
            .as_ref()
            .map(|m| resolve_definition(m, &command, true))
            .transpose()?;
        let service = manifest
            .as_ref()
            .zip(definition.as_ref())
            .map(|(m, d)| LaunchService::new(tasks, Some(teams), m, d));
        let mut spec = match (&command, &service) {
            (RunCommand::Swarm { goal, team }, _) => {
                ParentTurn::swarm_binding(None, Some(teams), team, goal, origin, proof).await?
            }
            (RunCommand::Workflow { .. }, Some(s)) => {
                s.definition.validate()?;
                if s.definition.steps.iter().any(|step| {
                    step.kind.is_agent() && !members.iter().any(|m| m.agent_id == step.agent)
                }) {
                    return Err(denied());
                }
                s.pinned_specification(&origin, &command, &proof).await?
            }
            _ => return Err(denied()),
        };
        spec.request_id = self.message.clone();
        spec.snapshot["room_command"] = json!(command);
        spec.authorization_digest = digest(json!([spec.authorization_digest, spec.snapshot]));
        if expected.is_some_and(|old| old != &spec) {
            return Err(denied());
        }
        let mut response = json!({"kind":spec.kind,"request_id":self.message});
        let receipt = if let Some(r) = tasks.record_launch(&spec, LaunchAction::Prepare).await? {
            r
        } else if !direct && expected.is_none() {
            response["pending_id"] = json!(spec.authorization_digest);
            return Ok(response);
        } else {
            // Notice delivery rechecks the room session as soon as the run is committed.
            let row = crate::teams::room_session::ensure(
                sessions.ok_or_else(denied)?,
                &session_key,
                &spec.origin.user,
                spec.origin.project.as_deref(),
            )
            .await
            .ok_or_else(denied)?;
            if service.is_some() || crate::teams::room_session::project_scope(&team).is_some() {
                // The team creator and the first room speaker may differ.
                // Bind the persisted owner only on first commit, never on replay.
                let access = &spec.snapshot["access"];
                let legacy = launch_uses_legacy_authority(FireSubject {
                    owner: row.owner_user_id.as_deref(),
                    scope: row.scope_id.as_deref(),
                    author: Some(&spec.origin.user),
                    carried_role: access["role"].as_str(),
                })?;
                if service.is_some() && access["legacy"] != legacy {
                    return Err(denied());
                }
                // Swarm previously omitted this delivery grant. Bind it here
                // to keep existing command receipts and preview digests stable.
                spec.snapshot["access"]["legacy"] = json!(legacy);
                spec.snapshot["room_origin"] =
                    json!({"owner":row.owner_user_id,"scope":row.scope_id});
                if !origin_matches_session(&spec, &row) {
                    return Err(denied());
                }
            }
            if let Some(s) = service {
                let LaunchDecision::Started(r) = s.commit(&command, spec, None).await? else {
                    return Err(denied());
                };
                r
            } else {
                tasks.commit_run(&spec, vec![]).await?
            }
        };
        response["run_id"] = json!(receipt.run_id);
        Ok(response)
    }
}

// Panel turns have no routable channel. Persist only attested interactive requests.
pub(crate) fn panel_preview() -> bool {
    PARENT
        .try_with(|p| p.as_ref().is_some_and(|p| !p.slash && p.room.is_none()))
        .unwrap_or(false)
        && current_turn_context().is_some_and(|t| !t.is_channel_routable())
}

pub(crate) async fn preview_swarm(
    tasks: &dyn CoordTaskStore,
    teams: Option<&dyn TeamStore>,
    command: &RunCommand,
) -> Result<Value> {
    let parent = PARENT
        .try_with(Clone::clone)
        .ok()
        .flatten()
        .ok_or_else(denied)?;
    let mut spec = parent.swarm_spec(teams, command).await?;
    save_preview(tasks, &mut spec, command).await
}
impl LaunchService<'_> {
    pub(crate) async fn panel_preview(&self, command: &RunCommand) -> Result<Value> {
        let (origin, proof) = self.attest(command).await?;
        let mut spec = self.pinned_specification(&origin, command, &proof).await?;
        save_preview(self.store, &mut spec, command).await
    }
}
async fn save_preview(
    tasks: &dyn CoordTaskStore,
    spec: &mut RunSpec,
    command: &RunCommand,
) -> Result<Value> {
    let _team_lease = if matches!(spec.target, RunTarget::Team { .. }) {
        tasks.admit_template().await?
    } else {
        None
    };
    if spec.snapshot["direct"] != false {
        return Err(denied());
    }
    spec.snapshot["panel_command"] = json!(command);
    spec.authorization_digest = digest(json!([spec.authorization_digest, spec.snapshot]));
    if let Some(r) = tasks.record_launch(spec, LaunchAction::Prepare).await? {
        return Ok(json!({"run_id":r.run_id,"request_id":spec.request_id}));
    }
    Ok(json!({"status":"pending","request_id":spec.request_id}))
}

pub(crate) async fn validate_panel_origin(
    spec: &RunSpec,
    sessions: &dyn crate::gateway::session_store::SessionStore,
) -> Result<()> {
    let key = crate::routing::session_key::SessionKey::from_key_string(&spec.origin.session)
        .ok_or_else(denied)?;
    let row = sessions
        .get_metadata(&key)
        .await
        .map_err(|_| denied())?
        .ok_or_else(denied)?;
    if !origin_matches_session(spec, &row) {
        return Err(denied());
    }
    Ok(())
}

pub(crate) fn origin_matches_session(
    spec: &RunSpec,
    row: &crate::gateway::session_store::types::SessionMetadata,
) -> bool {
    let access = &spec.snapshot["access"];
    let directory = row.identity_meta.as_ref().and_then(|meta| {
        let directory = meta.custom.get(crate::projects::DIRECTORY_KEY);
        let root = meta.custom.get("project_root");
        // A room's first ordinary chat can add a topic without binding a directory.
        if spec.snapshot.get("room_command").is_some() && directory.is_none() && root.is_none() {
            return None;
        }
        Some(digest(json!([directory, root])))
    });
    let source = spec.snapshot.get("room_origin").unwrap_or(access);
    visibility::session_visible_to(row, &spec.origin.user)
        && access["directory"] == json!(directory)
        && source["scope"] == json!(row.scope_id)
        && source["owner"] == json!(row.owner_user_id)
}

pub(crate) async fn confirm_panel(
    tasks: &dyn CoordTaskStore,
    teams: &dyn TeamStore,
    spec: &RunSpec,
    registry: Option<&crate::agents::AgentRegistry>,
) -> Result<Value> {
    let command: RunCommand =
        serde_json::from_value(spec.snapshot["panel_command"].clone()).map_err(|_| denied())?;
    if spec.snapshot["direct"] != false
        || spec.snapshot["access"]["role"]
            != json!(crate::gateway::caller_identity::current_caller_role())
    {
        return Err(denied());
    }
    match &spec.target {
        RunTarget::Team { team_id, .. } => {
            let team = teams
                .get_team(team_id)
                .await?
                .filter(|t| t.status == crate::teams::TeamStatus::Active)
                .ok_or_else(denied)?;
            let mut members = teams.get_members(team_id).await?;
            members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
            if spec.snapshot["access"]["roster"] != digest(json!([team, members])) {
                return Err(denied());
            }
        }
        RunTarget::Personal { .. } => {
            let registry = registry.ok_or_else(denied)?;
            for snapshot in [&spec.snapshot, &spec.snapshot["swarm_binding"]] {
                if snapshot.is_null() {
                    continue;
                }
                let root = snapshot["workspace"]["path"]
                    .as_str()
                    .map(std::path::Path::new);
                for role in snapshot["roles"].as_object().ok_or_else(denied)?.values() {
                    let current = registry
                        .resolve_spawnable(role["id"].as_str().ok_or_else(denied)?, root)
                        .ok_or_else(denied)?;
                    if json!(crate::agents::RolePin::new(&current)) != *role {
                        return Err(denied());
                    }
                }
            }
        }
    }
    let receipt = match &command {
        RunCommand::Workflow { name, .. } => {
            let manifest = if spec.snapshot["registered"] == false
                && matches!(spec.target, RunTarget::Personal { .. })
            {
                serde_json::from_value(spec.snapshot["inline_manifest"].clone())
                    .map_err(|_| denied())?
            } else {
                super::store::load(name)?
            };
            if manifest_revision(&manifest)? != spec.snapshot["revision"] {
                return Err(denied());
            }
            let def = resolve_definition(&manifest, &command, true)?;
            if json!(def) != spec.snapshot["definition"] {
                return Err(denied());
            }
            if let RunTarget::Team { members, .. } = &spec.target {
                if def
                    .steps
                    .iter()
                    .filter(|s| s.kind.is_agent())
                    .any(|s| members.get(&s.id) != Some(&s.agent))
                {
                    return Err(denied());
                }
            }
            let service = LaunchService::new(tasks, Some(teams), &manifest, &def);
            let LaunchDecision::Started(r) = service.commit(&command, spec.clone(), None).await?
            else {
                return Err(denied());
            };
            r
        }
        RunCommand::Swarm { .. } => tasks.commit_run(spec, vec![]).await?,
        _ => return Err(denied()),
    };
    Ok(json!({"kind":spec.kind,"request_id":spec.request_id,"run_id":receipt.run_id}))
}
