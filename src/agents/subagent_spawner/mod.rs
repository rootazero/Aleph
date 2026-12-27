//! Subagent spawner — Harness-based sub-agent execution.
//!
//! Replacement for the legacy pre-Harness `run_subagent` entry point.
//! The spawner takes a `SpawnerBase` (shared session/tools/provider)
//! plus a `SpawnRequest` (`agent_def`, task, model, timeout, cancel), builds a
//! child ephemeral `SessionKey`, assembles a `HarnessDeps` bundle with the
//! agent's system prompt and `max_iterations` + a tool service wrapped in
//! `AllowlistToolService`, seeds the task as a `UserMessage`, runs
//! `AgentHarness::run` under `tokio::time::timeout` + `catch_unwind` for
//! timeout + panic isolation, then walks the child session event log to
//! synthesize a `LoopRunResult`.
//!
pub(crate) mod fork;

use std::panic::AssertUnwindSafe;

use crate::sync_primitives::Arc;

use futures::FutureExt;
use tokio_util::sync::CancellationToken;

use crate::agents::allowlist_tool_service::AllowlistToolService;
use crate::agents::runtime::LoopRunResult;
use crate::agents::AgentDef;
use crate::harness::agent::AgentHarness;
use crate::harness::callback::NoopHarnessCallback;
use crate::harness::chain_context::ChainContext;
use crate::harness::deps::HarnessDeps;
use crate::memory::extensions::MemoryExtensionRegistry;
use crate::memory::store::raw_memory::RawMemoryStore;
use crate::orchestrator::dispatch::TerminateReason;
use crate::providers::AiProvider;
use crate::routing::session_key::SessionKey;
use crate::session::events::{now_ms, MessageContent, SessionEvent, TurnTrigger};
use crate::session::service::{SessionId, SessionService};
use crate::thinker::prompt_builder::{PromptBuilder, PromptConfig};
use crate::tools::service::ToolService;

/// How long a timed-out child may take to close its in-flight calls before its
/// run is dropped. Longer than the harness's own wait for an aborting group.
pub(crate) const CHILD_TIMEOUT_GRACE_SECS: u64 = 10;

/// Shared infrastructure shared by all sub-agent spawns in a given
/// orchestration context (session actor, parent tool service,
/// provider, and the parent's chain context).
#[derive(Clone)]
pub struct SpawnerBase {
    /// The same boot-mounted sandbox factory used by the main prompt.
    /// Boot-mounted execution boundary used for the child prompt projection.
    pub sandbox_factory: Option<crate::orchestrator::SandboxFactory>,
    /// Shared session service (same actor as the parent).
    pub session: Arc<dyn SessionService>,
    /// The parent's tool service. The spawner decorates this with an
    /// `AllowlistToolService` gated on `AgentDef.is_tool_allowed`.
    pub parent_tools: Arc<dyn ToolService>,
    /// Provider used for LLM calls. The spawner wraps this with a
    /// `ModelOverrideProvider` when `SpawnRequest.model` is set.
    pub provider: Arc<dyn AiProvider>,
    /// The parent's chain context. The spawner derives a child via
    /// `ChainContext::child()`.
    pub chain: ChainContext,
    /// Spec 1 G2 — when set, the spawner emits a `RawMemory(Delegation)`
    /// row after a successful spawn so `CompressionService` can distil
    /// LESSON-flavoured notes for the parent agent's long-term memory.
    /// The pre-phase7 A2A path emits the same row from `a2a/sub_agent.rs`;
    /// this field plugs the gap on the post-phase7 intra-process path.
    pub raw_memory_writer: Option<Arc<dyn RawMemoryStore>>,
    /// Optional capture-filter registry threaded into the delegation emit.
    pub capture_registry: Option<Arc<MemoryExtensionRegistry>>,
    pub memory_runtime: Option<std::sync::Weak<crate::memory::runtime::MemoryRuntime>>,
    /// Parent agent identity stamped onto the emitted `RawMemory` row.
    /// `None` falls back to `"default"` to match the A2A path's behaviour.
    pub parent_agent_id: Option<String>,
    /// Parent session id — when set, the row is tagged with it so
    /// `notes` can correlate the lesson with the originating session.
    pub parent_session_id: Option<String>,
    /// Stage 5a (#9) — parent's guardrail registry. Inherited by the
    /// subagent so sub-runs enforce the same Input/Output/ToolCall checks
    /// as the spawning harness. `None` for harness instances without a
    /// configured registry.
    pub guardrails: Option<Arc<crate::guardrails::GuardrailRegistry>>,
    /// Stage A (P1) — stall watchdog config from `[stability]`. `None` when
    /// `stall_timeout_secs` is unset.
    pub stall_config: Option<crate::harness::StallConfig>,
    /// Stage A (P1) — bounded consecutive-failure cap from `[stability]`.
    pub consecutive_failure_cap: Option<usize>,
    /// Stage A (P1) — per-turn wall-clock timeout from `[stability]`.
    pub turn_timeout: Option<std::time::Duration>,
    /// The sink the child's harness loop (and its worktree / MCP-scope
    /// lifecycle) emits into. In production it ends at the subagent boundary:
    /// it never reaches the parent run's `agent_trace` mirror or the parent's
    /// persisted trace (`gateway/execution_engine/run_trace_sinks.rs`).
    pub trace_sink: Option<Arc<dyn crate::harness::TraceSink>>,
    /// The sink the child's `MeteringProvider`s emit into — `ProviderUsage`
    /// and `CacheHealthDegraded`, the accounting events. In production this is
    /// the parent run's own chain, so a child's spend is persisted under the
    /// parent's task and counted by `teams.usage` and the doctor. `None`
    /// records the child's spend nowhere.
    pub accounting_sink: Option<Arc<dyn crate::harness::TraceSink>>,
    /// P3 Stage I — shared plugin-registry handle. Used by `McpScope::provision`
    /// for per-agent MCP scope lookups (validated + snapshotted under a read
    /// guard at provision time). `None` means MCP scope is disabled (legacy
    /// callers + tests with no `mcp_servers`); a non-empty
    /// `agent_def.mcp_servers` will fail-loud if this is `None`.
    pub plugin_registry:
        Option<Arc<tokio::sync::RwLock<crate::extension::registry::PluginRegistry>>>,
    /// A2 — global cap on concurrently-running subagent spawns. `None` skips
    /// the cap (direct test callers); `Some(_)` makes `spawn()` acquire a
    /// permit held for the child's full lifetime.
    pub subagent_semaphore: Option<Arc<tokio::sync::Semaphore>>,
    /// B15 — the runner's boot-time `[execution] max_iterations`, inherited so a
    /// child whose `AgentDef` declares no cap still gets one. `None` falls
    /// through to `FALLBACK_MAX_ITERATIONS` inside `resolve_max_iterations`;
    /// either way the child loop is never left uncapped (the main path's
    /// "the harness loop is never left uncapped" invariant, `harness_bridge`).
    pub default_max_iterations: Option<usize>,
    /// The runner's `[tool_service] parallel_tool_concurrency`, inherited so
    /// the child's Act-phase cap matches the operator's configured value —
    /// including 0/1, which DISABLES the parallel fast path. `None` (tests /
    /// legacy callers) falls back to the config default.
    pub parallel_tool_concurrency: Option<usize>,
    /// The runner's `[context_budget]` config, inherited so the child gets its
    /// OWN budget + compactor + preflight pipeline. `None` (tests / legacy
    /// callers / `[context_budget]` disabled) leaves the child unmanaged,
    /// matching the main harness under the same config.
    ///
    /// The config travels, never a built `ContextBudget`: the instance carries
    /// per-run calibration and circuit-breaker counters that must not be shared
    /// between the parent and a child (nor between two concurrent children).
    pub context_budget_config: Option<crate::context::budget::ContextBudgetConfig>,
    /// The parent runner's per-run budget refiner, used to re-key the child's
    /// **prompt** budget onto the model it will actually run on (`resolved_
    /// model` below) exactly as the main loop re-keys its own every run.
    /// `None` (tests / legacy callers) keeps the chain-minimum derivation.
    pub context_budget_refiner: Option<crate::orchestrator::deps_builder::ContextBudgetRefiner>,
    /// The parent runner's configured per-provider context-window override,
    /// fed to [`Self::context_budget_refiner`] exactly as the main loop feeds
    /// its own refinement.
    pub primary_context_window: Option<u32>,
    /// The parent runner's cheap-tier summarization provider. Handed to the
    /// child's `ContextCompactor` so its side-channel summarization bills the
    /// operator's flash sibling, not the main reasoning model. `None` keeps the
    /// child summarizing on its own LLM.
    pub cheap_summary_provider: Option<Arc<dyn AiProvider>>,
    /// The parent runner's verifier chain, shared with the child so a
    /// subagent that enters a tool-call death loop is caught by the same
    /// structural watchdog as the parent (ToolLoopVerifier, StopHookVerifier,
    /// etc.). `None` keeps the child on the legacy no-verifier path —
    /// matching pre-2026-09 behaviour but explicitly opted-in rather than
    /// the silent default of `verifier_chain: None` that this audit fixed.
    pub verifier_chain: Option<Arc<crate::verification::VerifierChain>>,
}

