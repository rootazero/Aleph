//! Member task runner.
//!
//! Executes a single coordination task by launching its owner agent through
//! the execution adapter, bounded by a timeout with abort-on-expiry.
//!
//! Shared by `team_delegate` (synchronous, leader-driven delegation) and the
//! autonomous [`TeamDispatcher`](super::TeamDispatcher).
//!
//! ## Timeouts and grace windows
//!
//! [`WORKTREE_CLEANUP_GRACE_MS`] is the bounded window between abort-on-timeout
//! and the explicit worktree teardown. It is the same constant read by both
//! the per-task teardown path and the cleanup helper, so a single edit moves
//! both call sites.
//!
//! ## G2 — per-task worktree isolation
//!
//! Autonomous-dispatch callers may opt into wrapping each member task in a
//! fresh detached-HEAD git worktree so concurrent workers cannot corrupt each
//! other's index. The `WorktreeHandle` is
//! held in [`execute_member_task`]'s scope and torn down via RAII — explicit
//! `cleanup()` on the happy path, `Drop` safety-net on panic / timeout /
//! abort. Without an authorized Git project, the member keeps its ordinary
//! sandbox; setup failures in a selected checkout are reported instead.
//!
//! The member's trusted workspace feeds both the mounted OS sandbox and the
//! file-tool scope. Neither path derives its root from a model-supplied cwd.

use std::collections::HashMap;

use crate::gateway::context::GatewayContext;
use crate::gateway::event_emitter::team_fanout;
use crate::gateway::event_emitter::NoOpEventEmitter;
use crate::gateway::execution_engine::{ExecutionError, RunRequest, TaskMode};
use crate::gateway::router::SessionKey;
use crate::sandbox::{context::ExecWorkspace, worktree as worktree_mod, WorktreeHandle};
use crate::sync_primitives::Arc;
use crate::teams::types::{TeamMember, TeamMemberKind};

/// Grace window between abort-on-timeout and explicit worktree teardown.
///
/// Long enough for a member task flushing stdout / writing tool output to
/// release its open file descriptors before `git worktree remove --force`
/// races them and produces ENOENT / EBUSY in member-side logs. Short enough
/// that a misbehaving member cannot indefinitely block the dispatcher loop.
pub const WORKTREE_CLEANUP_GRACE_MS: u64 = 250;

/// Where a team member task is dispatched. Built by the caller (dispatcher
/// or `team_delegate`) by inspecting the resolved [`TeamMember`].
#[derive(Debug, Clone)]
// rust-doctor-disable-next-line large-enum-variant
// All variants are small String handles; boxing would complicate the public API without meaningful benefit.
pub enum MemberDispatchTarget {
    /// Resolve `agent_id` against the in-process agent registry and run
    /// through the full Orchestrator → Harness path.
    Agent { agent_id: String },
    /// Route via the ACP adapter pool (external coding CLI: Claude Code,
    /// Codex, ...). `agent_id` is kept for logging / DB linkage; routing
    /// uses `harness_id` + `cwd` + optional `session_name`.
    AcpSession {
        agent_id: String,
        harness_id: String,
        cwd: String,
        session_name: Option<String>,
    },
}

impl MemberDispatchTarget {
    /// The canonical `agent_id` string used for run records, locks, and
    /// `coord_tasks.owner` regardless of dispatch backend.
    #[must_use]
    pub fn agent_id(&self) -> &str {
        match self {
            Self::Agent { agent_id } => agent_id,
            Self::AcpSession { agent_id, .. } => agent_id,
        }
    }

    /// Build a target from a resolved team member row. Returns `None` for
    /// an `AcpSession` row missing required routing fields — caller should
    /// treat that as a fail-fast configuration error.
    #[must_use]
    pub fn from_member(member: &TeamMember) -> Option<Self> {
        match member.kind {
            TeamMemberKind::Agent => Some(Self::Agent {
                agent_id: member.agent_id.clone(),
            }),
            TeamMemberKind::AcpSession => Some(Self::AcpSession {
                agent_id: member.agent_id.clone(),
                harness_id: member.acp_harness_id.clone()?,
                cwd: member.acp_cwd.clone()?,
                session_name: member.acp_session_name.clone(),
            }),
        }
    }
}

/// Terminal status of a member task run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MemberRunStatus {
    /// Delivery may have caused an effect, but no terminal response was observed.
    Unconfirmed,
    /// The agent session finished cleanly.
    Completed,
    /// Execution failed (agent missing, adapter error, or panic).
    Failed,
    /// The run exceeded its timeout and was aborted.
    Timeout,
    /// The target agent was already running something, so this attempt never
    /// started. Not a task failure — the work has not been tried yet, so it is
    /// deliberately excluded from the retry budget (same reasoning as
    /// [`TaskRunStatus::Abandoned`](crate::tasks::coordination::TaskRunStatus)
    /// for crash orphans) and re-dispatched after the usual backoff.
    ///
    /// Newly reachable since team runs stamp `busy_input_mode = "queue"`: the
    /// gate now returns `AgentBusy` for a collision instead of folding the
    /// message inline into the sibling run.
    Busy,
    /// The run was stopped by a cancellation (operator `run.cancel`, the
    /// session cancel sweep, or a parent run tearing its children down).
    ///
    /// Not a verdict on the work: nothing about the task was judged, the
    /// attempt was simply interrupted. Like [`Self::Busy`] it maps to
    /// [`TaskRunStatus::Abandoned`](crate::tasks::coordination::TaskRunStatus)
    /// so `budget_failures_since` does not count it — a cancellation that
    /// leaves the row live must not spend one of the task's retries.
    Cancelled,
}

impl MemberRunStatus {
    /// The run-log row this outcome becomes. Single source for the mapping
    /// because it decides retry-budget accounting: `budget_failures_since`
    /// counts only `Failed` / `Timeout`, so anything that maps to `Abandoned`
    /// is explicitly "this attempt does not count against the task".
    #[must_use]
    pub const fn run_status(self) -> crate::tasks::coordination::TaskRunStatus {
        use crate::tasks::coordination::TaskRunStatus;
        match self {
            Self::Completed => TaskRunStatus::Completed,
            Self::Failed => TaskRunStatus::Failed,
            Self::Timeout => TaskRunStatus::Timeout,
            Self::Busy | Self::Cancelled | Self::Unconfirmed => TaskRunStatus::Abandoned,
        }
    }
}

/// Which member-run outcome an execution-layer error is.
///
/// Two of the three classes are deliberately NOT failures: a busy target never
/// started, and a cancelled run was interrupted rather than judged. Both map to
/// `TaskRunStatus::Abandoned` and so leave the task's retry budget untouched.
///
/// Split out as a free function (rather than inline `match` arms in
/// `execute_member_task`) so that classification is testable without standing
/// up an execution adapter — the arm ordering is otherwise unreachable from a
/// unit test, which is exactly how the cancellation case stayed miscategorised.
fn classify_execution_error(err: &ExecutionError) -> MemberRunStatus {
    match err {
        ExecutionError::AgentBusy(_) => MemberRunStatus::Busy,
        ExecutionError::Cancelled => MemberRunStatus::Cancelled,
        ExecutionError::Timeout => MemberRunStatus::Timeout,
        ExecutionError::DeliveryUnconfirmed => MemberRunStatus::Unconfirmed,
        _ => MemberRunStatus::Failed,
    }
}