/// Per-spawn configuration. All lifetimes are scoped to a single `spawn` call.
pub struct SpawnRequest<'a> {
    /// Agent definition (id, `allowed_tools`, `max_iterations`, …).
    pub agent_def: &'a AgentDef,
    /// Task description — seeded as the child's first `UserMessage`.
    pub task: &'a str,
    /// Optional summary of the parent's context. When set, prefixed to the
    /// task with a "## Context from parent agent" header (matches legacy
    /// `run_subagent` behaviour).
    pub context_summary: Option<&'a str>,
    /// Explicit model override. If absent, the child uses the provider's
    /// native model selection or the session-level resolution owned by the
    /// caller.
    pub model: Option<&'a str>,
    /// Hard wall-clock timeout for the entire run.
    pub timeout_secs: u64,
    /// Cancellation token observed between turns by the harness.
    pub cancel: CancellationToken,
    /// Per-call override of where the child's starting context comes from.
    ///
    /// `None` — every caller that predates the knob — falls back to
    /// `agent_def.context_mode`, so those paths are byte-identical to before.
    pub spawn_context: Option<crate::agents::SpawnContext>,
    /// The parent transcript a `context=fork` spawn copies from, captured once
    /// per tool call by the caller. Required when `spawn_context` is
    /// [`crate::agents::SpawnContext::Fork`]; ignored otherwise. See
    /// `fork::ForkSource` for why the caller captures it rather than the
    /// spawner.
    pub fork_source: Option<fork::ForkSource>,
    /// Strict isolation mode (P3 Stage H). `None` = inherit parent's
    /// `HarnessDeps` (legacy / default). `Some(IsolationMode::Worktree)`
    /// will provision a detached-HEAD git worktree in Task 9.
    pub isolation: Option<crate::agents::IsolationMode>,
    /// Welded strategy `<strategy>` body inherited from the parent run.
    /// Injected into the inline `PromptBuilder` so the spawned agent shares
    /// the run-global strategy. `None` keeps the child prompt byte-identical.
    pub strategy: Option<&'a str>,
    /// Parent workflow for the child prompt. The parent service supplies the tool view.
    pub session_mode: Option<crate::config::types::policies::SessionMode>,
    /// The caller's stable handle for this child, when it has one. Becomes the
    /// child's ephemeral session id (see `ephemeral_for`), which is what makes
    /// the durable `SubagentSpawned` / `SubagentReturned` pair addressable by
    /// the id the caller already holds.
    ///
    /// Set by the background `subagent` tool, whose `request_id` is the only
    /// handle the model ever sees. `None` for foreground / synchronous spawns:
    /// they deliver their result inline and have no id to correlate on, so the
    /// child key stays a bare nonce.
    ///
    /// **Do not** try to recover this correlation positionally from the parent
    /// log instead. A single turn can spawn several background children, so
    /// their `SubagentSpawned` events share a `turn_id` and cannot be told
    /// apart — the same parallel-batch ambiguity that broke the session-log
    /// scan `scoped::dispatch` replaced with an ambient call identity.
    pub request_id: Option<&'a str>,
}

/// The environment envelope a spawned sub-agent is given about *itself*.
///
/// # What was missing
///
/// A sub-agent's prompt threaded no [`ResolvedContext`] at all, so every layer
/// that reads one stayed silent: no `<environment_context>` (no cwd, no repo,
/// no branch, no model, no wall-clock), no `## Operating Envelope` (no
/// writable roots, no network posture), no sandbox posture in
/// `## Security & Constraints`. A child that runs `bash`, edits files and
/// browses a repo was told none of it — while the parent, running the same
/// tools against the same tree, was told all of it. The two hand-welds this
/// module still performs (`<strategy>` and the session-mode line) are the
/// scar tissue: both exist only because there was no resolved context for the
/// layers that own those facts to read.
///
/// # Why each field is set the way it is
///
/// * **`cwd`** — the worktree path for an isolated child (its exec tools use
///   that trusted root with the mounted OS sandbox), otherwise whatever
///   [`current_exec_workspace`](crate::sandbox::context::current_exec_workspace)
///   reports *at this point in the child's own call stack* — which is the same
///   value its `WorkspaceSandbox` will read when it jails a command. Reading
///   it here rather than accepting it as a parameter is the point: the two
///   cannot disagree, whatever the caller believes.
///
///   A detached background child used to reach this with nothing to report
///   (`EXEC_WORKSPACE` is a `tokio::task_local` and does not survive
///   `tokio::spawn`), and it was not only the prompt that suffered — its
///   sandbox jailed to an empty `workspaces/<hash>` directory too, so the
///   silence was accurate. [`crate::scope::CarriedAttribution`] now carries
///   the root across that spawn, so such a child both names and executes in
///   its parent's authorised root. When the value is genuinely absent (a
///   caller outside any run) the envelope still states **no** cwd: naming the
///   daemon's directory would recreate the exact defect the 2026-07-26 round
///   removed from the main path — a prompt that advertises a directory no tool
///   call lands in, followed by the model addressing absolute paths into it
///   and being refused by the jail. Silence is the only honest third answer,
///   which is why [`RuntimeContext::working_dir`] is an `Option`.
/// * **`parent` / `run_id`** — the first production writers either field has
///   ever had. Both were added with a renderer, a doc comment and tests on
///   both ends, and no producer, so `<parent kind="subagent">` and
///   `- Run id:` could not appear for any input. The parent session id lets a
///   child say *whose* explore run it is; the request id is the only handle
///   the model itself ever sees for a background spawn, so it is the one that
///   makes "this task of mine" addressable back to the parent.
/// * **`sandbox_summary`** — only for a worktree-isolated child, where this
///   module owns the sandbox and therefore knows the posture. A non-isolated
///   child inherits the parent's tool service and this function has no handle
///   on that sandbox; guessing one would put a posture in the prompt that the
///   gate does not enforce.
/// * **`session_mode` / `strategy`** — deliberately left unset even though the
///   caller knows both, because this module still welds them in by hand with
///   their own sub-agent-specific wording. Setting them here as well would
///   state each fact twice, which is the rule (§2.3 ③, one question one voice)
///   this whole round is enforcing elsewhere.
/// * **`approval_tier`** — asked of the enforcer, not derived. A child gets
///   no tool service of its own: it runs on the parent's
///   `ScopedToolService` (`parent_view_for_children`), which carries the tier
///   and the very same `PlanGate` `Arc`, so every call the child makes meets
///   the gate that would have met the parent's. `ToolService::enforced_exec_tier`
///   asks that object the identical question its own gate asks
///   (`effective_exec_tier`) — which is why this is not the "second
///   derivation that could disagree with the gate" an earlier round declined
///   to write, and why it is read here rather than snapshotted at spawn time:
///   a human releasing the plan gate mid-turn changes the answer, and the
///   child's prompt is built after that.
///
///   `None` (no tier wired — tests, direct callers) still states nothing.
///   The tier that made this load-bearing is
///   [`ExecTier::Plan`](crate::config::types::policies::ExecTier::Plan): it is
///   the one tier that REFUSES rather than asks, `subagent` is deliberately
///   reachable under it so a plan for a large codebase can be researched by
///   delegation, and a child told nothing spends its whole iteration budget
///   discovering by refusal what one sentence states.
fn child_environment_context(
    model: &str,
    worktree: Option<&std::path::Path>,
    parent_session_id: Option<&str>,
    request_id: Option<&str>,
    approval_tier: Option<crate::config::types::policies::ExecTier>,
) -> crate::thinker::context::ResolvedContext {
    use crate::thinker::context::EnvelopeParent;
    use crate::thinker::runtime_context::RuntimeContext;
    use crate::thinker::{InteractionManifest, InteractionParadigm};

    // Background: a sub-agent has no channel, no human watching its stream,
    // and no interactive rendering surface. It is the paradigm the harness
    // bridge already falls back to when no channel manifest is supplied.
    let paradigm = InteractionParadigm::Background;
    let mut ctx = crate::thinker::context::ContextAggregator::resolve(
        &InteractionManifest::new(paradigm),
        &crate::thinker::security_context::SecurityContext::for_paradigm(paradigm),
    );

    let cwd = worktree
        .map(std::path::Path::to_path_buf)
        .or_else(crate::sandbox::context::current_exec_workspace);
    ctx.runtime_context = Some(match cwd {
        Some(dir) => RuntimeContext::collect_in(model, Some(&dir)),
        None => RuntimeContext::collect_detached(model),
    });

    ctx.envelope_parent = parent_session_id
        .filter(|id| !id.is_empty())
        .map(|id| EnvelopeParent {
            kind: "subagent".to_string(),
            id: id.to_string(),
        });
    ctx.run_id = request_id
        .filter(|id| !id.is_empty())
        .map(std::string::ToString::to_string);
    ctx.approval_tier = approval_tier;

    // A delegated child inside a project room is in the SAME room as its
    // parent: `RoomRosterLayer` sits in the pipeline both paths run, and the
    // scope this resolves from is one of the task-locals
    // [`crate::scope::CarriedAttribution`] already carries across every spawn.
    // Until 2026-08-25 nothing on this path read it, so the layer rendered
    // nothing here forever — no error, no red test, just a child that cannot
    // name a teammate.
    //
    // Read live rather than snapshotted at the call site for the reason
    // `approval_tier` is: `project_manage(action='member_add')` can change the
    // answer while the parent turn is still running, and this function runs
    // after that. Personal and org scopes resolve to `None`, which keeps every
    // single-human deployment's prompt byte-identical.
    ctx.room_roster = crate::thinker::layers::ambient_room_roster_line();
    ctx
}

fn worktree_source(
    parent: Option<&crate::sandbox::context::ExecWorkspace>,
    project_root: Option<std::path::PathBuf>,
    selection: Option<crate::projects::SelectedDirectory>,
    authorized_task: Option<&crate::projects::SelectedDirectory>,
) -> Result<crate::projects::SelectedDirectory, String> {
    use crate::projects::SelectedDirectory;
    if let Some(crate::sandbox::context::ExecWorkspace::OwnedWorktree(handle)) = parent {
        let (cwd, _) = handle
            .checked_directories()
            .map_err(|e| format!("sub-agent failed: worktree directory: {e}"))?;
        return Ok(SelectedDirectory {
            project_root: handle.path().to_path_buf(),
            cwd,
        });
    }
    let cwd = project_root
        .or_else(|| parent.map(|binding| binding.root().to_path_buf()))
        .ok_or_else(|| "sub-agent failed: worktree requires a trusted checkout".to_string())?;
    let source = selection.unwrap_or_else(|| SelectedDirectory {
        project_root: cwd.clone(),
        cwd: cwd.clone(),
    });
    if source.cwd != cwd || authorized_task.is_some_and(|task| task != &source) {
        return Err("sub-agent failed: worktree source changed".into());
    }
    // Ordinary directory selection discovers Git ancestors without
    // authorizing a checkout of them. Only a bound task may use one.
    if source.project_root != cwd && authorized_task.is_none() {
        return Err("sub-agent failed: worktree requires repository authorization".into());
    }
    Ok(source)
}

/// Build a child ephemeral session, run the harness, and synthesize the
/// `LoopRunResult` by walking the child session event log.
///
/// Errors:
///   * `"chain depth exceeded"` — the parent's `ChainContext::child()`
///     returned `None` (hit the recursion cap).
///   * `"Sub-agent timed out after Ns"` — the outer `tokio::time::timeout`
///     elapsed before `AgentHarness::run` returned.
///   * `"sub-agent panicked: …"` — the harness task panicked.
///   * `"sub-agent failed: …"` — any other harness / session / tool error.
pub(crate) type CompletionEffects = futures::future::BoxFuture<'static, Result<(), String>>;

pub(crate) struct RemoteChild {
    pub(crate) lease: crate::gateway::subagents::Lease,
    pub(crate) scope: aleph_protocol::subagents_provider::ChildScope,
    pub(crate) workflow: Option<crate::workflow::scheduler::DispatchGuard>,
    pub(crate) completion: Option<tokio::sync::oneshot::Sender<CompletionEffects>>,
}

pub async fn spawn(base: &SpawnerBase, req: SpawnRequest<'_>) -> Result<LoopRunResult, String> {
    let parent = crate::workflow::archive::WorkflowArchive::get(base.session.as_ref())
        .and_then(|archive| archive.caller());
    spawn_with_provider(base, req, None, parent.as_deref()).await
}

fn delegation_local_only(base: &SpawnerBase) -> bool {
    base.provider
        .as_failover_provider()
        .is_some_and(|chain| chain.delegation_local_only())
}