/// Outcome of running a member task. Never an `Err` — every failure mode is
/// mapped here so callers can record task state uniformly.
#[derive(Debug, Clone)]
pub struct MemberRunOutcome {
    pub status: MemberRunStatus,
    /// The agent's last assistant reply (present only on `Completed`).
    pub reply: Option<String>,
    /// Human-readable error (present on `Failed` / `Timeout`).
    pub error: Option<String>,
}

/// Build the request metadata for one dispatched member task.
///
/// The shared team stamp sets the queue policy. Native launches also carry a
/// task declaration or a direct parent's mode.
///
/// Deliberately carries no `UNATTENDED_KEY`, unlike cron / heartbeat / A2A /
/// goal continuations: a member run has no channel, so a confirm-gated tool
/// resolves through `OperatorApprovalRequester` to a Panel card that the user
/// who dispatched the team can answer. The marker would auto-deny that working
/// human-in-the-loop path.
///
/// Attribution triple, mirroring `broadcast::member_run_metadata` (MU4-03,
/// adjudicated 2026-08-18): the interactive caller (`team_delegate`) reaches
/// here with the leader run's task-locals still alive — `run_loop` scopes the
/// whole run future and this function executes before the spawn below — so
/// without these stamps a member's delegated run wrote its session row
/// NULL/NULL (adopted by the operator), skipped the exec-tier ceiling
/// (`role_is_operator(None)` is `true` by design), and in a room answered
/// "who is asking" with the room OWNER. The autonomous dispatcher
/// (`schedule/mod.rs`) has no live caller either, but since round 11 it does
/// not spawn bare: it resolves the task's fire-time authority
/// (`scope::authority::resolve` over the task author and the team row's
/// owner/scope, in `schedule::authority::authorize_claim`) and launches
/// `run_task` through the `AuthorizedLaunch` it returns
/// (`spawn_under_authority`), which re-establishes the granted scope, role
/// ceiling and author — so these
/// reads are live there too. Only a Legacy task (no owner, no author) reads
/// `None` everywhere and stamps nothing, byte-identical to before.
pub(in crate::teams::dispatcher) fn task_run_metadata(
    team_id: &str,
    task_id: &str,
    think_level: Option<&str>,
    task_mode: TaskMode,
) -> HashMap<String, String> {
    let mut m = HashMap::new();
    m.insert("team_id".to_string(), team_id.to_string());
    m.insert("task_id".to_string(), task_id.to_string());
    crate::teams::run_mode::stamp(&mut m);
    task_mode.stamp(&mut m);
    // `run_loop` rebuilds the run's scope from `request.metadata` and NOTHING
    // else, and `ensure_session_under_request_scope` stamps the session row
    // from the same map — the task-local alone does not cross the spawn.
    if let Some(attr) = crate::scope::current_scope() {
        crate::scope::stamp_metadata(&mut m, &attr);
    }
    // `TURN_CONTEXT` is the reliable read in tool context (`ScopedToolService`
    // scopes it around every dispatch, per `sessions_send`'s build_sub_metadata);
    // the `caller_identity` task-local covers non-tool callers. An absent role
    // is read as "local/internal, trusted" (`role_is_operator(None)` is true),
    // so a member's delegated run otherwise skips the exec-tier ceiling.
    let caller_role = crate::tools::turn_context::current_turn_context()
        .and_then(|t| t.caller_role.clone())
        .or_else(crate::gateway::caller_identity::current_caller_role);
    if let Some(role) = caller_role {
        m.insert("caller_role".to_string(), role);
    }
    // `with_request_scope` seeds the room author from `AUTHOR_USER_KEY`
    // specifically and derives nothing about it from the scope — in a room
    // those are different people, and losing it downgrades `ambient_actor()`
    // to the room's creator.
    if let Some(author) = crate::scope::current_room_author() {
        m.insert(
            crate::gateway::execution_engine::AUTHOR_USER_KEY.to_string(),
            author,
        );
    }
    // Per-step effort override (workflow `effort`): the execution engine's
    // `resolve_turn_think_level` reads this request-carried key first, so the
    // member run thinks at the step's declared depth.
    if let Some(level) = think_level {
        m.insert(
            crate::agents::thinking::THINK_LEVEL_SESSION_KEY.to_string(),
            level.to_string(),
        );
    }
    m
}

fn spawn_execution<F: std::future::Future + Send + 'static>(
    completion: Option<&tokio_util::task::TaskTracker>,
    execution: F,
) -> tokio_util::task::AbortOnDropHandle<F::Output>
where
    F::Output: Send + 'static,
{
    let handle = match completion {
        Some(tracker) => tracker.spawn(execution),
        None => tokio::spawn(execution),
    };
    tokio_util::task::AbortOnDropHandle::new(handle)
}