pub(crate) async fn spawn_with_provider(
    base: &SpawnerBase,
    req: SpawnRequest<'_>,
    mut remote: Option<RemoteChild>,
    archive_parent: Option<&str>,
) -> Result<LoopRunResult, String> {
    let local_only = delegation_local_only(base);
    let completion_target = remote.as_mut().and_then(|child| child.completion.take());
    let commit_lease = remote.as_ref().map(|child| child.lease.clone());
    // 1. Derive a child chain; fail early if the recursion cap is hit so
    //    callers see the same "depth exceeded" signal the legacy path used.
    let child_chain = base
        .chain
        .child()
        .ok_or_else(|| "chain depth exceeded".to_string())?;

    // A2 — reserve a concurrency permit; held until `spawn` returns.
    //
    // W10 — this acquire is a park, and a park that ignores the cancel token
    // sets this sub-agent's cancel latency to the total runtime of everything
    // ahead of it in the queue: a queued child kept running its parent's
    // cancel out for minutes with nothing observable happening. Criteria §3
    // ("a tool that parks must listen to the cancellation token") applies to
    // the queue wait exactly as it does to the run. `biased` so an
    // already-cancelled token wins the race against a free permit.
    //
    // The error string is byte-exact on purpose:
    // `background_tracker::lifecycle_from_outcome` matches
    // `"sub-agent failed: cancelled"` by EQUALITY (any looser match would
    // misclassify a tool message that merely mentions cancelling), so any
    // other wording here settles the node as `Failed` instead of `Cancelled`.
    let _permit = match base.subagent_semaphore.as_ref() {
        Some(sem) => {
            let sem = sem.clone();
            let permit = tokio::select! {
                biased;
                () = req.cancel.cancelled() => {
                    return Err("sub-agent failed: cancelled".to_string());
                }
                permit = sem.acquire_owned() => permit
                    .map_err(|e| format!("sub-agent failed: subagent semaphore closed: {e}"))?,
            };
            if let Some(guard) = remote.as_ref().and_then(|child| child.workflow.as_ref()) {
                guard
                    .check_start(&req.cancel, req.timeout_secs)
                    .await
                    .map_err(|fault| terminal_error(fault, req.timeout_secs))?;
            }
            Some(permit)
        }
        None => None,
    };

    // P3 Stage H — provision worktree if requested. The handle is held in the
    // outer scope so Drop fires as a safety net on cancel/panic/timeout/error.
    // Explicit cleanup happens on the success path (after harness completes Ok).
    // Resolve the child tool snapshot before provisioning a worktree.
    let mcp_scope: Option<crate::extension::registrar::mcp_registrar::McpScope> = if !req
        .agent_def
        .mcp_servers
        .is_empty()
    {
        use crate::extension::registrar::mcp_registrar::McpScope;

        McpScope::check_inline_authority(req.agent_def)
            .map_err(|e| format!("sub-agent failed: mcp scope: {e}"))?;
        let registry = base.plugin_registry.as_ref().ok_or_else(|| {
                "sub-agent failed: mcp scope: SpawnerBase.plugin_registry is None but agent_def.mcp_servers is non-empty".to_string()
            })?;
        Some(
            crate::extension::registrar::mcp_registrar::McpScope::provision(
                req.agent_def,
                registry.clone(),
                base.trace_sink.clone(),
            )
            .await
            .map_err(|e| format!("sub-agent failed: mcp scope: {e}"))?,
        )
    } else {
        None
    };

    let worktree_handle = match req.isolation {
        Some(crate::agents::IsolationMode::Worktree) => {
            let parent = crate::sandbox::context::current_exec_workspace_binding();
            let selection = crate::projects::current_directory().map(|run| run.selection);
            let task = match crate::tools::fs_scope::current().and_then(|files| files.task_session)
            {
                Some(key) => Some(
                    crate::projects::resolve_current_worktree_origin(&key)
                        .await
                        .map_err(|e| format!("sub-agent failed: {e}"))?,
                ),
                None => None,
            };
            let source = worktree_source(
                parent.as_ref(),
                crate::projects::current_project_root(),
                selection,
                task.as_ref().map(|run| &run.selection),
            )?;
            let repo_root = source.project_root;
            let label = &req.agent_def.id;
            let commit = crate::sandbox::worktree::resolve_commit(&repo_root, "HEAD")
                .await
                .map_err(|e| format!("sub-agent failed: worktree commit: {e}"))?;
            let mut handle = crate::sandbox::worktree::create_at(
                &repo_root,
                &commit,
                label,
                base.trace_sink.clone(),
            )
            .await
            .map_err(|e| format!("sub-agent failed: worktree create: {e}"))?;
            handle
                .bind_directory(&source.cwd)
                .map_err(|e| format!("sub-agent failed: worktree directory: {e}"))?;
            if let Some(crate::sandbox::context::ExecWorkspace::OwnedWorktree(parent)) = parent {
                handle.retain_parent(parent);
            }
            Some(Arc::new(handle))
        }
        None => None,
    };

    // P3 Stage H deepening — when a worktree is provisioned, publish a per-run
    // `FsScope` so the FILE tools (file_read / file_write / file_edit /
    // apply_patch / file_ops) resolve inside the worktree too, not just bash:
    // relative paths anchor at the worktree root and parent-repo absolute
    // paths are rebased into the checkout. Both ends are canonicalized so the
    // remap survives symlinked tmpdirs (macOS `/var` → `/private/var`).
    let exec_workspace = worktree_handle
        .as_ref()
        .map(crate::sandbox::WorktreeHandle::exec_workspace)
        .or_else(crate::sandbox::context::current_exec_workspace_binding);
    let fs_scope = match exec_workspace.as_ref() {
        Some(crate::sandbox::context::ExecWorkspace::OwnedWorktree(handle)) => {
            let checkout = Arc::clone(handle);
            let (wt, repo) = tokio::task::spawn_blocking(move || checkout.checked_directories())
                .await
                .map_err(|e| format!("sub-agent failed: worktree directory check: {e}"))?
                .map_err(|e| format!("sub-agent failed: worktree directory: {e}"))?;
            let mut files = crate::tools::fs_scope::FsScope::worktree(wt, repo);
            files.task_session =
                crate::tools::fs_scope::current().and_then(|scope| scope.task_session);
            Some(files)
        }
        _ => None,
    };

    let run_body = async {
        // 2. Unique ephemeral session key for this sub-agent.
        let child_id = ephemeral_for(&req.agent_def.id, req.request_id);
        let turn = uuid::Uuid::new_v4();
        // Register before attach or fork seeding. Only the child's own turn
        // can contribute events, even when a fork copies a full parent log.
        let mut archive = crate::workflow::archive::WorkflowArchive::get(base.session.as_ref());
        if let Some(candidate) = archive {
            if !candidate
                .register(
                    base.parent_session_id.as_deref().unwrap_or_default(),
                    req.request_id,
                    archive_parent,
                    &child_id,
                    &turn,
                )
                .await
                .map_err(|e| format!("sub-agent failed: archive registration: {e}"))?
            {
                archive = None;
            }
        }

        // 3. Attach the child session and seed the initial Turn + UserMessage.
        //    Any failure here surfaces immediately — the harness never runs.
        base.session
            .attach(child_id.clone())
            .await
            .map_err(|e| format!("sub-agent failed: attach session: {e}"))?;

        // 3a. Resolve where this child's starting context comes from. The
        //     call's explicit choice wins; otherwise the agent definition's
        //     declared default — which is what every pre-knob caller gets, so
        //     their behaviour is unchanged.
        let spawn_context = req.spawn_context.unwrap_or_else(|| {
            crate::agents::SpawnContext::from_context_mode(&req.agent_def.context_mode)
        });

        // 3b. Build the agent-scoped system prompt.
        //
        //     Moved AHEAD of session seeding (it used to sit at step 4) because
        //     a fork's size ceiling is "the child's compaction warning line
        //     minus whatever the system block already occupies", and that
        //     second term is knowable exactly here. Sizing the fork against the
        //     whole window instead would seed a child that compacts on its
        //     first Think — paying an LLM to summarise history we just paid to
        //     copy. Pure function of `req` / `base`, so the move is safe.
        //
        //     `PromptBuilder::with_agent` pulls in the AgentRoleLayer;
        //     `build_system_prompt_parts(&[])` is fine — tool schemas are delivered
        //     via native tool_use, not the prompt. The descended `child_chain`
        //     is passed in so `ChainContextLayer` can tell the spawned agent it
        //     is nested and how much delegation budget remains.
        let resolved_model: Option<String> = req.model.map(str::to_string);
        // An agent's own `token_budget` (frontmatter) caps the child's context
        // window. The cap can only LOWER the window the model / operator
        // config allows — never raise it past what the serving model
        // accepts. Before this the field was parsed, validated and displayed
        // but never reached the loop, so an author's declared budget was inert.
        let agent_token_budget = req.agent_def.token_budget.map(u64::from);
        let token_budget = base.context_budget_config.as_ref().map_or_else(
            crate::thinker::prompt_budget::TokenBudget::default,
            |cfg| {
                // Re-key the chain-minimum budget onto the model this child
                // will actually run on — the same refinement the main loop
                // applies (runner_impl), so a child pinned to a narrow model
                // no longer inherits the wider chain budget. Unknown models
                // and missing refiners fall back to `cfg` unchanged (the
                // refiner's own conservative default).
                let refined = match (&base.context_budget_refiner, &resolved_model) {
                    (Some(refiner), Some(model)) => refiner.refine_for_serving_model(
                        cfg,
                        model,
                        base.provider.name(),
                        base.primary_context_window,
                    ),
                    _ => cfg.clone(),
                };
                let window = match agent_token_budget {
                    Some(cap) => refined.token_budget.min(cap),
                    None => refined.token_budget,
                };
                crate::thinker::prompt_budget::TokenBudget::from_context_window(window)
            },
        );
        // Seed the prompt token gate from the cross-run calibration
        // carry-over under the child's own model — the same factor the main
        // loop seeds its prompt gate with, so a model whose tokenizer the
        // char-ratio heuristic misjudges gets a gate calibrated to it here
        // too. Unknown / never-observed models stay at factor 1.0.
        let token_budget = match resolved_model
            .as_deref()
            .and_then(crate::orchestrator::harness_bridge::seeded_calibration_for_model)
        {
            Some(factor) => token_budget.with_estimate_factor(factor),
            None => token_budget,
        };
        let mut environment = child_environment_context(
            resolved_model.as_deref().unwrap_or(base.provider.name()),
            worktree_handle.as_ref().map(|h| h.execution_root()),
            base.parent_session_id.as_deref(),
            req.request_id,
            base.parent_tools.enforced_exec_tier(),
        );
        if let Some(factory) = base.sandbox_factory.as_ref() {
            let mounted = factory(&child_id.to_key_string())
                .map_err(|e| format!("sub-agent failed: sandbox handle: {e}"))?;
            environment.sandbox_summary = crate::sandbox::context::SESSION_ID
                .scope(child_id.clone(), async { mounted.summary() })
                .await;
        }
        let mut builder = PromptBuilder::new(PromptConfig {
            token_budget,
            ..PromptConfig::default()
        })
        .with_agent(req.agent_def.clone())
        .with_chain_context(child_chain.clone())
        .with_resolved_context(environment);
        if let Some(strategy) = req.strategy {
            builder = builder.with_strategy(strategy.to_string());
        }
        if let Some(mode) = req.session_mode {
            builder = builder.with_session_mode(mode);
        }
        // Split at the stable/dynamic boundary rather than handed over as one
        // undivided string. Everything the child now learns about *itself* —
        // cwd, model, hour, parent binding, run id, worktree — differs per
        // child, and an undivided block is cached (or not) whole: N members of
        // a fan-out would each write their own copy of the shared scaffold,
        // which is exactly the warmth `context=fork` exists to preserve.
        let system_prompt_parts = builder.build_system_prompt_parts(&[]);
        let system_prompt: String = system_prompt_parts
            .iter()
            .map(|p| p.content.as_str())
            .collect();

        // 3c. Fork: copy the parent's own recent transcript into the child
        //     BEFORE its task turn opens, so `build_prompt` — which walks the
        //     child log from index 0 exactly as it walks the parent's —
        //     reconstructs it through the same code path that produced it. That
        //     shared path is what makes the replay byte-identical, which is
        //     what makes the prefix cacheable.
        let fork_applied = match spawn_context {
            crate::agents::SpawnContext::Fork { turns } => {
                let parent_id = base
                    .parent_session_id
                    .as_deref()
                    .and_then(parent_session_id_of)
                    .ok_or_else(|| {
                        "sub-agent failed: context=fork has no parent session to fork from \
                         (this spawn site runs outside a conversation — use context=isolated \
                         or context=summary)"
                            .to_string()
                    })?;
                let source = req.fork_source.as_ref().ok_or_else(|| {
                    "sub-agent failed: context=fork reached the spawner with no captured \
                     parent transcript — the caller must snapshot it once per tool call \
                     (fork::snapshot) so every child of one fan-out forks the same instant"
                        .to_string()
                })?;
                let budget = fork::ForkBudget::for_child(
                    base.context_budget_config.as_ref(),
                    system_prompt.len(),
                    turns,
                )
                .ok_or_else(|| {
                    "sub-agent failed: context=fork cannot be sized — this run has context \
                     management off ([context_budget] enabled = false), or the child's system prompt already fills its \
                     window. Use context=isolated or context=summary."
                        .to_string()
                })?;
                fork::seed(
                    base.session.as_ref(),
                    &parent_id,
                    &child_id,
                    source,
                    &budget,
                )
                .await?
            }
            _ => None,
        };

        base.session
            .emit_event(
                &child_id,
                SessionEvent::TurnStarted {
                    turn_id: turn,
                    trigger: TurnTrigger::SubagentRequest,
                    at: now_ms(),
                },
            )
            .await
            .map_err(|e| format!("sub-agent failed: emit TurnStarted: {e}"))?;

        let mut effective_task = build_effective_task(req.context_summary, spawn_context, req.task);
        // The fork receipt rides on the same message as the task, so the child
        // reads what it is looking at and what it is being asked together —
        // rather than inferring an objective from a window that may start in
        // the middle of one.
        let mut task_offset = if matches!(spawn_context, crate::agents::SpawnContext::Summary) {
            effective_task.len() - req.task.len()
        } else {
            0
        };
        if let Some(note) = fork_applied.as_ref().and_then(fork::ForkPlan::receipt) {
            task_offset += note.len() + 2;
            effective_task = format!("{note}\n\n{effective_task}");
        }
        if let Some(archive) = archive {
            archive
                .task_range(&child_id, task_offset, req.task.len())
                .await
                .map_err(|e| format!("sub-agent failed: archive task range: {e}"))?;
        }
        base.session
            .emit_event(
                &child_id,
                SessionEvent::UserMessage {
                    turn_id: turn,
                    content: MessageContent {
                        text: effective_task,
                        blocks: Vec::new(),
                        thinking: None,
                        thinking_signature: None,
                    },
                    at: now_ms(),
                    synthetic: false,
                    author_user_id: None,
                },
            )
            .await
            .map_err(|e| format!("sub-agent failed: emit UserMessage: {e}"))?;

        // Emit SubagentSpawned to the parent session. durably-recovered
        // background sub-agents rely on this event reaching the session log
        // — silently dropping an emit failure would make `check_status` /
        // `wait` return "No background sub-agent found" after a restart, so
        // log the failure to at least make it diagnosable.
        let child_key = child_id.clone();
        let flow_name = req.agent_def.id.clone();
        if let Some(ref parent_str) = base.parent_session_id {
            if let Some(parent_id) = parent_session_id_of(parent_str) {
                if let Err(e) = base
                    .session
                    .emit_event(
                        &parent_id,
                        SessionEvent::SubagentSpawned {
                            attribution: crate::scope::current_scope(),
                            turn_id: turn,
                            child_id: child_key.clone(),
                            flow: flow_name.clone(),
                            at: now_ms(),
                        },
                    )
                    .await
                {
                    tracing::error!(
                        error = %e,
                        parent_id = %parent_id,
                        child_id = %child_key,
                        "subagent_spawner: SubagentSpawned emit_event failed; durable recovery may not find this sub-agent"
                    );
                }
            }
        }

        // 5. Resolve only the explicit model override; role definitions do
        // not supply a hidden model fallback.
        let llm: Arc<dyn AiProvider> = match resolved_model {
            Some(m) => Arc::new(crate::providers::ModelOverrideProvider::new(
                base.provider.clone(),
                m,
            )),
            None => base.provider.clone(),
        };
        // Stage J-pre: wrap with MeteringProvider so every LLM call from this
        // subagent emits a LoopTraceEvent::ProviderUsage labelled with the
        // subagent's agent_def.id (the top-level wrap site in
        // harness_bridge/runner_impl.rs now labels with its own `spec.agent`
        // for the same reason). Usage goes to the ACCOUNTING sink, not the
        // harness sink: a child's spend stays on the parent run's chain while
        // its loop events stop at the subagent boundary.
        let llm: Arc<dyn AiProvider> = Arc::new(crate::providers::MeteringProvider::new(
            llm,
            base.accounting_sink.clone(),
            req.agent_def.id.clone(),
        ));

        // 6. Wrap the parent's tool service with the allowlist gate.
        // P3 Stage I — if an McpScope was provisioned, layer its tools UNDER
        // AllowlistToolService so the allowlist gate remains the authority on
        // what the child harness can call.
        let agent_def_arc = Arc::new(req.agent_def.clone());
        let parent_tools_with_scope: Arc<dyn ToolService> = match mcp_scope.as_ref() {
            Some(scope) => Arc::new(crate::tools::mcp_scope_view::McpScopedToolService::new(
                base.parent_tools.clone(),
                scope.tools(),
            )),
            None => base.parent_tools.clone(),
        };
        let mut scoped_tools =
            AllowlistToolService::new(parent_tools_with_scope, agent_def_arc.clone());
        if archive.is_some() {
            scoped_tools = scoped_tools
                .with_guided_child(child_id.to_key_string(), turn.to_string())
                .await;
        }
        let scoped_tools: Arc<dyn ToolService> = Arc::new(scoped_tools);

        // B15 — the spawn path used to hand `AgentDef.max_iterations` straight
        // to `HarnessDeps`, where `None` means *unbounded* (deps.rs). The
        // built-in "default" role — where the model lands when it omits
        // `agent_type` — declares no cap, so such a child looped until the
        // wall-clock spawn timeout killed it and threw the whole run away with
        // an error string. An iteration cap instead fires the harness's
        // boundary grace turn, which returns a usable summary. Resolved through
        // `resolve_max_iterations` rather than a bare `.or(...)` so a
        // configured `0` (frontmatter or `[execution]`) can never degrade into
        // `Some(0)` = "die after one turn".
        let max_iter = Some(crate::orchestrator::harness_bridge::resolve_max_iterations(
            None,
            req.agent_def.max_iterations,
            base.default_max_iterations.unwrap_or(0),
        ));

        let (context_budget, context_compactor, context_fabric) = child_context_triple(
            base,
            &llm,
            &req.agent_def.id,
            &child_id,
            // rust-doctor-disable-next-line excessive-clone
            req.cancel.clone(),
            agent_token_budget,
        );

        // §3.2 overflow-tier parity: was `None`, so a subagent's oversized
        // tool results were truncated inline (the subagent then re-ran the
        // tool against truncated context). Reuse the same shared
        // `ToolResultStore` singleton the main harness falls back to
        // (`orchestrator::harness_bridge`), so large subagent results spill
        // to disk and the subagent can re-read the marker.
        //
        // Scope the *handle* like the two other seams do
        // (`tool_service_builder`, `harness_bridge::runner_impl`) — the
        // process-wide handle was unscoped, so a child's Layer-3 spills
        // landed outside every session directory and its own `ctx_search`
        // (which resolves scope from `turn_context::current_session_key()`)
        // could never find them. Failed safe, but the recall was dead.
        //
        // The key is the PARENT session, not `child_id`: a subagent runs its
        // tools through the parent's `ScopedToolService`, so both the
        // TURN_CONTEXT its `ctx_search` reads and the Layer-2 store its
        // individual results spill to are already parent-scoped. Scoping
        // Layer 3 to `child_id` would just move the artifacts to a third
        // directory nothing reads. No parent session (direct/test callers,
        // no ScopedToolService) → keep today's unscoped handle.
        let result_store = crate::tools::result_store::global_tool_result_store().map(|store| {
            base.parent_session_id.as_ref().map_or_else(
                || store.clone(),
                |sid| crate::tools::result_store::ToolResultStore::for_session(&store, sid.clone()),
            )
        });
        // Layer-3 per-turn aggregate budget — derive from `context_budget_config`
        // when the parent has one wired, otherwise fall back to the
        // process-wide singleton (mirrors the root runner's last-resort
        // branch). Without this, subagent tool results only see Layer 2
        // (per-message) caps; large bash/file outputs cannot spill to disk
        // and the subagent reads a truncated result.
        //
        // This run's handle measures its spill floor on the SAME store `Arc` the
        // Layer-3 spill writes through (a clone of the budget shares its
        // per-turn state; only the store handle is this run's).
        let turn_budget: Option<Arc<crate::tools::turn_budget::TurnResultBudget>> = base
            .context_budget_config
            .as_ref()
            .map(|cfg| {
                let (_, per_turn) = crate::tools::turn_budget::budget_for_window(cfg.token_budget);
                Arc::new(crate::tools::turn_budget::TurnResultBudget::new(per_turn))
            })
            .or_else(crate::tools::turn_budget::global_turn_result_budget)
            .map(|budget| match &result_store {
                Some(store) => Arc::new((*budget).clone().with_result_store(Arc::clone(store))),
                None => budget,
            });

        let deps = HarnessDeps {
            tool_descriptor_lookup: None,
            session: base.session.clone(),
            tools: scoped_tools,
            llm,
            robustness_profile: crate::verification::ModelRobustnessProfile::conservative(),
            // Forward the parent's verifier chain so a subagent that enters
            // a tool-call death loop is caught by the same structural
            // watchdog as the parent (ToolLoopVerifier, StopHookVerifier,
            // etc.). Falling back to None preserves the pre-2026-09 behaviour
            // for callers that don't thread a chain through SpawnerBase —
            // the iteration cap (`resolve_max_iterations`) is the last
            // line of defence in that case.
            verifier_chain: base.verifier_chain.clone(),
            context_budget,
            context_compactor,
            context_fabric,
            // Stage A (P1) — inherited from parent SpawnerBase.
            trace_sink: base.trace_sink.clone(),
            // Both are set. `HarnessDeps` documents that the two travel
            // independently — the harness does NOT derive one from the other —
            // so an adapter that reads only the legacy field still sees the
            // whole prompt, while the Anthropic adapter places the cache
            // breakpoint at the boundary the parts describe.
            system_prompt: Some(system_prompt),
            system_prompt_parts: Some(system_prompt_parts),
            recall_context: None,
            // Stage 5a (#9): inherit parent guardrails so the subagent enforces
            // the same Input/Output/ToolCall checks as the spawning harness.
            guardrails: base.guardrails.clone(),
            max_iterations: max_iter,
            power: None,
            // Stage A (P1) — was None for all three; now inherited from parent.
            stall_config: base.stall_config.clone(),
            consecutive_failure_cap: base.consecutive_failure_cap,
            turn_timeout: base.turn_timeout,
            turn_budget,
            result_store,
            session_epoch_registrar: None,
            // D6 — per-tool-invocation signal capture, mirroring the main path
            // (`harness_bridge::runner_impl`). This was a hardcoded Noop even
            // though `raw_memory_writer` is `Some` in production (the gateway
            // wires it, and the Delegation emit below already uses it), so every
            // tool call a subagent made was invisible to the `insights.tools`
            // Tagged with the sub-role's `agent_def.id` (not the parent's)
            // so per-role tool stats attribute to the role that actually ran
            // the tool. No writer (tests / legacy callers) → Noop.
            tool_signal_sink: match base.raw_memory_writer.clone().filter(|_| archive.is_none()) {
                Some(store) => Arc::new(crate::memory::tool_signal_sink::RawMemoryToolSink::new(
                    store,
                    // The sub-role's id is the BASE; the partition it files
                    // into still has to carry the session's scope, exactly as
                    // `harness_bridge::runner_impl` does for the parent —
                    // otherwise a member's sub-agent tool failures pool into
                    // the org partition every principal can read.
                    //
                    // `project_scoped: false` here is deliberate and not a
                    // second dial: this crate has no `MemoryConfig` handle, and
                    // the flag only reaches `session_write_id`'s NO-session-
                    // scope arm — so passing `false` is byte-identical to
                    // today's uncomposed id for every unscoped run, and correct
                    // for every scoped one. We are inside the parent run's
                    // task-local nest here, so `current_scope()` is live.
                    crate::memory::project_scope::session_write_id(
                        &req.agent_def.id,
                        false,
                        crate::projects::current_project_root().as_deref(),
                    ),
                    child_id.to_key_string(),
                ))
                    as Arc<dyn crate::memory::tool_signal_sink::ToolSignalSink>,
                None => Arc::new(crate::memory::tool_signal_sink::NoopToolSignalSink)
                    as Arc<dyn crate::memory::tool_signal_sink::ToolSignalSink>,
            },
            in_flight_tool_calls: None,
            // Parity with the main gateway harness (was `None` — subagents ran
            // every tool batch serially). Subagents routinely fan out
            // independent reads/searches; the Act phase only parallelizes
            // concurrent-safe calls (writes/exec/send still serialize via the
            // resource-scope partitioner in `tools::concurrency`), so this is a
            // safe throughput win, not a correctness change. Prefer the
            // runner's CONFIGURED `[tool_service] parallel_tool_concurrency`
            // (threaded via `base`; 0/1 disables the fast path) — the previous
            // hardcoded config default silently ignored an operator's setting,
            // so "disable parallel dispatch" only ever applied to the main
            // harness while subagents kept running batches 8-wide.
            parallel_tool_concurrency: Some(
                base.parallel_tool_concurrency
                    .unwrap_or_else(crate::config::types::tools::default_parallel_tool_concurrency),
            ),
        };
        let harness = Arc::new(AgentHarness::for_run(deps, None, local_only));

        // 7. Run the harness with wall-clock timeout + panic isolation.
        //    AssertUnwindSafe is used because the harness internals (provider
        //    closures, channels) are not `UnwindSafe` but we intentionally
        //    catch panics to synthesize a clean error rather than unwind
        //    into the parent actor.
        //
        //    The harness is held via `Arc` so we retain a handle after the
        //    async closure completes — this lets us query `hit_limit()`
        //    directly instead of reconstructing it from the event log.
        let timeout = std::time::Duration::from_secs(req.timeout_secs);
        // A child token: this child's timeout must not cancel its parent.
        let child_cancel = req.cancel.child_token();
        let run_cancel = child_cancel.clone();
        let sid = child_id.clone();
        let harness_for_run = harness.clone();
        let request = &req;
        let run_fut = async move {
            let mut cb = NoopHarnessCallback;
            if let Some(remote) = remote {
                run_in_companion(
                    &harness_for_run,
                    sid,
                    &mut cb,
                    &run_cancel,
                    remote,
                    base.provider.as_ref(),
                    request,
                )
                .await
                .map_err(|fault| terminal_error(fault, request.timeout_secs))
            } else {
                harness_for_run
                    .run(&sid, &mut cb, &run_cancel)
                    .await
                    .map_err(|error| format!("sub-agent failed: {error}"))
            }
        };
        // Scoped so the child future is dropped before the cleanup below.
        let outcome = {
            let run_fut = AssertUnwindSafe(run_fut).catch_unwind();
            tokio::pin!(run_fut);
            let outcome = tokio::time::timeout(timeout, &mut run_fut).await;
            if outcome.is_err() {
                // Let the child close its in-flight calls. Whatever it returns
                // in the grace, the run stays timed out.
                child_cancel.cancel();
                let grace = std::time::Duration::from_secs(CHILD_TIMEOUT_GRACE_SECS);
                if tokio::time::timeout(grace, &mut run_fut).await.is_err() {
                    tracing::warn!(child = ?child_id, "timed-out sub-agent ignored its cancel");
                }
            }
            outcome
        };

        let (failure, receipt) = match outcome {
            Err(_elapsed) => {
                let timeout = format!("Sub-agent timed out after {}s", req.timeout_secs);
                (timeout.clone(), timeout)
            }
            Ok(Err(panic_payload)) => {
                let msg = crate::utils::panic_payload::panic_message(&*panic_payload);
                (
                    format!("sub-agent panicked: {msg}"),
                    "Sub-agent panicked".into(),
                )
            }
            Ok(Ok(Err(error))) => {
                let receipt = if error == "sub-agent failed: cancelled" {
                    "Sub-agent cancelled"
                } else {
                    "Sub-agent execution failed"
                };
                (error, receipt.to_owned())
            }
            Ok(Ok(Ok(()))) => {
                // 8. Query the harness directly for the `hit_limit` and
                //    `total_tokens` signals. The previous implementation
                //    reconstructed these from the event log because the harness
                //    had been moved into the async closure; with
                //    `Arc<AgentHarness>` we just read the flags.
                let termination = harness.terminate_reason();
                let total_tokens = harness.total_tokens();
                let result =
                    extract_run_result(base.session.as_ref(), &child_id, termination, total_tokens)
                        .await?;

                // Emit SubagentReturned to the parent session. Same
                // rationale as SubagentSpawned above: durably-recovered
                // background sub-agents need this event in the session
                // log; silently dropping an emit failure would make the
                // sub-agent look "still running" forever after a restart.
                // A child that ended without a final text must not be recorded
                // as a completed run carrying an EMPTY summary: the durable
                // record would read as "the sub-agent finished and had nothing
                // to say", while the truth is "the sub-agent ended without
                // producing an answer" — the recovery face that replays this
                // event would otherwise present a missing answer as a
                // finished one. The marker is self-describing, and names what
                // stopped the child.
                let summary = match result.final_text.clone() {
                    Some(text) if !text.trim().is_empty() => text,
                    _ => match harness.terminate_reason() {
                        TerminateReason::HitMaxIterations { .. } => {
                            "[no final response: the sub-agent stopped at its iteration limit]"
                                .to_string()
                        }
                        reason if reason.is_forced_stop() => format!(
                            "[no final response: the sub-agent was stopped ({})]",
                            reason.as_static_str()
                        ),
                        _ => "[no final response: the sub-agent ended without producing one]"
                            .to_string(),
                    },
                };
                let parent = base.parent_session_id.clone();
                let parent_agent = base
                    .parent_agent_id
                    .clone()
                    .unwrap_or_else(|| "default".to_string());
                let writer = base.raw_memory_writer.clone().filter(|_| archive.is_none());
                let captures = base.capture_registry.clone();
                let memory_runtime = base.memory_runtime.clone();
                let session = base.session.clone();
                let task = req.task.to_owned();
                let agent = req.agent_def.id.clone();
                let effects: CompletionEffects = Box::pin(async move {
                    if let Some(parent_id) = parent.as_deref().and_then(parent_session_id_of) {
                        if let Err(error) = session
                            .emit_event(
                                &parent_id,
                                SessionEvent::SubagentReturned {
                                    turn_id: turn,
                                    child_id: child_id.clone(),
                                    summary: summary.clone(),
                                    at: now_ms(),
                                },
                            )
                            .await
                        {
                            tracing::error!(%error, %parent_id, %child_id, "Subagent completion could not be written to the parent session");
                            return Err(
                                "EffectOutcomeUnknown: parent receipt could not be committed"
                                    .into(),
                            );
                        }
                    }
                    if let Some(writer) = writer {
                        crate::a2a::sub_agent::emit_delegation_primitives(
                            writer,
                            task,
                            summary,
                            parent_agent,
                            parent,
                            agent,
                            captures,
                            memory_runtime,
                        )
                        .await;
                    }
                    Ok(())
                });
                return Ok((result, effects));
            }
        };
        // Panic payloads and provider errors may echo private input or prompts.
        // Preserve only the host classification in the child session and keep
        // the original error contract (including exact cancellation text).
        if let Some(archive) = archive {
            let event = SessionEvent::Error {
                turn_id: Some(turn),
                kind: crate::session::events::ErrorKind::Subagent,
                message: receipt,
                recoverable: false,
                at: now_ms(),
            };
            if base.session.emit_event(&child_id, event).await.is_err() {
                archive.journal_failed(&child_id).await;
                tracing::error!(%child_id, "Could not journal workflow child failure");
            }
        }
        Err(failure)
    };
    let body = crate::sandbox::context::with_exec_workspace_binding(exec_workspace, run_body);
    let result = match fs_scope {
        Some(scope) if scope.task_session.is_some() => {
            // Keep the child future out of the nested project scope's layout.
            crate::projects::with_project_root(
                Some(scope.base.clone()),
                Box::pin(crate::tools::fs_scope::with_fs_scope(Some(scope), body)),
            )
            .await
        }
        Some(scope) => crate::tools::fs_scope::with_fs_scope(Some(scope), body).await,
        None => body.await,
    };

    // Resource release must also run when a generation exits before its child.
    let mut cleanup_error = None;
    if let Some(scope) = mcp_scope {
        scope.finish();
    }
    if let Some(handle) = worktree_handle {
        match Arc::try_unwrap(handle) {
            Ok(handle) => {
                if let Err(error) = handle.cleanup().await {
                    tracing::error!(%error, "Subagent worktree cleanup failed");
                    cleanup_error.get_or_insert_with(|| error.to_string());
                }
            }
            Err(_) => {
                cleanup_error
                    .get_or_insert_with(|| "subagent worktree still has active references".into());
            }
        }
    }

    let (result, effects) = result?;
    if let Some(error) = cleanup_error {
        return Err(format!(
            "EffectOutcomeUnknown: subagent cleanup failed: {error}"
        ));
    }
    if let Some(target) = completion_target {
        target
            .send(effects)
            .map_err(|_| "EffectOutcomeUnknown: parent receipt channel closed".to_owned())?;
    } else {
        if let Some(lease) = commit_lease {
            lease.commit_if_current(|| ()).ok_or_else(|| {
                "EffectOutcomeUnknown: Subagents generation ended before completion commit"
                    .to_owned()
            })?;
        }
        effects.await?;
    }
    Ok(result)
}

async fn run_in_companion(
    harness: &AgentHarness,
    session: SessionId,
    callback: &mut dyn crate::harness::HarnessCallback,
    cancel: &CancellationToken,
    remote: RemoteChild,
    provider: &dyn AiProvider,
    request: &SpawnRequest<'_>,
) -> Result<(), aleph_protocol::subagents_provider::ProviderFault> {
    use aleph_protocol::subagents_provider::{
        ChildHandle, ChildIdentity, ChildOutcome, ModelTarget, ProviderFault, StartChild,
    };
    let child = ChildIdentity {
        handle: ChildHandle(uuid::Uuid::new_v4()),
        request_id: request
            .request_id
            .map_or_else(|| session.to_key_string(), str::to_owned),
    };
    let settings = harness.remote_settings(
        request.timeout_secs.saturating_mul(1000),
        ModelTarget {
            provider: provider.name().to_owned(),
            model: request.model.unwrap_or_default().to_owned(),
            supports_streaming: provider.supports_streaming(),
        },
    );
    let mut running = remote
        .lease
        .start(
            StartChild {
                child,
                scope: remote.scope,
                input: request.task.to_owned(),
                settings,
            },
            cancel,
            remote.workflow.as_ref(),
            request.timeout_secs,
        )
        .await?;
    let effect_result = harness
        .serve_child_harness(session, callback, &mut running.effects, cancel)
        .await;
    let terminal = (&mut running.terminal).await.map_err(|_| {
        ProviderFault::EffectOutcomeUnknown(
            "Subagents dispatcher closed before terminal result".into(),
        )
    })??;
    match terminal.outcome {
        ChildOutcome::Completed { .. } => effect_result,
        ChildOutcome::Cancelled => Err(ProviderFault::Cancelled),
        ChildOutcome::Failed(fault) => Err(fault),
    }
}