/// Execute `task_text` as the resolved [`MemberDispatchTarget`] (within
/// `team_id`), scoped to a task-specific session, bounded by `timeout_secs`.
/// `isolate_workspace` requests a per-task git worktree (best-effort —
/// non-git environments fall back to no isolation with a single warn log).
///
/// - **Agent target**: runs the full Orchestrator → Harness path via the
///   execution adapter. On timeout the spawned execution is aborted.
/// - **`AcpSession` target**: routes through `AcpAdapterManager::prompt_named`
///   so an external coding CLI (Claude Code, Codex, ...) handles the work.
///   The `cwd` from the target is authoritative — workspace isolation does
///   not apply.
///
/// On return — happy path, error, or timeout — the worktree handle (if any)
/// is cleaned up via `WorktreeHandle::cleanup` or its `Drop` safety-net.
///
/// `model_override` pins the member run to a specific model (a workflow step's
/// per-step `model`); `None` keeps the run on the agent's default. It is ignored
/// for `AcpSession` targets — an external coding CLI owns its own model.
///
/// `settings` carries the declared effort or a validated interrupted envelope.
/// The member gets a new dispatch identity, so this is not a chat retrigger.
///
/// `run_id` is the caller-minted engine run id used as `RunRequest::run_id`.
/// Callers that register the run in the `BackgroundAgentTracker` (e.g.
/// `team_delegate`) pass the SAME id as the tracker `request_id`, so the run
/// is addressable for cancellation; callers with no such registration (the
/// autonomous dispatcher) just supply a fresh id.
pub(crate) async fn execute_member_task(
    context: &GatewayContext,
    target: &MemberDispatchTarget,
    team_id: &str,
    task_id: &str,
    task_text: String,
    run_id: String,
    timeout_secs: u64,
    scheduled: Option<(&crate::projects::ProjectStore, Option<String>)>,
    model_override: Option<crate::gateway::model_override::ModelOverride>,
    settings: Option<crate::session::events::RunEnvelopeSnapshot>,
    task_mode: TaskMode,
    completion: Option<&tokio_util::task::TaskTracker>,
) -> MemberRunOutcome {
    // ACP-backed members short-circuit through the adapter pool — they
    // never visit the in-process registry, never take a worktree handle.
    // Note: teams-r2 WIP's legacy `agent_id="acp:<harness>"` prefix path
    // is intentionally retired here — main's structured
    // `MemberDispatchTarget::AcpSession` is the single source of truth.
    let worktree_projects = scheduled.as_ref().map(|(projects, _)| *projects);
    let origin = match scheduled {
        Some((_, key)) => key
            .as_deref()
            .and_then(SessionKey::from_key_string)
            .as_ref()
            .and_then(crate::projects::binding::worktree_session),
        None => crate::tools::fs_scope::current().and_then(|scope| scope.task_session),
    };
    let failed = |reason: &str| MemberRunOutcome {
        status: MemberRunStatus::Failed,
        reply: None,
        error: Some(reason.to_owned()),
    };
    let task_directory = if let Some(key) = &origin {
        let Some(actor) = crate::gateway::visibility::ambient_principal() else {
            return failed("Missing worktree owner");
        };
        let role = crate::gateway::caller_identity::current_caller_role();
        match crate::projects::resolve_worktree_origin(
            key,
            &actor,
            role.as_deref(),
            crate::tools::turn_context::turn_caller_is_loopback(),
        )
        .await
        {
            Ok(run) => Some(run.selection),
            Err(error) => return failed(error),
        }
    } else {
        None
    };
    if let MemberDispatchTarget::AcpSession {
        agent_id,
        harness_id,
        cwd,
        session_name,
    } = target
    {
        // Apply the same allowed_users fence the Agent arm runs below
        // (TEAMS-001, critical). The Agent arm's comment explicitly warns
        // that naming a restricted agent as a team member would bypass the
        // per-agent permission fence; AcpSession has the same shape — an
        // external tool selected by team membership — and was previously
        // skipping the check entirely. Today AcpSession's `agent_id` is a
        // synthetic `"acp:<harness>:<cwd>"` handle that the registry does
        // not carry, so `get_allowed_users` returns `None` and the gate is
        // vacuously satisfied; but if a future registration path adds a
        // real row for an ACP harness, this check MUST fire. Fail-closed
        // here so a misconfigured team cannot run a tool that should be
        // denied to the ambient actor.
        let agent_registry = context.agent_registry();
        if let Some(allowed) = agent_registry.get_allowed_users(agent_id).await {
            let actor = crate::gateway::visibility::ambient_actor();
            if !crate::config::types::agent_admits_user(allowed.as_deref(), actor.as_deref()) {
                tracing::warn!(
                    team_id = %team_id,
                    task_id = %task_id,
                    agent_id = %agent_id,
                    harness_id = %harness_id,
                    actor = ?actor,
                    "team member run: ACP harness's allowed_users denies this caller"
                );
                return MemberRunOutcome {
                    status: MemberRunStatus::Failed,
                    reply: None,
                    error: Some(format!(
                        "ACP harness '{harness_id}' (agent_id '{agent_id}') does not admit this caller (allowed_users)"
                    )),
                };
            }
        }
        if let Some(mode) = task_mode.declared {
            return MemberRunOutcome {
                status: MemberRunStatus::Failed,
                reply: None,
                error: Some(format!(
                    "ACP member '{agent_id}' does not support execution_mode '{}'",
                    mode.id()
                )),
            };
        }
        if task_directory
            .as_ref()
            .is_some_and(|dir| dir.cwd != std::path::Path::new(cwd))
        {
            return failed("ACP workspace differs from worktree session");
        }
        return execute_acp_member_task(
            context,
            agent_id,
            harness_id,
            cwd,
            session_name.as_deref(),
            team_id,
            task_id,
            &run_id,
            task_text,
            timeout_secs,
        )
        .await;
    }

    let agent_id = target.agent_id();
    // Resolve the target agent up front — an unknown owner is an explicit
    // failure, never a silent no-op.
    let agent_registry = context.agent_registry();
    let target_agent = match agent_registry.get(agent_id).await {
        Some(a) => a,
        None => {
            return MemberRunOutcome {
                status: MemberRunStatus::Failed,
                reply: None,
                error: Some(format!("Agent '{agent_id}' not found in registry")),
            };
        }
    };

    // The agent axis of the permission model, enforced where every teams face
    // funnels through — `team_delegate`, the dispatcher, and the workflow
    // steps that reach here all run a member's task as some agent.
    //
    // `[agents.X.tool_permissions]` is a permission SET selected by naming an
    // agent, and `allowed_users` is what fences who may select it. That fence
    // exists at `handlers::agent::build_run_request`, so a member refused
    // `chat.send{agent_id:"ops"}` is refused. But `team_create` and
    // `team_delegate` are member-open, and this function resolved the agent
    // straight out of the registry — so naming `ops` as a team MEMBER ran it
    // with its permissions anyway. Both steps legal, the pair equivalent: the
    // same two-step bypass §5.17 closed for `sessions_send`, which carries the
    // argument verbatim.
    //
    // Resolver is `ambient_actor()` — the only one that survives the spawn a
    // team run always executes inside (`CALLER_USER` is dead there, and
    // `ambient_owner()` in a room is its creator rather than the speaker).
    // The autonomous dispatcher re-establishes the task's resolved authority
    // around this call (round 11, N1), so there the actor is the task's
    // author (else the team owner). `None` — a Legacy dispatcher task with no
    // author and no owner, cron, tests — is unrestricted, like every sibling
    // predicate.
    if let Some(allowed) = agent_registry.get_allowed_users(agent_id).await {
        let actor = crate::gateway::visibility::ambient_actor();
        if !crate::config::types::agent_admits_user(allowed.as_deref(), actor.as_deref()) {
            tracing::warn!(
                team_id = %team_id,
                task_id = %task_id,
                agent_id = %agent_id,
                actor = ?actor,
                "team member run: target agent's allowed_users denies this caller"
            );
            return MemberRunOutcome {
                status: MemberRunStatus::Failed,
                reply: None,
                error: Some(format!(
                    "Agent '{agent_id}' does not admit this caller (allowed_users)"
                )),
            };
        }
    }

    // G2 — provision a worktree handle when the caller requests isolation.
    // Kept in this function's scope so `Drop` fires on every exit path; the
    // happy path also calls `cleanup()` explicitly below.
    let worktree_handle = match worktree_projects {
        Some(projects) => {
            let scope = crate::scope::current_scope();
            let enabled = std::env::var("ALEPH_TEAM_MEMBER_WORKTREE").ok().as_deref() != Some("0");
            match provision_worktree(
                projects,
                scope.as_ref(),
                enabled,
                team_id,
                task_id,
                task_directory.as_ref(),
            )
            .await
            {
                Ok(handle) => handle,
                Err(error) => {
                    return MemberRunOutcome {
                        status: MemberRunStatus::Failed,
                        reply: None,
                        error: Some(error),
                    }
                }
            }
        }
        None => None,
    };

    let session_key = SessionKey::task(
        agent_id,
        crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
        task_id,
    );
    let mut metadata = task_run_metadata(
        team_id,
        task_id,
        settings.as_ref().and_then(|env| env.think_level.as_deref()),
        task_mode,
    );
    if let Some(env) = settings {
        if env.think_level.is_some() {
            metadata.insert(
                crate::agents::thinking::THINK_LEVEL_VERSION_KEY.into(),
                "2".into(),
            );
        }
        if let Some(tier) = env.exec_tier {
            metadata.insert(
                crate::gateway::execution_engine::RESUME_TIER_CEILING_KEY.into(),
                tier,
            );
        }
        if let Some(memory) = env.memory_mode {
            metadata.insert(
                crate::memory::session_memory_mode::MEMORY_MODE_SESSION_KEY.into(),
                memory,
            );
        }
        if env.local_only {
            metadata.insert("local_only".into(), "true".into());
        }
        if let Some(tools) = env.allowed_tools {
            crate::gateway::execution_engine::slash_skill_scope::stamp_list(&mut metadata, &tools);
        }
    }
    if let Some(key) = origin {
        metadata.insert(crate::projects::binding::WORKTREE_SESSION.into(), key);
        if crate::tools::turn_context::turn_caller_is_loopback() {
            metadata.insert("caller_is_loopback".into(), "true".into());
        }
    }

    let worktree_handle = worktree_handle.map(Arc::new);

    let inherited_workspace =
        match member_workspace_binding(worktree_handle.as_ref(), worktree_projects.is_none()) {
            Some(owned @ ExecWorkspace::OwnedWorktree(_)) => Some(owned),
            other => task_directory
                .map(|task| ExecWorkspace::Directory(task.cwd))
                .or(other),
        };

    let request = RunRequest {
        run_id,
        input: task_text,
        session_key: session_key.clone(),
        timeout_secs: Some(timeout_secs),
        metadata,
        attachments: Vec::new(),
        pending_media: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        workspace_override: inherited_workspace,
        max_iterations_override: None,
        // Per-step model override (workflow `model`); `None` for plain team
        // tasks → the run stays on the agent's default model.
        model_override,
        telecom_public: None,
        telecom_authority: None,
    };

    let execution_adapter = Arc::clone(context.execution_adapter());
    // Member runs were previously silent to the Panel (NoOp). Team chat needs the
    // Panel to see each member's contribution + live status, so fan run events out
    // to team.<team_id>.* when a gateway event bus was wired at boot. Falls back to
    // NoOp in non-gateway contexts (unit tests / CLI) where no bus is injected.
    let emitter: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync> =
        match team_fanout::team_event_bus() {
            Some(bus) => Arc::new(team_fanout::TeamFanoutEmitter::new(
                bus,
                team_id.to_string(),
                agent_id.to_string(),
                None,
            )),
            None => Arc::new(NoOpEventEmitter::new()),
        };

    // Spawn the execution so it can be aborted on timeout.
    let agent_for_exec = target_agent.clone();
    let adapter_for_exec = execution_adapter.clone();
    let active_run_id = request.run_id.clone();
    let request_owned_worktree = request
        .workspace_override
        .as_ref()
        .is_some_and(crate::sandbox::context::ExecWorkspace::is_owned_worktree);
    // Dropping the dispatcher future must not detach a run from its checkout owner.
    let usage_run =
        crate::teams::usage_run::TeamUsageRun::new(team_id, &session_key, Some(task_id));
    let mut handle = spawn_execution(completion, async move {
        let run_id = request.run_id.clone();
        usage_run
            .scope(
                run_id,
                adapter_for_exec.execute(request, agent_for_exec, emitter),
            )
            .await
    });
    let timeout_duration = std::time::Duration::from_secs(timeout_secs);
    let started = tokio::time::Instant::now();
    let outcome = match tokio::time::timeout(timeout_duration, &mut handle).await {
        Ok(Ok(Ok(()))) => {
            let mut reply = fetch_dispatch_reply(&target_agent, &session_key, &active_run_id).await;
            // Execution commits run metadata before returning, but the projector
            // stamps the assistant message asynchronously. Only wait on a miss.
            if reply.is_none() {
                if let Some(projector) =
                    crate::gateway::session_projector::global_message_projector()
                {
                    let limit = timeout_duration
                        .saturating_sub(started.elapsed())
                        .min(std::time::Duration::from_secs(5));
                    if projector.flush(limit).await.is_ok() {
                        reply =
                            fetch_dispatch_reply(&target_agent, &session_key, &active_run_id).await;
                    } else {
                        tracing::warn!(run_id = %active_run_id, "member reply projection unavailable");
                    }
                }
            }
            match reply {
                Some(reply) => MemberRunOutcome {
                    status: MemberRunStatus::Completed,
                    reply: Some(reply),
                    error: None,
                },
                None => MemberRunOutcome {
                    status: MemberRunStatus::Unconfirmed,
                    reply: None,
                    error: Some("No assistant output for this dispatch".into()),
                },
            }
        }
        Ok(Ok(Err(e))) => {
            let status = classify_execution_error(&e);
            MemberRunOutcome {
                status,
                // Busy and Cancelled are attempts that never started; there is
                // nothing of this attempt's to salvage and pretending otherwise
                // would attribute a previous attempt's text to this one. The
                // genuine failures keep whatever the member managed to say —
                // see the Timeout arm.
                reply: match status {
                    MemberRunStatus::Busy | MemberRunStatus::Cancelled => None,
                    _ => fetch_dispatch_reply(&target_agent, &session_key, &active_run_id).await,
                },
                error: Some(match status {
                    MemberRunStatus::Busy => format!("Agent busy, attempt deferred: {e}"),
                    MemberRunStatus::Cancelled => {
                        format!("Run cancelled, attempt not counted: {e}")
                    }
                    _ => format!("Execution failed: {e}"),
                }),
            }
        }
        Ok(Err(join_err)) => MemberRunOutcome {
            status: MemberRunStatus::Unconfirmed,
            reply: fetch_dispatch_reply(&target_agent, &session_key, &active_run_id).await,
            error: Some(format!("Task panicked: {join_err}")),
        },
        Err(_) => {
            if request_owned_worktree {
                let completion = tokio::time::timeout(
                    std::time::Duration::from_millis(WORKTREE_CLEANUP_GRACE_MS),
                    async {
                        let _ = execution_adapter.cancel(&active_run_id).await;
                        (&mut handle).await
                    },
                )
                .await;
                if !matches!(completion, Ok(Ok(_))) {
                    tracing::warn!(
                        team_id = %team_id,
                        task_id = %task_id,
                        "member harness did not finish within cancellation grace; active checkout owners defer cleanup"
                    );
                    if !handle.is_finished() {
                        handle.abort();
                        let _ = (&mut handle).await;
                    }
                }
            } else {
                handle.abort();
                let _ = (&mut handle).await;
            }
            // Keep what it produced. The per-task session is durable and the
            // messages are already written, so the same one-line read the
            // success arm uses works here too — and the NEXT attempt's
            // `build_recovery_section` tells the member verbatim to "resume
            // from where they left off; reuse work already done and do not
            // restart from scratch" while listing only "timeout: Timed out
            // after N seconds". A ten-minute research step therefore restarted
            // from zero on every retry until it burned `max_retries`.
            //
            // This arm is one of TWO producers of that "here is what it had"
            // slot, and it is the one that gets to run: a timeout leaves the
            // dispatcher alive. The other is `tasks::coordination::scheduler::reclaim`, which stamps
            // the same slot (`stamp_abandoned_run_summary`) for the attempt
            // whose whole daemon died — the case where no arm here executes at
            // all. Read them together: "no partial" means neither producer had
            // one, not that this one is the only way a partial can exist.
            //
            // `error` is deliberately left alone rather than merged: "it did
            // not finish" and "here is what it had" are different facts, and
            // `run_task` only writes `task.result` on Completed, so a partial
            // cannot be mistaken for a deliverable.
            MemberRunOutcome {
                status: MemberRunStatus::Timeout,
                reply: fetch_dispatch_reply(&target_agent, &session_key, &active_run_id).await,
                error: Some(format!("Timed out after {timeout_secs} seconds")),
            }
        }
    };

    // Explicit cleanup only when no harness or inherited run can still use it.
    // Otherwise the last owner removes it via the drop safety net.
    if let Some(handle) = worktree_handle.and_then(|handle| Arc::try_unwrap(handle).ok()) {
        if let Err(e) = handle.cleanup().await {
            tracing::warn!(
                team_id = team_id,
                task_id = task_id,
                error = %e,
                "team_worktree: explicit cleanup failed; Drop safety-net will retry"
            );
        }
    }

    outcome
}