pub(crate) fn terminal_error(
    fault: aleph_protocol::subagents_provider::ProviderFault,
    timeout_secs: u64,
) -> String {
    use aleph_protocol::subagents_provider::ProviderFault;
    match fault {
        ProviderFault::Cancelled => "sub-agent failed: cancelled".to_owned(),
        ProviderFault::DeadlineExceeded => format!("Sub-agent timed out after {timeout_secs}s"),
        ProviderFault::AppendOutcomeUnknown(detail)
        | ProviderFault::EffectOutcomeUnknown(detail) => {
            format!("EffectOutcomeUnknown: {detail}")
        }
        ProviderFault::Denied(detail)
        | ProviderFault::Unavailable(detail)
        | ProviderFault::InvalidRequest(detail) => {
            format!("sub-agent failed: {detail}")
        }
    }
}

/// B5 — assemble the child's seed task.
///
/// A `context_summary` is prepended only under [`SpawnContext::Summary`]. Under
/// [`SpawnContext::Isolated`] it is dropped — that is the whole point of the
/// mode — and under [`SpawnContext::Fork`] it is redundant: the child is about
/// to be handed the parent's actual transcript, and a précis of it sitting on
/// top would be a second, lossier account of the same events, contradicting the
/// first wherever they disagree.
///
/// A dropped summary is always *announced*, never erased. The tool schema
/// advertises `context_summary` unconditionally, so a caller can and does
/// supply one for a target that will not use it; the model composed 2 KB of
/// context, the child received the bare task, and the answer came back
/// off-target with nothing to correlate it to. The note names the mode that
/// dropped it and the argument that would have kept it, so the fix is one
/// re-issue away instead of a mystery.
pub(super) fn build_effective_task(
    context_summary: Option<&str>,
    spawn_context: crate::agents::SpawnContext,
    task: &str,
) -> String {
    use crate::agents::SpawnContext;
    match (context_summary, spawn_context) {
        (Some(summary), SpawnContext::Summary) => {
            format!("## Context from parent agent\n\n{summary}\n\n---\n\n{task}")
        }
        (Some(_), SpawnContext::Isolated) => format!(
            "{task}\n\n[context_summary supplied by caller but ignored: this spawn ran with \
             context=isolated (the target agent's default is context_mode=Fresh unless the \
             call said otherwise). Pass context=\"summary\" to have it delivered.]"
        ),
        (Some(_), SpawnContext::Fork { .. }) => format!(
            "{task}\n\n[context_summary supplied by caller but ignored: this spawn ran with \
             context=fork, so the parent's actual transcript is above and a summary of it \
             would only compete with it.]"
        ),
        (None, _) => task.to_string(),
    }
}

/// Walk the child session event log and synthesize a `LoopRunResult`.
///
/// `iterations` := count of `AssistantMessage` events.
/// `tool_calls_made` := count of `ToolCallRequested` events.
/// `final_text` := text of the last `AssistantMessage`, or `None`.
/// `hit_limit` := derived from the harness termination reason. Recovery
/// supplies `Completed` only after verifying the scoped terminal receipt.
/// `total_tokens` := passed in by the caller (sourced from
///                 `AgentHarness::total_tokens()` after the run).
pub(crate) async fn extract_run_result(
    session: &dyn SessionService,
    child_id: &SessionId,
    termination: TerminateReason,
    total_tokens: u64,
) -> Result<LoopRunResult, String> {
    let all = session
        .get_events(child_id, None, None)
        .await
        .map_err(|e| format!("sub-agent failed: read events: {e}"))?;

    // Count only what THIS child did.
    //
    // The log is no longer guaranteed to start with the child's own work: a
    // `context=fork` spawn seeds it with a verbatim copy of the parent's
    // transcript first (`fork::seed`). Walking from index 0 would charge the
    // parent's assistant turns and tool calls to the child — a one-turn child
    // forked off twelve parent turns reporting `iterations: 13` — and, on the
    // path that matters, a child that produced **no** assistant message of its
    // own (immediate error, cancelled before its first Think) would hand back
    // *the parent's last answer* as its finding. A sub-agent quoting the
    // question back as its result, with a success shape, is worse than an
    // error.
    //
    // `reduction::own_work_start` is that boundary, shared with the recovery
    // read path (`subagent_tool::recovery::resolve_forgotten`) so the two faces
    // of "what did this child itself do" cannot drift apart. It reads the
    // `SessionForked` marker `fork::seed` writes plus the `TurnStarted` this
    // module emits right after it; with no fork the boundary is index 0 —
    // byte-identical to the previous behaviour.
    let events = &all[crate::session::reduction::own_work_start(&all)..];

    let mut iterations: usize = 0;
    let mut tool_calls_made: usize = 0;
    let mut final_text: Option<String> = None;
    for rec in events {
        match &rec.event {
            SessionEvent::AssistantMessage { content, .. } => {
                iterations = iterations.saturating_add(1);
                // Keep the most recent assistant text as the "final" answer.
                // If the latest assistant message has empty text (pure tool_use),
                // final_text is cleared to None so stale mid-run narration is not presented.
                final_text = (!content.text.is_empty()).then(|| content.text.clone());
            }
            SessionEvent::ToolCallRequested { .. } => {
                tool_calls_made = tool_calls_made.saturating_add(1);
            }
            _ => {}
        }
    }

    Ok(LoopRunResult {
        final_text,
        iterations,
        tool_calls_made,
        total_tokens: total_tokens as usize,
        hit_limit: termination.is_forced_stop(),
        termination,
    })
}

/// Generate a unique ephemeral `SessionKey` for this sub-agent spawn.
/// Mint the child's ephemeral session key.
///
/// Two shapes, and the difference is load-bearing:
///
/// * `Some(request_id)` — a **background** child, whose `request_id` is the
///   only handle the model gets back and therefore outlives the call. The key
///   becomes `sub-bg-<request_id>`, which makes the durable
///   `SubagentSpawned { child_id }` / `SubagentReturned { child_id, summary }`
///   pair in the parent's log addressable by that id after a restart. This is a
///   contract, not a formatting choice — see
///   [`crate::agents::subagent_tool::recovery`], and
///   `child_key_roundtrips_through_the_request_id` is the test that goes red
///   first if the shape changes.
/// * `None` — a foreground / batch / aggregator child, which delivers its
///   result inside the tool call that spawned it. Keeps the historical
///   `sub-<nonce>` shape.
///
/// **The two prefixes must stay distinct.** Every spawn writes the same durable
/// events regardless of shape, so if uncorrelated children also carried the
/// background prefix, `recovery::enumerate` would read each one's random nonce
/// as an unrecoverable `request_id` and `subagent list` would fill up with every
/// foreground sub-agent the session ever ran — a directory lying in the opposite
/// direction from the one this recovery path exists to fix.
fn ephemeral_for(agent_id: &str, request_id: Option<&str>) -> SessionKey {
    let ephemeral_id = match request_id {
        Some(rid) => format!("{SUBAGENT_BG_CHILD_PREFIX}{rid}"),
        None => format!("{ANON_CHILD_PREFIX}{}", uuid::Uuid::new_v4()),
    };
    SessionKey::Ephemeral {
        agent_id: agent_id.to_string(),
        ephemeral_id,
    }
}

/// Public face of the background half of `ephemeral_for`: the session key a
/// background child's transcript persists under. The tracker stamps this into
/// `SubagentNode.child_session` so clients receive the address instead of
/// re-deriving its shape — a client-side derivation would be a second source
/// of truth that rots the day this format moves.
#[must_use]
pub fn background_child_session_key(agent_id: &str, request_id: &str) -> SessionKey {
    ephemeral_for(agent_id, Some(request_id))
}

/// Prefix for a **background** child's session key, whose suffix is the
/// caller's `request_id`. Single source shared by the minting side
/// (`ephemeral_for`) and the recovery side
/// (`crate::agents::subagent_tool::recovery`); two literals would be two
/// answers to one question.
pub const SUBAGENT_BG_CHILD_PREFIX: &str = "sub-bg-";

/// Prefix for a child with no caller-side handle. Its suffix is a bare nonce
/// and addresses nothing.
const ANON_CHILD_PREFIX: &str = "sub-";