fn member_workspace_binding(
    provisioned: Option<&Arc<WorktreeHandle>>,
    synchronous: bool,
) -> Option<ExecWorkspace> {
    if let Some(checkout) = provisioned {
        return Some(checkout.exec_workspace());
    }
    // Only synchronous delegation shares a live caller checkout. An ordinary
    // caller directory is not a project binding and must not replace the
    // member's default workspace.
    if synchronous {
        if let Some(checkout) = crate::sandbox::context::current_exec_workspace_binding()
            .filter(ExecWorkspace::is_owned_worktree)
        {
            return Some(checkout);
        }
    }
    crate::projects::current_project_root()
        .map(crate::sandbox::context::directory_with_current_provenance)
}

/// Resolve the checkout from authorized project attribution, never daemon cwd.
/// Only an absent binding or a reachable non-Git workspace is an ordinary run.
fn team_worktree_source(
    projects: &crate::projects::ProjectStore,
    scope: Option<&crate::scope::ScopeAttribution>,
) -> Result<Option<std::path::PathBuf>, String> {
    let Some(crate::scope::ScopeId::Project(project_id)) = scope.map(|scope| &scope.scope) else {
        return Ok(None);
    };
    let project = projects
        .get(project_id)
        .map_err(|e| format!("team worktree: project lookup failed: {e}"))?
        .ok_or_else(|| format!("team worktree: authorized project {project_id} not found"))?;
    let Some(root) = project.workspace_path else {
        return Ok(None);
    };
    let root = root
        .canonicalize()
        .map_err(|e| format!("team worktree: resolve project checkout: {e}"))?;
    if !std::fs::metadata(&root)
        .map_err(|e| format!("team worktree: inspect project checkout: {e}"))?
        .is_dir()
    {
        return Err("team worktree: project checkout is not a directory".into());
    }
    for candidate in root.ancestors() {
        match std::fs::symlink_metadata(candidate.join(".git")) {
            Ok(_) if candidate == root => return Ok(Some(root)),
            Ok(_) => {
                return Err("team worktree: the bound directory is inside a Git checkout; bind the checkout root to use a worktree".into());
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            Err(e) => return Err(format!("team worktree: inspect Git metadata: {e}")),
        }
    }
    Ok(None)
}

async fn provision_worktree(
    projects: &crate::projects::ProjectStore,
    scope: Option<&crate::scope::ScopeAttribution>,
    enabled: bool,
    team_id: &str,
    task_id: &str,
    task: Option<&crate::projects::SelectedDirectory>,
) -> Result<Option<WorktreeHandle>, String> {
    if !enabled {
        return Ok(None);
    }
    let repo_root = match task {
        Some(directory) => directory.project_root.clone(),
        None => match team_worktree_source(projects, scope)? {
            Some(root) => root,
            None => return Ok(None),
        },
    };
    let safe_team = team_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>();
    let safe_task = task_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .collect::<String>();
    let label = if safe_team.is_empty() {
        format!("team-task-{safe_task}")
    } else {
        format!("team-{safe_team}-{safe_task}")
    };
    let commit = worktree_mod::resolve_commit(&repo_root, "HEAD")
        .await
        .map_err(|e| format!("team worktree: resolve commit: {e}"))?;
    let mut handle = worktree_mod::create_at(&repo_root, &commit, &label, None)
        .await
        .map_err(|e| format!("team worktree: creation failed: {e}"))?;
    if let Some(directory) = task {
        handle
            .bind_directory(&directory.cwd)
            .map_err(|e| format!("team worktree: invalid working directory: {e}"))?;
    }
    Ok(Some(handle))
}

/// Dispatch a task to an ACP-backed external coding CLI session.
///
/// Returns a [`MemberRunOutcome`] mirroring the in-process path so the
/// dispatcher's outcome-recording logic stays uniform. Missing
/// [`AcpAdapterManager`] in the gateway context is a configuration error
/// (`acp.enabled = false` but a team has an `AcpSession` member) and is
/// surfaced as `MemberRunStatus::Failed`, never silently dropped.
#[allow(clippy::too_many_arguments)]
async fn execute_acp_member_task(
    context: &GatewayContext,
    agent_id: &str,
    harness_id: &str,
    cwd: &str,
    session_name: Option<&str>,
    team_id: &str,
    task_id: &str,
    dispatch_id: &str,
    task_text: String,
    timeout_secs: u64,
) -> MemberRunOutcome {
    let manager = match context.acp_manager() {
        Some(m) => Arc::clone(m),
        None => {
            return MemberRunOutcome {
                status: MemberRunStatus::Failed,
                reply: None,
                error: Some(format!(
                    "ACP member '{agent_id}' cannot run: acp manager not configured"
                )),
            };
        }
    };

    tracing::info!(
        team_id = team_id,
        task_id = task_id,
        agent_id = agent_id,
        harness_id = harness_id,
        cwd = cwd,
        session_name = ?session_name,
        dispatch_id,
        "team_dispatcher: routing task to ACP session"
    );

    // A refused registration proves no prompt was sent. Once the registered
    // adapter owns the prompt, a transport failure is inconclusive.
    let adapter = match manager.admitted_adapter(harness_id).await {
        Ok(adapter) => adapter,
        Err(error) => {
            return MemberRunOutcome {
                status: MemberRunStatus::Failed,
                reply: None,
                error: Some(format!("ACP admission error: {error}")),
            }
        }
    };
    let prompt_fut = async move {
        manager
            .prompt_registered(
                adapter,
                &task_text,
                cwd,
                session_name,
                None, // use harness default mode
                true, // reuse session for team continuity
                None, // streaming callback wired in B2/follow-up
            )
            .await
    };

    match tokio::time::timeout(std::time::Duration::from_secs(timeout_secs), prompt_fut).await {
        Ok(Ok(reply)) => MemberRunOutcome {
            status: MemberRunStatus::Completed,
            reply: Some(reply),
            error: None,
        },
        Ok(Err(e)) => MemberRunOutcome {
            status: MemberRunStatus::Unconfirmed,
            reply: None,
            error: Some(format!("ACP session error: {e}")),
        },
        Err(_) => MemberRunOutcome {
            status: MemberRunStatus::Timeout,
            reply: None,
            error: Some(format!("ACP session timed out after {timeout_secs}s")),
        },
    }
}

/// A task session spans retries. Only a projected assistant message stamped
/// with this executor's run ID is evidence for its result.
async fn fetch_dispatch_reply(
    agent: &crate::gateway::agent_instance::AgentInstance,
    session_key: &SessionKey,
    dispatch_id: &str,
) -> Option<String> {
    const TRAILING_WINDOW: usize = 20;
    let history = agent.get_history(session_key, Some(TRAILING_WINDOW)).await;
    history
        .iter()
        .rev()
        .find(|msg| {
            matches!(
                msg.role,
                crate::gateway::agent_instance::MessageRole::Assistant
            ) && msg
                .metadata
                .as_ref()
                .and_then(|meta| meta.get("run_id"))
                .is_some_and(|id| id == dispatch_id)
        })
        .map(|msg| msg.content.clone())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::coordination::retry::budget_failures_since;
    use crate::tasks::coordination::{CoordTaskRun, TaskRunStatus};
    use crate::teams::types::{TeamMember, TeamMemberKind};

    fn run_row(status: TaskRunStatus) -> CoordTaskRun {
        CoordTaskRun {
            id: "r1".into(),
            task_id: "t1".into(),
            agent_id: "reviewer".into(),
            started_at: 1,
            ended_at: Some(2),
            status,
            summary: None,
            error: None,
            review_verdict: None,
            reviewer_kind: None,
            reviewer_id: None,
        }
    }

    /// A busy target never ran, so its run row must not spend a retry. Asserted
    /// against `budget_failures_since` itself rather than against the literal
    /// `Abandoned`, because the property that matters is "the budget does not
    /// count it" — renaming the status must not silently pass this.
    #[test]
    fn a_busy_attempt_does_not_consume_the_retry_budget() {
        let busy = run_row(MemberRunStatus::Busy.run_status());
        assert_eq!(
            budget_failures_since(&[busy], None),
            0,
            "a deferred attempt is not a failed attempt"
        );

        let failed = run_row(MemberRunStatus::Failed.run_status());
        let timed_out = run_row(MemberRunStatus::Timeout.run_status());
        assert_eq!(
            budget_failures_since(&[failed, timed_out], None),
            2,
            "real attempt outcomes must still be counted"
        );
    }

    /// U2 — a cancelled run is an interruption, not a verdict. Asserted the
    /// same way as the busy case: against `budget_failures_since`, so the
    /// property under test is "the budget does not count it", not "it happens
    /// to be spelled Abandoned".
    #[test]
    fn a_cancelled_attempt_does_not_consume_the_retry_budget() {
        let cancelled = run_row(MemberRunStatus::Cancelled.run_status());
        assert_eq!(
            budget_failures_since(&[cancelled], None),
            0,
            "a cancelled attempt is not a failed attempt"
        );
    }

    /// U2 producer side — the arm that *makes* a `Cancelled` outcome. Without
    /// this the enum variant could exist, map correctly, and still never be
    /// reached: `ExecutionError::Cancelled` would fall through to the
    /// `Failed` catch-all and spend a retry, with every mapping test green.
    #[test]
    fn a_cancelled_execution_error_classifies_as_cancelled() {
        assert_eq!(
            classify_execution_error(&ExecutionError::Cancelled),
            MemberRunStatus::Cancelled
        );
        assert_eq!(
            classify_execution_error(&ExecutionError::AgentBusy("x".into())),
            MemberRunStatus::Busy
        );
        assert_eq!(
            classify_execution_error(&ExecutionError::Failed("boom".into())),
            MemberRunStatus::Failed
        );
    }

    fn agent_member() -> TeamMember {
        TeamMember {
            team_id: "t1".into(),
            agent_id: "reviewer".into(),
            role: "reviewer".into(),
            joined_at: 0,
            kind: TeamMemberKind::Agent,
            acp_harness_id: None,
            acp_cwd: None,
            acp_session_name: None,
        }
    }

    fn acp_member(name: Option<&str>) -> TeamMember {
        TeamMember {
            team_id: "t1".into(),
            agent_id: format!(
                "acp:claude-code:/work/proj{}",
                name.map(|n| format!(":{n}")).unwrap_or_default()
            ),
            role: "reviewer".into(),
            joined_at: 0,
            kind: TeamMemberKind::AcpSession,
            acp_harness_id: Some("claude-code".into()),
            acp_cwd: Some("/work/proj".into()),
            acp_session_name: name.map(String::from),
        }
    }

    #[test]
    fn dispatch_target_from_agent_member() {
        let m = agent_member();
        let t = MemberDispatchTarget::from_member(&m).expect("agent must resolve");
        match t {
            MemberDispatchTarget::Agent { agent_id } => assert_eq!(agent_id, "reviewer"),
            MemberDispatchTarget::AcpSession { .. } => panic!("wrong variant"),
        }
    }

    #[test]
    fn dispatch_target_from_acp_member_named() {
        let m = acp_member(Some("review-bot"));
        let t = MemberDispatchTarget::from_member(&m).expect("acp must resolve");
        match t {
            MemberDispatchTarget::AcpSession {
                harness_id,
                cwd,
                session_name,
                ..
            } => {
                assert_eq!(harness_id, "claude-code");
                assert_eq!(cwd, "/work/proj");
                assert_eq!(session_name.as_deref(), Some("review-bot"));
            }
            MemberDispatchTarget::Agent { .. } => panic!("wrong variant"),
        }
    }

    #[test]
    fn dispatch_target_acp_missing_routing_returns_none() {
        let mut m = acp_member(None);
        m.acp_harness_id = None; // simulate corrupt DB row
        assert!(MemberDispatchTarget::from_member(&m).is_none());
    }

    #[tokio::test]
    async fn team_worktree_does_not_inherit_a_leaders_default_directory() {
        let leader = tempfile::tempdir().unwrap();
        let member = tempfile::tempdir().unwrap();
        let project = tempfile::tempdir().unwrap();

        crate::sandbox::context::with_exec_workspace(Some(leader.path().to_path_buf()), async {
            let binding = member_workspace_binding(None, true);
            assert!(
                binding.is_none(),
                "leader's default must not become an override"
            );
            assert_eq!(
                binding
                    .as_ref()
                    .map(ExecWorkspace::root)
                    .unwrap_or(member.path()),
                member.path()
            );
            crate::projects::with_project_root(Some(project.path().to_path_buf()), async {
                assert_eq!(
                    member_workspace_binding(None, true),
                    Some(ExecWorkspace::Directory(project.path().to_path_buf()))
                );
            })
            .await;
        })
        .await;
    }

    #[tokio::test]
    async fn workspace_evidence_member_keeps_only_matching_provenance() {
        use crate::sandbox::context::with_exec_workspace_binding;
        let path = std::path::PathBuf::from("legacy-\u{fffd}");
        for (binding, selected, expected) in [
            (
                ExecWorkspace::UnverifiedDirectory(path.clone()),
                Some(path.clone()),
                Some(ExecWorkspace::UnverifiedDirectory(path.clone())),
            ),
            (
                ExecWorkspace::Directory(path.clone()),
                Some(path.clone()),
                Some(ExecWorkspace::Directory(path.clone())),
            ),
            (
                ExecWorkspace::UnverifiedDirectory(path.clone()),
                Some("other".into()),
                Some(ExecWorkspace::Directory("other".into())),
            ),
            (ExecWorkspace::UnverifiedDirectory(path.clone()), None, None),
        ] {
            for synchronous in [false, true] {
                with_exec_workspace_binding(
                    Some(binding.clone()),
                    crate::projects::with_project_root(selected.clone(), async {
                        assert_eq!(member_workspace_binding(None, synchronous), expected);
                    }),
                )
                .await;
            }
        }
    }

    #[tokio::test]
    async fn team_worktree_distinguishes_absence_from_setup_failure() {
        use crate::projects::ProjectStore;
        use crate::scope::{ScopeAttribution, ScopeId};

        let projects = ProjectStore::new(rusqlite::Connection::open_in_memory().unwrap());
        let scope = |id: String| ScopeAttribution {
            owner_user_id: "alice".into(),
            scope: ScopeId::Project(id),
        };
        let missing = scope("unknown".into());
        assert!(
            provision_worktree(&projects, Some(&missing), false, "team-1", "task-1", None)
                .await
                .unwrap()
                .is_none()
        );
        assert!(team_worktree_source(&projects, None).unwrap().is_none());
        assert!(team_worktree_source(&projects, Some(&missing))
            .unwrap_err()
            .contains("lookup failed"));
        projects.create_schema().unwrap();
        assert!(team_worktree_source(&projects, Some(&missing))
            .unwrap_err()
            .contains("not found"));
        let roster_guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let unbound = projects.create("unbound", None, None).unwrap();
        assert!(team_worktree_source(&projects, Some(&scope(unbound.id)))
            .unwrap()
            .is_none());

        let directory = tempfile::tempdir().unwrap();
        let bound = projects
            .create("bound", None, Some(directory.path()))
            .unwrap();
        let bound_scope = scope(bound.id);
        assert!(team_worktree_source(&projects, Some(&bound_scope))
            .unwrap()
            .is_none());
        // A Git marker with no valid repository is a setup error, not absence.
        std::fs::create_dir(directory.path().join(".git")).unwrap();
        let subdirectory = directory.path().join("src");
        std::fs::create_dir(&subdirectory).unwrap();
        let nested = projects
            .create("nested", None, Some(&subdirectory))
            .unwrap();
        drop(roster_guard);
        assert!(team_worktree_source(&projects, Some(&scope(nested.id)))
            .unwrap_err()
            .contains("bind the checkout root"));
        assert!(provision_worktree(
            &projects,
            Some(&bound_scope),
            true,
            "team-1",
            "task-1",
            None
        )
        .await
        .unwrap_err()
        .contains("team worktree: resolve commit: "));
        directory.close().unwrap();
        assert!(team_worktree_source(&projects, Some(&bound_scope))
            .unwrap_err()
            .contains("resolve project checkout"));
    }

    #[test]
    fn task_run_metadata_does_not_pin_a_mode() {
        let m = task_run_metadata("t1", "task-9", None, TaskMode::default());
        assert!(!m.contains_key(crate::config::types::policies::MODE_SESSION_KEY));
        assert!(!m.contains_key("task_execution_mode"));
        assert!(!m.contains_key("inherited_session_mode"));
        assert_eq!(m.get("busy_input_mode").map(String::as_str), Some("queue"));
        assert_eq!(m.get("team_id").map(String::as_str), Some("t1"));
        assert_eq!(m.get("task_id").map(String::as_str), Some("task-9"));
        assert!(
            !m.contains_key(crate::agents::thinking::THINK_LEVEL_SESSION_KEY),
            "an undeclared effort must not write a think-level key"
        );
    }

    #[test]
    fn native_metadata_keeps_declared_and_inherited_modes_separate() {
        use crate::config::types::policies::SessionMode;
        let mode = TaskMode {
            declared: Some(SessionMode::Design),
            inherited: Some(SessionMode::Code),
        };
        let m = task_run_metadata("t1", "task-9", None, mode);
        assert_eq!(m["task_execution_mode"], "design");
        assert_eq!(m["inherited_session_mode"], "code");
        assert!(!m.contains_key("execution_mode"));
    }

    /// The per-step `effort` override still rides the same metadata map.
    #[test]
    fn task_run_metadata_carries_a_declared_think_level() {
        let m = task_run_metadata("t1", "task-9", Some("high"), TaskMode::default());
        assert_eq!(
            m.get(crate::agents::thinking::THINK_LEVEL_SESSION_KEY)
                .map(String::as_str),
            Some("high")
        );
    }

    /// MU4-03: the interactive path (`team_delegate`) reaches
    /// `task_run_metadata` with the leader run's task-locals alive, so the
    /// attribution triple must be stamped into the metadata — `run_loop`
    /// rebuilds the run's scope from `request.metadata` and nothing else.
    #[tokio::test]
    async fn task_run_metadata_stamps_the_attribution_triple_under_a_live_scope() {
        let attr = crate::scope::ScopeAttribution::personal("u-bob");
        let m = crate::scope::with_scope(
            Some(attr),
            crate::scope::with_room_author(Some("u-bob".to_string()), async {
                task_run_metadata("t1", "task-9", None, TaskMode::default())
            }),
        )
        .await;
        let expected = crate::scope::scope_from_metadata(&m)
            .expect("scope pair must be stamped into the metadata");
        assert_eq!(expected.owner_user_id, "u-bob");
        assert_eq!(
            m.get(crate::gateway::execution_engine::AUTHOR_USER_KEY)
                .map(String::as_str),
            Some("u-bob"),
            "the room author must ride the metadata — with_request_scope seeds it from this key alone"
        );
    }

    /// A call with no live task-locals (a Legacy dispatcher task, or any
    /// caller outside a run) stamps nothing — byte-identical to the pre-fix
    /// behaviour.
    #[test]
    fn task_run_metadata_without_a_caller_stamps_nothing() {
        let m = task_run_metadata("t1", "task-9", None, TaskMode::default());
        assert!(crate::scope::scope_from_metadata(&m).is_none());
        assert!(!m.contains_key("caller_role"));
        assert!(!m.contains_key(crate::gateway::execution_engine::AUTHOR_USER_KEY));
    }

    /// N1 (HIGH), end to end through the production seams: a dispatcher task
    /// that Bob (member) authored in Alice's (admin) room is resolved at claim
    /// time, launched through `spawn_under_authority`, and inside it
    /// `task_run_metadata` stamps Bob as a MEMBER and the agent's
    /// `allowed_users` fence sees Bob — not "no actor", which it admits
    /// unconditionally. Mutation target: drop `reestablish` in
    /// `spawn_under_authority` and every assertion below goes red.
    #[tokio::test]
    async fn a_member_authored_dispatcher_task_runs_as_the_member_and_the_agent_fence_refuses_it() {
        use crate::gateway::security::store::{SecurityStore, UserRole};
        use crate::scope::authority::{resolve_with, FireAuthority, FireSubject};

        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("u-alice", "Alice", UserRole::Admin)
            .unwrap();
        users.create_user("u-bob", "Bob", UserRole::Member).unwrap();
        let room = crate::scope::ScopeId::Project("p-room".into()).render();
        let FireAuthority::Granted(granted) = resolve_with(
            Some(&users),
            &FireSubject {
                owner: Some("u-alice"),
                scope: Some(&room),
                author: Some("u-bob"),
                carried_role: None,
            },
        ) else {
            panic!("an active member author must be Granted");
        };

        let (metadata, admitted) = crate::teams::dispatcher::schedule::spawn_under_authority(
            Some(granted.carried()),
            async {
                let m = task_run_metadata("t1", "task-9", None, TaskMode::default());
                // The same expression the Agent arm of `execute_member_task`
                // evaluates (runner.rs, "The agent axis" block).
                let allowed = vec!["u-alice".to_string()];
                let actor = crate::gateway::visibility::ambient_actor();
                let admitted = crate::config::types::agent_admits_user(
                    Some(allowed.as_slice()),
                    actor.as_deref(),
                );
                (m, admitted)
            },
        )
        .await
        .unwrap();

        assert_eq!(
            metadata.get("caller_role").map(String::as_str),
            Some("member"),
            "the member run must carry the member ceiling, not the operator default"
        );
        assert_eq!(
            metadata
                .get(crate::gateway::execution_engine::AUTHOR_USER_KEY)
                .map(String::as_str),
            Some("u-bob")
        );
        assert_eq!(
            crate::scope::scope_from_metadata(&metadata).map(|a| a.owner_user_id),
            Some("u-alice".to_string()),
            "the session row is the ROOM's, not NULL/NULL adopted by the operator"
        );
        assert!(
            !admitted,
            "an agent whose allowed_users names only Alice must refuse Bob's task"
        );
    }
}

#[cfg(test)]
mod acp_tests {
    use super::*;
    use crate::gateway::execution_adapter::ExecutionAdapter;
    struct UnusedExecution;
    #[async_trait::async_trait]
    impl ExecutionAdapter for UnusedExecution {
        async fn execute(
            &self,
            _: crate::gateway::execution_engine::RunRequest,
            _: Arc<crate::gateway::agent_instance::AgentInstance>,
            _: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            panic!("ACP must route through manager")
        }
        async fn cancel(&self, _: &str) -> Result<(), ExecutionError> {
            unreachable!()
        }
        async fn get_status(&self, _: &str) -> Option<crate::gateway::execution_engine::RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }
    fn member_context(directory: &std::path::Path) -> GatewayContext {
        use crate::gateway::session_store::sqlite_backend::{
            SqliteSessionStore, SqliteSessionStoreConfig,
        };
        let store = SqliteSessionStore::new(SqliteSessionStoreConfig {
            db_path: directory.join("sessions.db"),
            ..Default::default()
        })
        .unwrap();
        GatewayContext::new(
            Arc::new(store),
            Arc::new(crate::gateway::AgentRegistry::new()),
            Arc::new(UnusedExecution),
            Arc::new(crate::gateway::inter_agent_policy::AgentToAgentPolicy::permissive()),
        )
    }

    #[tokio::test]
    async fn explicit_acp_mode_rejected_before_adapter_lookup() {
        use crate::config::types::policies::SessionMode;
        let directory = tempfile::tempdir().unwrap();
        let context = member_context(directory.path());
        let target = MemberDispatchTarget::AcpSession {
            agent_id: "member".into(),
            harness_id: "external".into(),
            cwd: directory.path().to_string_lossy().into_owned(),
            session_name: None,
        };
        for (declared, expected) in [
            (Some(SessionMode::Code), "execution_mode"),
            (None, "acp manager not configured"),
        ] {
            let outcome = execute_member_task(
                &context,
                &target,
                "team",
                "task",
                "hello".into(),
                "run".into(),
                3,
                None,
                None,
                None,
                TaskMode {
                    declared,
                    inherited: Some(SessionMode::Design),
                },
                None,
            )
            .await;
            assert_eq!(outcome.status, MemberRunStatus::Failed);
            assert!(outcome.error.unwrap().contains(expected));
        }
    }

    #[tokio::test]
    #[cfg(unix)]
    async fn disabled_acp_team_member_never_starts_harness() {
        let directory = tempfile::tempdir().unwrap();
        let marker = directory.path().join("started");
        let entry = crate::config::types::acp::AcpAdapterEntry {
            executable: Some("/bin/sh".into()),
            args: vec!["-c".into(), format!("touch '{}'; exit 1", marker.display())],
            enabled: true,
            timeout_seconds: 1,
            trust_level: crate::config::types::acp::TrustLevel::Disabled,
            ..Default::default()
        };
        let manager = Arc::new(crate::acp::manager::AcpAdapterManager::from_entries(
            std::collections::HashMap::from([("blocked".into(), entry)]),
        ));
        let context = member_context(directory.path()).with_acp_manager(manager);
        let outcome = execute_acp_member_task(
            &context,
            "member",
            "blocked",
            directory.path().to_str().unwrap(),
            None,
            "team",
            "task",
            "dispatch-1",
            "hello".into(),
            3,
        )
        .await;
        assert_eq!(outcome.status, MemberRunStatus::Failed);
        assert!(!marker.exists(), "disabled team harness launched");
        assert!(outcome.error.unwrap().contains("harness_denied"));
    }
}

#[cfg(test)]
mod execution_lifecycle_tests {
    use super::*;
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn collaboration_round1_member_cleanup_is_part_of_drain() {
        struct Cleanup(
            tokio::sync::mpsc::UnboundedSender<()>,
            std::sync::mpsc::Receiver<()>,
        );
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = self.0.send(());
                let _ = self.1.recv();
            }
        }
        let tracker = tokio_util::task::TaskTracker::new();
        let (entered, mut cleaning) = tokio::sync::mpsc::unbounded_channel();
        let (release, wait) = std::sync::mpsc::channel();
        let cleanup = Cleanup(entered, wait);
        let execution = spawn_execution(Some(&tracker), async move {
            let _cleanup = cleanup;
            std::future::pending::<()>().await;
        });
        drop(execution);
        cleaning.recv().await.unwrap();
        tracker.close();
        let drain = tracker.wait();
        tokio::pin!(drain);
        let blocked = futures::poll!(&mut drain).is_pending();
        release.send(()).unwrap();
        drain.await;
        assert!(blocked);
    }
}