/// Interpret a `parent_session_id` string as the session the `SubagentSpawned` /
/// `SubagentReturned` events for its children are written to.
///
/// This is the *emitter's* reading, kept here beside the two `emit_event` calls
/// that use it so the recovery reader cannot drift into a second one. A reader
/// that disagreed about which session holds the events would find an empty log
/// and report "unknown" forever — a silent failure with no error path.
///
/// B4-01: the previous body JSON-parsed the value with
/// `serde_json::from_str::<SessionId>(raw).ok()`, but `SessionId` is an
/// internally tagged enum and the only production caller passes a flat
/// key-string from `SessionKey::to_key_string()` (e.g. `"agent:main:main"`),
/// which is not a JSON document. Every production spawn therefore returned
/// `None`, both `emit_event` guards skipped, and the recovery path's
/// `SubagentSpawned`/`SubagentReturned` events were never written — leaving
/// the event-log recovery reader to find an empty log and report the work
/// as unknown forever. Use the existing flat-string reader.
#[must_use]
pub fn parent_session_id_of(raw: &str) -> Option<SessionId> {
    SessionKey::parse(raw)
}

/// Build a child's context-management triple — budget, LLM compactor, cheap-pass
/// preflight pipeline — from the runner's `[context_budget]` config.
///
/// All three used to be hardcoded `None` here (the only fields in the
/// `HarnessDeps` literal with no comment saying why), so a subagent ran with NO
/// context management at all: `build_prompt` replays the whole child log every
/// turn, nothing ever compacted it, and when the provider finally answered
/// `prompt_too_long` the reactive drain found no compactor, marked the rescue
/// exhausted and killed the run. Read-heavy research children are exactly the
/// ones that hit that wall.
///
/// The child builds its OWN instances, never the parent's: `ContextBudget`
/// carries per-run tokenizer calibration and circuit-breaker counters, and the
/// compactor must summarise through the CHILD's provider — sharing either would
/// cross-contaminate a parent and its concurrently-running children.
///
/// All-or-nothing by construction, which is the gating `HarnessDeps` documents
/// (`context_fabric` is `None` exactly when `context_compactor` is): a
/// compactor without a preflight pipeline would pay for LLM summarisation where
/// free structural pruning was available.
/// The child's context triple, with its cheap summarizer metered.
///
/// The cheap summarizer is built raw (`deps_builder::summary`), so without
/// this wrap its spend emitted no `ProviderUsage` at all — invisible to the
/// traces DB, Panel Usage and team rollups. Labelled `compactor:<agent>` so
/// rollups can tell compression spend from turn spend. The main `llm` is
/// already metered by the caller; wrapping it again would double-count.
///
/// The usage goes to the ACCOUNTING sink, not the harness sink: a child's
/// compaction spend stays on the parent run's chain (persisted under the
/// parent's task) while the child's loop events stop at the subagent
/// boundary.
fn child_context_triple(
    base: &SpawnerBase,
    llm: &Arc<dyn AiProvider>,
    agent_id: &str,
    child_id: &SessionId,
    cancel: CancellationToken,
    agent_token_budget: Option<u64>,
) -> ContextTriple {
    // The optional summarizer is not bound to the child's authorized transport.
    let metered_cheap: Option<Arc<dyn AiProvider>> = base
        .cheap_summary_provider
        .as_ref()
        .filter(|_| !delegation_local_only(base))
        .map(|cheap| {
            Arc::new(crate::providers::MeteringProvider::new(
                cheap.clone(),
                // rust-doctor-disable-next-line excessive-clone
                base.accounting_sink.clone(),
                format!("compactor:{agent_id}"),
            )) as Arc<dyn AiProvider>
        });
    // The agent's declared budget caps the child's context window (never
    // raises it) — the same cap the prompt gate above applies.
    let effective_budget_config = base.context_budget_config.as_ref().map(|cfg| {
        let mut capped = cfg.clone();
        if let Some(cap) = agent_token_budget {
            capped.token_budget = capped.token_budget.min(cap);
        }
        capped
    });
    build_context_triple(
        effective_budget_config.as_ref(),
        llm,
        metered_cheap.as_ref(),
        agent_id,
        child_id,
        cancel,
        base.plugin_registry.clone().or_else(|| {
            crate::extension::try_extension_manager()
                .map(|manager| manager.plugin_registry_handle())
        }),
        base.session
            .raw_store(crate::session::service::RawStoreAccess(())),
    )
}

type ContextTriple = (
    Option<Arc<tokio::sync::Mutex<crate::context::budget::ContextBudget>>>,
    Option<Arc<crate::context::compact::compactor::ContextCompactor>>,
    Option<Arc<crate::context::fabric::ContextFabric>>,
);

/// `agent_id` + `child_id` scope the compactor's cache-watchdog reset to this
/// sub-agent's own conversation.
///
/// Without it the compactor calls `notify_compaction(None)`, the process-wide
/// reset — so the moment any one sub-agent compacts (routine on a long,
/// tool-heavy child run) every *other* agent's consecutive-miss streak is
/// zeroed too, including the parent's. The watchdog needs 3 consecutive armed
/// misses to warn, which in a busy swarm it would then never reach: the single
/// early-warning signal for prefix breakage is disarmed precisely in the
/// multi-agent runs where prompt-cache spend is highest. The scoped reset it
/// mirrors is `runner_impl.rs`'s on the root path — and it must be scoped the
/// same way, since a fan-out spawns many children of the SAME agent id whose
/// prefixes are entirely independent.
///
/// `cheap_summary` is the root runner's flash-tier summarizer, inherited for the
/// same reason the budget config is: this is the *second* construction site of
/// the same object, and it started life with none of the first one's tiering.
///
/// **Two builders on `ContextCompactor` are deliberately NOT called here**, so
/// nobody "completes the set" later without re-deriving why:
///
/// - `with_cache_carryover` — the carry-over slot holds 16 sessions and evicts
///   least-recently-written. Child sessions are overwhelmingly one-run and each
///   gets a fresh id, so seeding them would push a flood of single-use keys
///   through a 16-slot cache whose entire purpose is keeping the long-lived
///   interactive session hot. That is the exact eviction pathology the slot's
///   LRU-on-write ordering was chosen to prevent; feeding it from a fan-out
///   would defeat the feature for the run that benefits most.
/// - `with_summary_reuse` — reuse reads the hierarchical session summaries
///   `SessionCompactor` accumulates over a conversation's life. A child session
///   is born empty and dies within the spawn, so there is nothing to reuse; the
///   wiring would be a lookup that always misses.
#[allow(clippy::too_many_arguments)]
fn build_context_triple(
    cfg: Option<&crate::context::budget::ContextBudgetConfig>,
    llm: &Arc<dyn AiProvider>,
    cheap_summary: Option<&Arc<dyn AiProvider>>,
    agent_id: &str,
    child_id: &SessionId,
    // The child's own stop signal. Required, not optional: this is the SECOND
    // construction site for a compactor, and the first one already learned that
    // a compaction awaited outside any `select!` burns its full 15 s timeout on
    // a cancelled turn and then commits the result. A defaulted parameter here
    // would let this site inherit that silently — and a subagent is exactly
    // where nobody would notice, because the parent is already waiting.
    cancel: CancellationToken,
    registry: Option<Arc<tokio::sync::RwLock<crate::extension::registry::PluginRegistry>>>,
    store: Option<Arc<dyn crate::session::SessionEventStore>>,
) -> ContextTriple {
    use crate::context::compact::compactor::{CompactorConfig, ContextCompactor};
    let Some(cfg) = cfg else {
        return (None, None, None);
    };
    let mut budget = crate::context::budget::ContextBudget::new(cfg);
    // Count reasoning as the child's provider will send it.
    budget.set_reasoning_replay(llm.reasoning_replay(None));
    budget.set_server_clears_tool_results(llm.clears_tool_results_server_side());
    let budget = Arc::new(tokio::sync::Mutex::new(budget));
    let compactor = Arc::new(
        ContextCompactor::new(
            llm.clone(),
            CompactorConfig {
                fresh_tail: cfg.fresh_tail_count,
                summarizer_input_budget: cfg.summarizer_input_budget,
                ..CompactorConfig::default()
            },
        )
        .with_cancel(cancel)
        .with_monitor_scope(crate::thinker::prompt_builder::cache_monitor::cache_scope(
            agent_id,
            Some(&child_id.to_key_string()),
        ))
        // Same flash-tier summarizer the root runner uses. Without it this
        // second construction site quietly billed the main reasoning model for
        // every child compaction — worst precisely in a fan-out, where the
        // count is per child.
        .with_cheap_provider(cheap_summary.cloned()),
    );
    let pipeline = crate::context::budget::preflight::default_pipeline(cfg, llm.as_ref());
    // Reuse the manager's live handle whenever present; never mirror authority.
    let registry = registry.unwrap_or_else(|| {
        Arc::new(tokio::sync::RwLock::new(
            crate::extension::registry::PluginRegistry::new(),
        ))
    });
    let mut builder = crate::context::fabric::ContextFabric::builder(registry)
        .native_pipeline(pipeline)
        .compactor(compactor.clone());
    // Children inherit the session service, which may be isolated from the global store.
    if let Some(store) = store {
        builder = builder.policy_store(store);
    }
    if let Some(manager) = crate::extension::try_extension_manager() {
        builder = builder.handler_resolver(manager.context_handler_resolver());
    }
    let fabric = Arc::new(builder.build());
    (Some(budget), Some(compactor), Some(fabric))
}

#[cfg(test)]
pub(crate) mod tests;
