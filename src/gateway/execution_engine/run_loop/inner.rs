//! Inner think→act loop body (`run_agent_loop_inner`).
//!
//! Carved verbatim from the original `run_loop.rs`; behavior unchanged.
//! `run_agent_loop` (in the parent module) wraps this with the
//! `BeforeAgentStart` / `AgentEnd` lifecycle hooks.

use std::collections::{BTreeSet, HashMap, HashSet};

use base64::Engine as _;
use tokio_util::sync::CancellationToken;
use tracing::{error, info, warn};

use crate::sync_primitives::{Arc, AtomicU64};

use super::super::{
    tool_service_builder::build_scoped_request_tool_service, ExecutionError, RunRequest,
};
use crate::config::types::policies::session_mode::ToolPresentation;
use crate::config::types::policies::{ExecTier, SessionMode};
use crate::extension::hooks::{budget_hook_contexts, join_messages, HookExecutor};
use crate::extension::visibility::{
    plugin_tool_owner_order, PluginPackageVisibility, PluginToolIdentity, VisibilityCtx,
};
use crate::extension::ExtensionManager;
use crate::extension::HookEvent;
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::event_emitter::EventEmitter;
use crate::tools::registry::RegistryEntry;
use crate::tools::{runtime::LoopToolRegistry, scoped::DeferredTools};

use crate::executor::ToolRegistry;
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

use super::super::engine::ExecutionEngine;

// Submodule helpers used by the loop body.
use super::super::callback::{StreamCallbackState, TracePersistence};
use super::super::history::build_loop_history;

// Free helpers carved into the sibling project_context module.
use super::project_context::{fire_session_start, lifecycle_hook_context, workspace_directive};
// The pre-seed hook-stop receipt (§5.4), shared with `BeforeAgentStart`.
use super::journal_hook_stop;
use crate::session::events::RunOutcome;

#[cfg(test)]
#[path = "plugin_projection_probe.rs"]
mod plugin_projection_probe;

struct PhaseState {
    pending_media: Option<Arc<crate::media::processor::PendingMedia>>,
    research: Option<crate::research::runtime::Run>,
    decision: Option<super::super::turn_mode::Decision>,
    retries: usize,
    next_scratchpad_completion: Arc<AtomicU64>,
}

impl Default for PhaseState {
    fn default() -> Self {
        Self {
            pending_media: None,
            decision: None,
            research: None,
            retries: 0,
            next_scratchpad_completion: Arc::new(AtomicU64::new(1)),
        }
    }
}

impl PhaseState {
    fn resume_input(&self) -> crate::orchestrator::FlowInput {
        use crate::orchestrator::FlowInput;
        self.pending_media
            .clone()
            .map_or(FlowInput::Resume, FlowInput::ResumeWithAttachments)
    }
}

#[cfg(test)]
#[test]
fn directory_phase_keeps_the_original_attachment_owner() {
    use crate::media::processor::{MediaProcessor, PendingMedia};
    use crate::orchestrator::FlowInput;
    let mut state = PhaseState::default();
    assert!(matches!(state.resume_input(), FlowInput::Resume));
    let media = Arc::new(PendingMedia::new(
        Arc::new(MediaProcessor::new(None, None)),
        vec![],
    ));
    state.pending_media = Some(media.clone());
    let FlowInput::ResumeWithAttachments(resumed) = state.resume_input() else {
        panic!("missing pending media");
    };
    assert!(Arc::ptr_eq(&media, &resumed));
}

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    pub(in crate::gateway::execution_engine) async fn bind_workflow_context(
        &self,
        request: &RunRequest,
        run_id: &str,
        agent: &AgentInstance,
        permissions: &super::super::turn_permissions::TurnPermissions,
        scope: Option<&HashSet<String>>,
    ) {
        if permits_unattended_subagents(permissions, scope) {
            if let (Some(turn), Some(agents), Some(sessions)) = (
                super::super::LiveUserTurn::lookup(run_id, &request.session_key),
                self.orchestrator
                    .get()
                    .and_then(|o| o.agent_registry.clone()),
                self.session_manager.clone(),
            ) {
                let (project_scoped, enabled) = if let Some(config) = &self.app_config {
                    let config = config.read().await;
                    (
                        config.memory.project_scoped,
                        config.effective_memory_enabled(),
                    )
                } else {
                    (false, false)
                };
                let Ok(directory) = crate::gateway::busy_queue::validated_directory(request) else {
                    return;
                };
                let selected = directory.as_ref().and_then(|d| d.selection.as_ref());
                let Some(partition) = crate::workflow::session_launch::archive_partition(
                    agent.id(),
                    turn.scope(),
                    project_scoped,
                    request.workspace_path(),
                    selected.map(|s| s.project_root.as_path()),
                ) else {
                    return;
                };
                let _ = turn
                    .launch_context
                    .set(crate::workflow::session_launch::LaunchContext {
                        archive: (partition, enabled),
                        agents,
                        sessions,
                        project: request.workspace_path().map(ToOwned::to_owned),
                        provider: self.provider_registry.default_provider(),
                        subagents: self.subagents.clone(),
                        channels: self.channel_registry.clone(),
                    });
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn project_request_tools(
        &self,
        run_id: &str,
        agent: &AgentInstance,
        visibility: &VisibilityCtx,
        extension_manager: Option<&Arc<ExtensionManager>>,
        slash_skill_scope: Option<&HashSet<String>>,
        presentation: ToolPresentation,
        mode_core_tools: &mut Vec<String>,
        require_host: bool,
    ) -> Result<(Arc<LoopToolRegistry>, BTreeSet<String>, Arc<DeferredTools>), ExecutionError> {
        // One immutable cut pairs each Tool with its handler and package placement.
        let mut loop_registry_inner = LoopToolRegistry::new();

        let mcp_tool_names = match super::super::tool_service_builder::mcp_tool_registry() {
            Some(mcp_registry) => {
                let visible = visible_mcp_servers(visibility.clone(), extension_manager.cloned());
                // Both services below receive this same Arc through the
                // shared projection; Scoped::new retains it, not a global
                // re-lookup or a second callable map.
                loop_registry_inner.bind_canonical_registry(mcp_registry.clone(), visible.clone());
                match select_canonical_mcp_projection(
                    true,
                    canonical_mcp_host_state(
                        crate::capability::projection_host::projection_host()
                            .map(|host| host.as_ref()),
                        mcp_registry.revision(),
                    )
                    .await,
                ) {
                    CanonicalMcpProjection::Applied(snapshot) => {
                        let joined = snapshot.join_request(
                            &mut loop_registry_inner,
                            visibility,
                            &visible,
                            presentation,
                            |name| {
                                agent.is_tool_allowed(name)
                                    && super::super::slash_skill_scope::admits(
                                        slash_skill_scope,
                                        name,
                                    )
                            },
                        );
                        if !joined.is_empty() {
                            info!(
                                run_id = run_id,
                                count = joined.len(),
                                "canonical capability snapshot projected"
                            );
                        }
                        joined
                    }
                    CanonicalMcpProjection::MissingHost => {
                        // Production boot installs the host before admitting
                        // consumers. A missing host is a wiring failure, not
                        // permission to rebuild a second authority.
                        if require_host {
                            return Err(ExecutionError::Failed(
                                "capability projection host missing".into(),
                            ));
                        }
                        warn!(run_id = run_id, "capability projection host missing");
                        std::collections::BTreeSet::new()
                    }
                    CanonicalMcpProjection::UnavailableHost => {
                        // Before readiness, or after close/invalidation, the
                        // installed host is fail-closed and exposes no tools.
                        if require_host {
                            return Err(ExecutionError::Failed(
                                "capability projection host unavailable".into(),
                            ));
                        }
                        warn!(run_id = run_id, "capability projection host unavailable");
                        std::collections::BTreeSet::new()
                    }
                    CanonicalMcpProjection::HostlessCompatibility => unreachable!(
                        "a present canonical registry cannot select hostless compatibility"
                    ),
                }
            }
            None => {
                // Never resurrect old Builtin/markdown/MCP projections when
                // the canonical authority is missing, even on alternate
                // production entry points. Fixtures construct Scoped directly.
                return Err(ExecutionError::Failed(
                    "canonical capability registry is not installed; tool dispatch refused".into(),
                ));
            }
        };

        // Register the on-demand schema loader ONLY when progressive
        // disclosure is active. When disabled (core empty / ["*"]), nothing
        // is collapsed, so get_tool_schema has nothing to serve and must NOT
        // appear — keeping the tool surface byte-identical to pre-feature
        // (escape hatch) and preserving prompt-cache continuity.
        if crate::tools::scoped::ProgressiveDisclosureRewriter::is_enabled(mode_core_tools) {
            // Snapshot every tool's ORIGINAL full schema before progressive
            // disclosure collapses them, then register the on-demand loader.
            let schema_snapshot: std::collections::HashMap<String, serde_json::Value> =
                loop_registry_inner
                    .tool_definitions()
                    .into_iter()
                    .map(|d| (d.name, d.parameters))
                    .collect();
            loop_registry_inner.register_request_local(Box::new(
                crate::tools::schema_lookup::SchemaLookupTool::new(std::sync::Arc::new(
                    schema_snapshot,
                )),
            ));
        }

        // Deferred exposure tier (opt-in): when `[tools] defer_mcp_tools`
        // is on, MCP tools are dropped from the model's initial list and
        // surfaced only via `tool_search`. Build the search corpus from the
        // pre-collapse registry snapshot (name + description + full schema)
        // and register the meta-tool. Empty when off ⇒ byte-identical.
        // ONE shared handle: the ScopedToolService filters on it and
        // `tool_search` shrinks it when the model discovers a tool. Two
        // independent sets here would make deferred tools permanently
        // uncallable, which is exactly the bug this replaced.
        // Task profiles retain configured families and the shared browser deferrals.
        let mut deferred_names = if self.config.defer_mcp_tools {
            mcp_tool_names
        } else {
            std::collections::BTreeSet::new()
        };
        deferred_names.extend(
            loop_registry_inner
                .names()
                .filter(|name| presentation.defers_tool(name))
                .map(str::to_owned),
        );
        let deferred = if deferred_names.is_empty() {
            DeferredTools::empty()
        } else {
            DeferredTools::new(deferred_names)
        };
        if !deferred.is_empty() {
            let docs: Vec<crate::tools::tool_search::ToolDoc> = loop_registry_inner
                .tool_definitions()
                .into_iter()
                .map(|d| crate::tools::tool_search::ToolDoc {
                    name: d.name,
                    description: d.description,
                    schema: d.parameters,
                })
                .collect();
            loop_registry_inner.register_request_local(Box::new(
                crate::tools::tool_search::ToolSearchTool::new(docs, deferred.clone()),
            ));
            // tool_search joins the collapsed-but-unsnapshotted class
            // (registered AFTER the get_tool_schema snapshot above, like
            // subagent/get_tool_schema — see `default_core_tools`'s
            // invariant): keep it schema-resident so the rewriter never
            // points the model at a snapshot lookup that must miss. Only
            // when disclosure is active — pushing into an empty core set
            // would flip the operator's escape hatch back on.
            if crate::tools::scoped::ProgressiveDisclosureRewriter::is_enabled(mode_core_tools) {
                let ts = crate::tools::tool_search::ToolSearchTool::NAME;
                if !mode_core_tools.iter().any(|c| c == ts) {
                    mode_core_tools.push(ts.to_string());
                }
            }
        }

        let allowed_names = loop_registry_inner.names().map(str::to_owned).collect();
        Ok((Arc::new(loop_registry_inner), allowed_names, deferred))
    }

    async fn native_subagent_tool(
        &self,
        run_id: &str,
        request: &RunRequest,
        parent_view_for_children: Arc<dyn crate::tools::service::ToolService>,
        extension_manager: Option<&Arc<crate::extension::ExtensionManager>>,
        session_mode: SessionMode,
        parent_turn: Option<(&super::super::RunTraceSinks, &CancellationToken)>,
    ) -> Result<crate::agents::subagent_tool::SubagentTool, ExecutionError> {
        use crate::agents::subagent_tool::SubagentTool;
        use crate::agents::AgentRegistry;

        let orchestrator = match self.orchestrator.get() {
            Some(o) => o,
            None => {
                error!(
                    run_id = run_id,
                    "Orchestrator not wired when constructing SubagentTool"
                );
                return Err(ExecutionError::Orchestrator(
                    "orchestrator not yet initialised — boot ordering error".to_string(),
                ));
            }
        };

        // Reuse the boot-time `AgentRegistry` (same Arc the harness
        // received). Falling back to `with_builtins()` only protects
        // test fixtures / the simple engine that skip
        // `Orchestrator::with_agent_registry` — production must
        // always have it set, otherwise subagents cannot resolve
        // user-defined agents.
        let agent_registry = match orchestrator.agent_registry.clone() {
            Some(registry) => registry,
            None if parent_turn.is_some() => {
                warn!(
                    run_id,
                    "Orchestrator has no agent_registry; subagent will only see built-ins (boot wiring gap)"
                );
                Arc::new(AgentRegistry::with_builtins())
            }
            None => {
                return Err(ExecutionError::Failed(
                    "native agent registry is unavailable".into(),
                ))
            }
        };
        // Engine-lifetime tracker: background sub-agents must stay
        // pollable (`check_status` / `list`) and cancellable on turns
        // AFTER the one that spawned them. A per-request tracker here
        // silently dropped every result once the spawning run returned.
        let background_tracker = self.subagents.tracker().clone();
        let run_chain = crate::harness::chain_context::ChainContext::new();
        let sub_session = orchestrator.session_service.clone();
        // Phase 3 — route spawned subagents through the same
        // failure-only FailoverProvider chain the main harness uses.
        // Provider/model selection is explicit at the binding point;
        // this chain only retries a failed provider/model and does not
        // perform semantic routing or consult legacy provider hints.
        // Falls back to the bare default provider only when the
        // orchestrator carries no chain (test / simple-engine paths).
        let (sub_provider, agent_overrides) = match &orchestrator.subagent_routing {
            Some(chain) => (chain.default.current(), chain.agent_overrides.clone()),
            None => (
                self.provider_registry.default_provider(),
                std::collections::HashMap::new(),
            ),
        };
        let t = self.subagents.attach(
            SubagentTool::new(
                sub_provider,
                run_chain,
                agent_registry,
                background_tracker,
                sub_session,
                parent_view_for_children,
            ),
            run_id,
        );
        let t = match parent_turn {
            Some((trace, cancel)) => trace.hand_to_subagents(t).with_cancel_token(cancel.clone()),
            None => t,
        };
        let mut t = t
            .with_parent_local_only(request.turn_envelope().local_only)
            .with_parent_agent_id(request.execution_key().agent_id().to_string())
            .with_parent_session_id(request.session_key.to_key_string())
            .with_provider_overrides(agent_overrides)
            .with_sandbox_factory(orchestrator.sandbox_factory.clone());
        // Stage 5a (#9) — inherit the main harness's guardrail
        // registry so spawned subagents enforce the same
        // Input/Output/ToolCall checks. `None` (mocks / simple
        // engine / no [guardrails] config) leaves subagents
        // unguarded, matching the main harness.
        if let Some(g) = orchestrator.harness.guardrails() {
            t = t.with_guardrails(g);
        }
        // Stage A (P1) — inherit the main harness's `[stability]`
        // runaway protection so a stuck/looping/hung subagent aborts on
        // the same stall watchdog, consecutive-failure cap, and per-turn
        // timeout the parent run enforces. The whole plumbing
        // (SubagentTool → AgentRuntime → SpawnerBase → HarnessDeps)
        // existed and was documented "inherited by subagents", but this
        // construction site never populated it — subagents ran unbounded.
        // `None` (no [stability] config / mocks / simple engine) leaves
        // subagents unbounded, matching the main harness.
        if let Some(sc) = orchestrator.harness.stall_config() {
            t = t.with_stall_config(sc);
        }
        if let Some(cap) = orchestrator.harness.consecutive_failure_cap() {
            t = t.with_consecutive_failure_cap(cap);
        }
        if let Some(tt) = orchestrator.harness.turn_timeout() {
            t = t.with_turn_timeout(tt);
        }
        // B15 — inherit the main harness's boot-time `[execution]
        // max_iterations` so a subagent whose role declares no cap is
        // capped too. The main path is never uncapped; the spawn path
        // passed `AgentDef.max_iterations` straight through, and `None`
        // there means *unbounded* — the built-in "default" role (the
        // landing spot when the model omits `agent_type`) declares no
        // cap, so it ran until the spawn timeout killed it and discarded
        // the work. `None` here (mocks / simple engine) still leaves the
        // child capped at the spawner's fallback.
        if let Some(mi) = orchestrator.harness.default_max_iterations() {
            t = t.with_default_max_iterations(mi);
        }
        // Inherit the runner's `[tool_service] parallel_tool_concurrency`
        // so a subagent's Act-phase cap (including 0/1 = disabled)
        // matches the operator's configured value. The whole chain
        // (SubagentTool → AgentRuntime → SpawnerBase → HarnessDeps)
        // previously bottomed out in a hardcoded config default, so
        // disabling parallel dispatch never reached subagents.
        if let Some(cap) = orchestrator.harness.parallel_tool_concurrency() {
            t = t.with_parallel_tool_concurrency(cap);
        }
        // Inherit the runner's `[context_budget]` config so a spawned
        // child builds its OWN budget + compactor + preflight pipeline.
        // The spawner pinned all three to `None`, so a subagent had no
        // context management whatsoever: `build_prompt` replays the
        // whole child log every turn, nothing compacted it, and when the
        // provider finally said `prompt_too_long` the reactive drain
        // found no compactor, marked the rescue exhausted, and killed
        // the run. `None` (mocks / simple engine / `[context_budget]`
        // disabled) keeps the child unmanaged, matching the main run.
        if let Some(cfg) = orchestrator.harness.context_budget_config() {
            t = t.with_context_budget_config(cfg);
        }
        // ...and the per-run refiner + window override the main loop
        // sizes its own prompt budget with, so a child pinned to a
        // narrow model gets a prompt budget sized to ITS window
        // rather than the chain minimum's.
        if let Some(refiner) = orchestrator.harness.context_budget_refiner() {
            t = t.with_context_budget_refinement(
                refiner,
                orchestrator.harness.primary_context_window(),
            );
        }
        // ...and the flash-tier summarizer that config's compactor is
        // meant to run on. Inheriting the budget without this gave the
        // child a compactor that billed the main reasoning model for
        // every summarization the root agent had already routed to a
        // cheap sibling — silent, and multiplied by the fan-out width.
        if let Some(cheap) = orchestrator.harness.cheap_summary_provider() {
            t = t.with_cheap_summary_provider(cheap);
        }
        // AGENTS-R4-01 — wire the parent runner's verifier chain so the
        // child gets the same ToolLoopVerifier / StopHookVerifier /
        // ScratchpadGoalVerifier / MutationEvidenceVerifier protection.
        // The whole plumbing (SubagentTool → AgentRuntime → SpawnerBase
        // → HarnessDeps) existed on the main path but this construction
        // site never called `with_verifier_chain`, so every spawned
        // subagent silently ran with `verifier_chain: None`. `None`
        // here (mocks / simple engine with no chain) keeps the legacy
        // no-verifier behaviour, but explicitly opted-in.
        if let Some(vc) = orchestrator.harness.verifier_chain() {
            t = t.with_verifier_chain(vc);
        }
        // P3 Stage I — hand subagents the shared plugin-registry handle
        // so a role declaring `mcp_servers:` frontmatter can provision
        // its per-agent MCP scope (reference validation + referenced-tool
        // snapshot at spawn). The whole chain (SubagentTool →
        // AgentRuntime → SpawnerBase → McpScope::provision) existed but
        // this construction site never populated it, so such a subagent
        // fail-loud'd at spawn ("plugin_registry is None but
        // agent_def.mcp_servers is non-empty"). `None` (mocks / simple
        // engine with no extension manager) leaves MCP scope disabled,
        // which only fail-louds if a role actually declares mcp_servers.
        if let Some(ext) = extension_manager {
            t = t.with_plugin_registry(ext.plugin_registry_handle());
        }
        // Fix 4 — thread the capture-filter registry so a spawned
        // subagent's completion fires `on_delegation` memory-extension
        // hooks (spawn.rs `dispatch_on_delegation`) and the child's
        // memory writes route through the capture filter. The whole
        // chain (SubagentTool → AgentRuntime → SpawnerBase) existed and
        // `dispatch_on_delegation` was fully built, but this site never
        // populated `capture_registry`, so `deleg_registry` was always
        // None. `None` (tests / simple engine / no memory extensions)
        // leaves it dormant — the registry no-ops when empty.
        if let Some(cr) = self.capture_registry.as_ref() {
            t = t.with_capture_registry(cr.clone());
        }
        if let Some(runtime) = self.memory_runtime.as_ref() {
            t = t.with_memory_runtime(Arc::downgrade(runtime));
        }
        if let Some(ref mgr) = self.teammate_manager {
            t = t.with_teammate_manager(mgr.clone());
        }
        if let Some(ref router) = self.message_router {
            t = t.with_message_router(router.clone());
        }
        if let Some(ref inbox) = self.inbox {
            t = t.with_inbox(inbox.clone());
        }
        if let Some(ref writer) = self.raw_memory_writer {
            t = t.with_raw_memory_writer(writer.clone());
        }
        // Weld the run-global Strategy into every spawned subagent's
        // inline prompt (StraTA spec §7). A subagent is a downstream
        // execution node, so it must carry the same system-level
        // Strategy the parent run's prompt does. Mirror the main
        // harness's goal-then-loop precedence (`active_strategy`) and
        // the exact body `StrategyLayer` emits (`render_strategy_summary`,
        // the same string fed into `ResolvedContext.strategy`), so the
        // child's inline `<strategy>` weld is byte-identical to the
        // parent's cached layer. Fail-soft: no Strategy → no call → the
        // child prompt stays byte-identical to the pre-feature baseline.
        if let Some(s) = crate::orchestrator::harness_bridge::active_strategy(
            &request.session_key.to_key_string(),
        )
        .await
        {
            t = t.with_strategy(crate::strategy::render_strategy_summary(&s));
        }
        Ok(t.with_session_mode(session_mode))
    }

    async fn batch_admission(
        &self,
        request: &RunRequest,
        agent: &AgentInstance,
    ) -> Result<
        Option<tokio::sync::OwnedMutexGuard<()>>,
        crate::agents::subagent_tool::BackgroundLaunchError,
    > {
        use crate::agents::subagent_tool::BackgroundLaunchError;
        let key = &request.session_key;
        if !crate::gateway::handoff::desktop_key(key) {
            return Ok(None);
        }
        let permit = self
            .session_run_registry
            .lock_admission(&key.to_key_string())
            .await;
        crate::gateway::handoff::check_registered_turn(key, &request.run_id, agent)
            .await
            .map_err(|_| BackgroundLaunchError::Cancelled)?;
        Ok(Some(permit))
    }

    pub(in crate::gateway::execution_engine) async fn launch_native_loop_batch_item(
        &self,
        request: &RunRequest,
        agent: &AgentInstance,
        dispatch_id: &str,
        input: &serde_json::Value,
        cancel: &CancellationToken,
    ) -> Result<(), ExecutionError> {
        use crate::sandbox::context::{with_exec_workspace_binding, ExecWorkspace};

        if cancel.is_cancelled() {
            return Err(ExecutionError::Cancelled);
        }
        if request.execution_key().agent_id() != agent.id()
            || super::request_scope(request).is_none()
        {
            return Err(ExecutionError::Failed(
                "native batch requires the authorized session and agent".into(),
            ));
        }
        if request.telecom_public.is_some() {
            return Err(ExecutionError::Failed(
                "native batches are unavailable for public telecom sessions".into(),
            ));
        }
        if request
            .workspace_path()
            .is_some_and(|path| !path.is_absolute() || !path.is_dir())
        {
            return Err(ExecutionError::Failed(
                "native batch workspace is unavailable".into(),
            ));
        }
        super::deny_if_over_spend(request)?;

        let workspace = request
            .workspace_override
            .clone()
            .unwrap_or_else(|| ExecWorkspace::Directory(super::run_workspace(request, agent)));
        let directory = crate::gateway::busy_queue::validated_directory(request)?;
        let project_root = request.workspace_path().map(std::path::Path::to_path_buf);
        let role = request.metadata.get("caller_role").cloned();
        let launch = async {
            let turn = self.resolve_turn_permissions(request, agent).await;
            let slash_skill_scope =
                super::super::slash_skill_scope::from_metadata(&request.metadata);
            let policy = turn
                .explicit
                .as_ref()
                .and_then(|policy| policy.for_children());
            if !permits_unattended_subagents(&turn, slash_skill_scope.as_ref()) {
                return Err(ExecutionError::Failed(
                    "current tool policy does not allow unattended subagent dispatch".into(),
                ));
            }

            let extension_manager = crate::gateway::handlers::plugins::get_extension_manager()
                .ok()
                .cloned();
            let hook_executor = match extension_manager.as_ref() {
                Some(manager) => {
                    manager.ensure_loaded().await.map_err(|error| {
                        ExecutionError::Failed(format!(
                            "native batch extension policy unavailable: {error}"
                        ))
                    })?;
                    let snapshot = manager.hook_executor_snapshot().await;
                    (snapshot.hook_count() > 0).then(|| Arc::new(snapshot))
                }
                None => None,
            };
            let visibility = VisibilityCtx::for_authorized_run();
            let mode = self.resolve_turn_mode(request).await?.direct()?;
            let presentation = ToolPresentation::PreserveConfigured;
            let mut core_tools = presentation.effective_core_tools(&self.config.core_tools);
            let (registry, allowed, deferred) = self
                .project_request_tools(
                    &request.run_id,
                    agent,
                    &visibility,
                    extension_manager.as_ref(),
                    slash_skill_scope.as_ref(),
                    presentation,
                    &mut core_tools,
                    true,
                )
                .await?;
            let context = turn.turn_context(request, &request.run_id, true);
            let parent_view = Arc::new(
                build_scoped_request_tool_service(
                    registry,
                    allowed,
                    None,
                    Some(context.without_telecom_authority()),
                    hook_executor,
                    request.execution_key().to_key_string(),
                    policy,
                    turn.tier,
                    true,
                    &core_tools,
                    self.config.truncate_tool_descriptions,
                    deferred,
                    self.tool_health.clone(),
                )
                .with_session_mode(mode),
            );
            let tool = self
                .native_subagent_tool(
                    &request.run_id,
                    request,
                    parent_view,
                    extension_manager.as_ref(),
                    mode,
                    None,
                )
                .await?;
            let pin = request
                .metadata
                .get("workflow_role_pin")
                .map(|value| serde_json::from_str(value))
                .transpose()
                .map_err(|_| ExecutionError::Failed("Invalid workflow role".into()))?;
            tool.launch_supervised(
                dispatch_id,
                input,
                pin.as_ref(),
                cancel,
                tool.acquire_worker(cancel),
                self.batch_admission(request, agent),
            )
            .await
            .map_err(ExecutionError::from)
        };

        super::with_request_scope(
            request,
            crate::gateway::caller_identity::CALLER_ROLE.scope(
                role,
                crate::agents::with_agent_id(
                    Some(agent.id().to_owned()),
                    crate::projects::with_directory_binding(
                        project_root,
                        directory,
                        with_exec_workspace_binding(Some(workspace), Box::pin(launch)),
                    ),
                ),
            ),
        )
        .await
    }

    /// Inner body of the think→act loop. `run_agent_loop` wraps this with the
    /// `BeforeAgentStart` / `AgentEnd` lifecycle hooks and supplies the
    /// pre-resolved extension manager + hook executor snapshot.
    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn run_agent_loop_inner<E: EventEmitter + Send + Sync + 'static>(
        &self,
        run_id: &str,
        request: &RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        deadline: Arc<tokio::sync::Mutex<tokio::time::Instant>>,
        trace_task_id: Option<String>,
        cancel_token: CancellationToken,
        extension_manager: Option<Arc<crate::extension::ExtensionManager>>,
        hooks: &mut super::PhaseHooks,
        hook_session_id: String,
        output: Arc<super::super::helpers::RunOutput>,
        chat_cancellation: Option<&crate::gateway::execution_adapter::ChatRunCancellation>,
    ) -> Result<String, ExecutionError> {
        use crate::tools::directory_transition::{scope, DirectoryTurn};
        let store = agent.session_store();
        // The outer admission scope verified the directory and stamped only
        // callers allowed to choose one. Never derive a grant from tool input.
        let turn = match crate::projects::current_binding() {
            Some(binding)
                if !request
                    .metadata
                    .contains_key(crate::projects::binding::WORKTREE_SESSION)
                    && super::super::turn_mode::is_human_turn(request)
                    && request
                        .metadata
                        .contains_key(crate::projects::DIRECTORY_KEY)
                    && crate::gateway::handlers::session::personal_key(&request.session_key) =>
            {
                let key = request.session_key.clone();
                let store = Arc::clone(&store);
                let events = self.event_bus.clone();
                let cancel = cancel_token.clone();
                Some(DirectoryTurn::new(
                    key.to_key_string(),
                    request.input.clone(),
                    move |path| async move {
                        if cancel.is_cancelled() {
                            return Err("cancelled".into());
                        }
                        crate::gateway::handlers::session::switch_model_directory(
                            store.as_ref(),
                            &key,
                            &path,
                            binding.revision,
                            events.as_deref(),
                            &cancel,
                        )
                        .await
                    },
                ))
            }
            _ => None,
        };
        if let Some(turn) = &turn {
            let _ = output.directory_turn.set(Arc::clone(turn));
        }
        let mut state = PhaseState::default();
        let result = async {
            let response = scope(
                turn.clone(),
                Box::pin(self.run_agent_phase(
                    run_id,
                    request,
                    agent.clone(),
                    emitter.clone(),
                    deadline.clone(),
                    trace_task_id.clone(),
                    cancel_token.clone(),
                    extension_manager.clone(),
                    hooks.executor.clone(),
                    hook_session_id.clone(),
                    output.clone(),
                    chat_cancellation,
                    &mut state,
                )),
            )
            .await?;
            let Some(transition) = turn.as_ref().and_then(|turn| turn.take()) else {
                return Ok(response);
            };
            if cancel_token.is_cancelled() {
                return Err(ExecutionError::Cancelled);
            }
            if let Some(cancellation) = chat_cancellation {
                cancellation.check()?;
            }
            let directory = transition.directory;
            let meta = store
                .get_metadata(&request.session_key)
                .await
                .ok()
                .flatten()
                .ok_or_else(|| {
                    ExecutionError::Failed("session unavailable after directory switch".into())
                })?;
            let binding = crate::gateway::handlers::session::read_directory(&meta)
                .map_err(ExecutionError::Failed)?;
            if !crate::gateway::visibility::session_visible(&meta)
                || crate::gateway::handlers::session::is_room(&meta)
                || binding.clone().into_run().as_ref() != Some(&directory)
                || !directory.selection.available()
            {
                return Err(ExecutionError::Failed(
                    "directory changed before continuation".into(),
                ));
            }
            let cwd = directory.selection.cwd.clone();
            let next = {
                let mut runs = self.active_runs.write().await;
                let active = runs.get_mut(run_id).ok_or(ExecutionError::Cancelled)?;
                output.start_directory_phase(
                    active,
                    request,
                    &binding,
                    transition.remaining_iterations,
                )?
            };
            // Rebuild every directory-dependent layer. No second authority is minted.
            *hooks =
                super::PhaseHooks::prepare(extension_manager.as_deref(), Some(directory)).await?;
            let phase = self.run_agent_phase(
                run_id,
                next,
                agent,
                emitter,
                deadline,
                trace_task_id,
                cancel_token.clone(),
                extension_manager,
                hooks.executor.clone(),
                hook_session_id,
                output.clone(),
                chat_cancellation,
                &mut state,
            );
            let skills = crate::skill::provider::with_turn(
                &next.session_key,
                false,
                &next.metadata,
                Box::pin(phase),
            );
            scope(
                turn.clone(),
                super::with_workspace_context(next, cwd, Some(binding), Box::pin(skills)),
            )
            .await?
        }
        .await;
        let Some(close) = turn.and_then(|turn| turn.take_closer()) else {
            return result;
        };
        let stopped = chat_cancellation.is_some_and(|c| c.begin_terminal_commit().is_err());
        if stopped
            || cancel_token.is_cancelled()
            || matches!(result, Err(ExecutionError::Cancelled))
        {
            close(RunOutcome::Cancelled).await;
            return Err(ExecutionError::Cancelled);
        }
        close(RunOutcome::Errored).await;
        result?;
        Err(ExecutionError::Failed(
            "directory continuation did not start".into(),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_agent_phase<E: EventEmitter + Send + Sync + 'static>(
        &self,
        run_id: &str,
        request: &RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<E>,
        deadline: Arc<tokio::sync::Mutex<tokio::time::Instant>>,
        trace_task_id: Option<String>,
        cancel_token: CancellationToken,
        extension_manager: Option<Arc<crate::extension::ExtensionManager>>,
        hook_executor: Option<Arc<HookExecutor>>,
        hook_session_id: String,
        output: Arc<super::super::helpers::RunOutput>,
        chat_cancellation: Option<&crate::gateway::execution_adapter::ChatRunCancellation>,
        state: &mut PhaseState,
    ) -> Result<String, ExecutionError> {
        let continuing = state.decision.is_some();
        info!(run_id = run_id, "Starting agent loop (think->act)");

        // Effective workspace: if the request carries a per-run `workspace_override`
        // (project mode), use it; otherwise fall back to the agent's stable
        // `~/.aleph/workspaces/{agent_id}` directory.
        //
        // The override was validated as an existing absolute directory by the
        // gateway handler that constructed the RunRequest, but that check is
        // TOCTOU: between handler dispatch and `run_agent_loop` firing, the
        // directory can be unmounted, deleted by another process, or replaced
        // by a non-directory. Re-verify and fail the run cleanly with a
        // user-facing reason rather than discovering the disappearance
        // mid-tool-call. The value itself is `super::run_workspace`, the one
        // derivation every other reader of "where does this run work" uses.
        if let Some(p) = request.workspace_path().filter(|p| !p.is_dir()) {
            error!(
                run_id = run_id,
                project_root = %p.display(),
                "project_root vanished between request and execution"
            );
            return Err(ExecutionError::Failed(format!(
                "project folder no longer exists: {} — pick another folder \
                 or re-create it before retrying",
                p.display()
            )));
        }
        let effective_workspace: std::path::PathBuf = super::run_workspace(request, &agent);

        // Bump `last_used_at` in the project catalogue so the Panel picker
        // can sort by recency without each entry point (CLI, OpenAI-compat,
        // resume, cron, heartbeat) having to remember to fire `projects.touch`
        // themselves. Best-effort: the run continues even when the store
        // write fails (read-only home dir, etc.).
        // Skip catalogue writes for team-worktree runs: their override points
        // at an ephemeral `$TMPDIR` checkout that would otherwise pollute the
        // Panel's recent-projects list with paths that vanish minutes later.
        //
        // A project-room run takes the short branch below instead: since P2
        // Task 7 the room's own `workspace_path` IS the override, so the
        // catalogue row already exists and is addressed by id. Letting it fall
        // into the path lookup would ask an owner-keyed index a question it
        // cannot answer for a shared folder, miss, and auto-register a
        // duplicate personal row for it in every member's recents.
        //
        // ⚠️ The parenthetical this comment used to carry — "`ambient_owner()`
        // is whoever typed, not the room's owner" — was exactly inverted, and
        // the branch stayed correct only by accident. `ambient_owner()` is the
        // run's scope owner, i.e. the room's CREATOR, identically for every
        // member; the resolver that answers with the person who typed is
        // `visibility::ambient_actor()`. Four separate tool-face predicates
        // acquired the same defect by grepping for precedent and landing on a
        // sentence like the old one.
        //
        // Unbound rooms take this branch too, which is new and deliberate: a
        // room with no folder still belongs in the sidebar's recency order,
        // and by id there is nothing to look up by path anyway.
        // Via `request_scope`, not `scope_from_metadata`: a key the room
        // claimed is the room's even when the producer stamped it personal,
        // and a recency order derived from the other answer would leave a room
        // out of the sidebar's ordering for turns its own row counted.
        let room_id = super::request_scope(request).and_then(|attr| match attr.scope {
            crate::scope::ScopeId::Project(id) => Some(id),
            _ => None,
        });
        if let Some(project_id) = room_id {
            tokio::task::spawn_blocking(move || {
                let store = crate::projects::ProjectStore::shared();
                if let Err(e) = store.touch(&project_id) {
                    tracing::debug!(
                        error = %e,
                        project = %project_id,
                        "projects.touch failed; room recency may be stale"
                    );
                }
            });
        } else if request.workspace_override.is_some()
            && !request
                .workspace_override
                .as_ref()
                .is_some_and(crate::sandbox::context::ExecWorkspace::is_owned_worktree)
        {
            let path = effective_workspace.clone();
            // Capture the owner HERE, before the blocking boundary: both
            // ambient-attribution mechanisms are task-locals and are dead
            // inside `spawn_blocking`, so letting the store resolve it there
            // would silently file this user's folder into the legacy owner's
            // recents (and hand them back the owner's row).
            let owner = crate::scope::ambient_owner();
            tokio::task::spawn_blocking(move || {
                let store = crate::projects::ProjectStore::shared();
                match store.find_by_path_for(&path, owner.as_deref()) {
                    Ok(Some(project)) => {
                        if let Err(e) = store.touch(&project.id) {
                            tracing::debug!(
                                error = %e,
                                project = %path.display(),
                                "projects.touch failed; recents ordering may be stale"
                            );
                        }
                    }
                    Ok(None) => {
                        // The user ran with a project_root that is not yet in
                        // the catalogue (CLI / programmatic entry). Register
                        // it so the desktop picker shows it next time.
                        //
                        // This is the writer of `workspace_path` that is
                        // EXEMPT — the census's one UNGATED writer. (The tool
                        // face's `bind_workspace` also bypasses
                        // `require_directory_choice`, but substitutes
                        // `require_operator_tier`; this line substitutes
                        // nothing.) See the census in
                        // `gateway::handlers::projects`'s module doc. Exempt
                        // because it never INTRODUCES a directory: it records
                        // the one this run is already executing in. The
                        // authority for that choice was settled by whichever
                        // producer set `workspace_override` (gated
                        // `project_root`, a gate-written room binding, channel
                        // config, a resumed or inherited workspace). So a new,
                        // ungated SOURCE of `workspace_override` — not a
                        // change here — is what would silently turn this line
                        // into a way to write the column without the gate.
                        if let Err(e) = store.add_for(&path, None, owner.as_deref()) {
                            tracing::debug!(
                                error = %e,
                                project = %path.display(),
                                "projects.add (auto-register) failed"
                            );
                        }
                    }
                    Err(e) => tracing::debug!(error = %e, "projects.find_by_path failed"),
                }
            });
        }

        // Deliberately NO per-run write to the shared `ToolContextHandle`. That
        // mutation was the last cross-run contamination vector: two concurrent
        // runs with different workspaces clobbered each other's handle, and an
        // FsScope-absent reader then saw whichever run wrote last. The per-run
        // `FsScope` published in `run_agent_loop` (see `run_loop/mod.rs`) already
        // carries THIS run's workspace artifact dir — derived from the same
        // `override > agent workspace` fallback as `effective_workspace` — and is
        // *preferred* over the handle at the resolution chokepoint
        // (`expand_input_path`). The write therefore only ever affected the
        // FsScope-absent fallback, where the deterministic construction-time
        // default is safer than a last-writer race. The handle stays as that
        // read-only fallback; runs no longer mutate it. (`effective_workspace`
        // itself reaches the exec layer as the `EXEC_WORKSPACE` task-local
        // published by `run_agent_loop`, not through any tool argument.)

        // === Pre-compute values reusable across retry attempts ===

        // Resolve soul for prompt building (constant across retries).
        let _ = agent.agent_dir();

        // `extension_manager`, `hook_executor` (snapshotted `BeforeToolCall` /
        // `AfterToolCall` / compaction hooks) and `hook_session_id` are
        // resolved once by `run_agent_loop` and threaded in as parameters.

        // Who may see what, for this run: derived once here from the
        // run-loop task-local (`run_agent_loop` published `workspace_override`
        // just above this frame) and handed to every face built below —
        // the plugin tool index here, the MCP join further down. One value
        // per run, not one read per face.
        let visibility = crate::extension::visibility::VisibilityCtx::for_authorized_run();

        // When a plugin COMMAND kicks off this run, restrict the tool surface
        // to its declared `allowed-tools` (written by `execute.rs`'s
        // `slash_skill_pregrant::split` from the slash mode). Without this the
        // LLM sees the agent's full toolset and the command's intent to scope
        // tool use is silently ignored. A SKILL's `allowed-tools` never
        // narrows — it pre-grants (`turn_permissions::apply_pregrant`).
        //
        // Derived ONCE, here, and shared by every tool source joined below —
        // the builtin/plugin retain immediately after this, the MCP join, and
        // the markdown-CLI-skill join. Each source re-deriving the predicate
        // for itself is how the next source that gets joined ends up
        // unfiltered. Spelling, encoding and decoding all live in
        // `slash_skill_scope`; see that module for the tri-state
        // (absent = allow-all / `[]` = deny-all / names = narrow).
        let slash_skill_scope = super::super::slash_skill_scope::from_metadata(&request.metadata);

        // This turn's execution tier + explicit tool permission policy. Resolved
        // by the shared `turn_permissions` module: the slash-command fast path
        // consults the same resolution before it is allowed to dispatch, so the
        // two surfaces cannot enforce different rules.
        // Kept whole rather than destructured: `plan_gate` and `side_question`
        // cross into the turn context together, through
        // `TurnPermissions::turn_context` below, and spreading them into loose
        // locals here is what let the last one resolved be left out of the
        // literal at the far end.
        let turn_permissions = self.resolve_turn_permissions(request, &agent).await;
        let exec_tier = turn_permissions.tier;
        self.bind_workflow_context(
            request,
            run_id,
            &agent,
            &turn_permissions,
            slash_skill_scope.as_ref(),
        )
        .await;
        // This turn's reasoning depth (composer pill / RPC `thinking` param /
        // the model's own `self_config` call, else whatever the session was
        // last stamped with). `None` = send no thinking directive, which is the
        // behaviour every release before this one shipped.
        let think_level = self.resolve_turn_think_level(request).await;
        // This turn's memory mode (`/memory`, the RPC `memory` param, else the
        // session's stamped value, else `[memory] enabled`). Gates the three
        // INJECTED envelopes — curated memory, the wiki orientation index and
        // per-query recall — at the one place they converge in
        // `harness_bridge::prompt_build`. It gates neither the memory tools nor
        // any write: "not injected" is a presentation choice, "not available"
        // and "not recorded" are not, and conflating them is how a model comes
        // to insist it saved something it did not.
        let memory_mode = self.resolve_turn_memory_mode(request).await;
        // Reinstate a `select_model` pin the session row remembers but this
        // process does not (a restart). Must run BEFORE anything below reads
        // `get_session_model` — the three readers are unchanged precisely
        // because the map is correct by the time they look.
        self.rehydrate_turn_model_pin(request).await;

        let _max_loops = agent.config().max_loops as usize;
        let token_budget = agent.config().max_tokens.unwrap_or(500_000);

        // Start this session's route witness clean. A run that ends in an error
        // never reaches the taker in `run_dispatch_and_drain_classified`, and an
        // inherited record would make the *next* run in the same session
        // announce a migration that belonged to the previous one.
        crate::providers::route_witness::clear(&request.session_key.to_key_string());

        // Load conversation history from session (for multi-turn context)
        let before_compress = tokio::time::Instant::now();
        let original_history = crate::gateway::handoff::guard::original_turn(&request.session_key);
        let history = if continuing || !original_history {
            Vec::new()
        } else if let Some(ref sc) = self.session_compactor {
            sc.prepare_history(
                &agent,
                &request.session_key,
                &request.input,
                token_budget as u64,
                hook_executor.as_deref(),
            )
            .await
        } else {
            build_loop_history(&agent, &request.session_key, &request.input).await
        };
        let compress_elapsed = before_compress.elapsed();
        if !compress_elapsed.is_zero() {
            *deadline.lock().await += compress_elapsed;
        }

        // SessionStart — the first turn of a brand-new session (or of one
        // emptied by `reset_session`) has no prior history. Firing here (not inside `src/harness/`) keeps the dumb
        // loop free of lifecycle logic (R10). Observers complete before
        // interceptors contribute context. SessionStart ignores block/deny,
        // matching Claude Code.
        let mut session_start_blocks: Vec<String> = Vec::new();
        if !continuing && original_history && history.is_empty() {
            let blocks = fire_session_start(
                extension_manager.as_deref(),
                hook_executor.as_deref(),
                &hook_session_id,
                run_id,
                &agent,
                exec_tier.cc_permission_mode(),
            )
            .await;
            // These blocks persist as session context. Spill excess to disk
            // and retain a recoverable preview in the shared hook budget.
            if !blocks.is_empty() {
                session_start_blocks.extend(budget_hook_contexts(&hook_session_id, blocks).await);
            }
        }

        // UserPromptSubmit — fires once per run, before the first provider
        // call. Interceptors may abort the run (block/deny) or inject
        // `context:` lines which we wrap into the user's prompt as
        // `<system-reminder>` blocks. This is Claude Code's seam for
        // project-scoped prompt augmentation (sprint context, env reminders,
        // policy nudges) without touching the agent loop's logic.
        //
        // §5.4: this seam is PRE-SEED — the bridge's `seed_history` runs
        // inside the orchestrator dispatch further down, so nothing of this
        // turn is in the log yet when a hook stops it here. Both stop exits
        // therefore journal the same receipt `BeforeAgentStart` writes
        // (`journal_hook_stop`: seed pair + closed run + `Error{HookStop}`;
        // a resume gets only the run bracket) before they return. Only the
        // deny arm's `Err` reaches the user on its own (`RunError`); the
        // prevent_continuation `Ok` string is dropped by `execute.rs`, so
        // there the receipt's projected row is the report itself — see
        // `journal_hook_stop`'s doc for what best-effort costs on each arm.
        // The user's message is persisted verbatim as the session's user turn;
        // the per-turn `<system-reminder>` augmentations below are collected
        // separately into `transient_blocks` and delivered to the model as the
        // non-persisted transient trailing recall message (via
        // `FlowRequest.transient_context` → `HarnessDeps::recall_context`). This
        // keeps the stored user message — and the session title derived from its
        // first-user-message content — equal to the raw input.
        let effective_user_input: String = request.input.clone();
        let mut transient_blocks: Vec<String> = Vec::new();
        for c in &session_start_blocks {
            transient_blocks.push(format!(
                "<system-reminder>\n{}\n</system-reminder>",
                c.trim()
            ));
        }
        if let Some(executor) = hook_executor.as_ref().filter(|_| !continuing) {
            let mut ctx = lifecycle_hook_context(
                &hook_session_id,
                run_id,
                &agent,
                Some(exec_tier.cc_permission_mode()),
            );
            ctx = ctx.with_tool_input(request.input.clone());
            match executor
                .execute_phase(HookEvent::UserPromptSubmit, ctx)
                .await
            {
                Ok((_ctx, hr)) if hr.denied || hr.blocked => {
                    let reason = hr
                        .deny_reason
                        .or(hr.block_reason)
                        .unwrap_or_else(|| "user prompt blocked by hook".to_string());
                    warn!(
                        run_id = run_id,
                        reason = %reason,
                        "UserPromptSubmit hook aborted the run"
                    );
                    // A deny surfaces as `Err`, so the closer says `Errored`
                    // — the same mapping as the `BeforeAgentStart` deny arm.
                    if let Some(cancellation) = chat_cancellation {
                        cancellation.begin_terminal_commit()?;
                    }
                    journal_hook_stop(request, RunOutcome::Errored, &reason).await?;
                    return Err(ExecutionError::Failed(format!(
                        "UserPromptSubmit hook aborted the run: {reason}"
                    )));
                }
                Ok((_ctx, hr)) => {
                    // `prevent_continuation` (Claude-Code `continue: false`):
                    // the hook handled this prompt out-of-band and the agent
                    // must not run. Stop gracefully and surface the hook's
                    // message/context as the run output (NOT an error).
                    if hr.prevent_continuation {
                        let stop_msg = hr.stop_message(
                            "Run halted by UserPromptSubmit hook (prevent_continuation).",
                        );
                        warn!(
                            run_id = run_id,
                            "UserPromptSubmit hook requested prevent_continuation; stopping run"
                        );
                        // `Cancelled`: the run did what the hook asked. Two
                        // reports, two audiences: the receipt is the
                        // transcript row, and the stop text goes out as the
                        // run's FINAL response chunk — the returned `Ok`
                        // string is dropped by `execute.rs` and no
                        // `RunComplete` follows (the drain never ran), so
                        // without the chunk a chat channel gets no reply.
                        if let Some(cancellation) = chat_cancellation {
                            cancellation.begin_terminal_commit()?;
                        }
                        journal_hook_stop(request, RunOutcome::Cancelled, &stop_msg).await?;
                        emitter
                            .emit_response_chunk(run_id, &stop_msg, &stop_msg, 0, true, false)
                            .await;
                        if chat_cancellation.is_some() {
                            super::emit_hook_stop_completion(emitter.as_ref(), run_id, &stop_msg)
                                .await;
                        }
                        return Ok(stop_msg);
                    }
                    // Claude-Code convention for UserPromptSubmit: PLAIN
                    // stdout is injected as context, not just `context:`
                    // lines / JSON additionalContext. Without the `messages`
                    // hop a CC-ecosystem hook that simply prints
                    // "Current sprint: 42" silently did nothing here. Both
                    // kinds then share one budget (`budget_hook_contexts`)
                    // rather than the old split where only plain stdout was
                    // capped and `context:` lines were unbounded.
                    let mut blocks = hr.additional_contexts;
                    blocks.extend(join_messages(&hr.messages));
                    for c in budget_hook_contexts(&hook_session_id, blocks).await {
                        transient_blocks.push(format!(
                            "<system-reminder>\n{}\n</system-reminder>",
                            c.trim()
                        ));
                    }
                }
                Err(e) => warn!(run_id = run_id, error = %e, "UserPromptSubmit hook failed"),
            }
        }

        // A `/command` turn: the command's body renders HERE — after both
        // turn-start seams (`BeforeAgentStart` in `run_agent_loop`, the
        // `UserPromptSubmit` above) let the turn go ahead, so a hook that
        // stops the turn stops its inline commands too — and goes FIRST: it is
        // this turn's instruction, every reminder annotates it. It rides the
        // transient channel, so the persisted user turn stays the raw
        // `/command args` (`slash_command_body` module doc). Its inline
        // commands answer to the permissions this turn's tool gate is built
        // from.
        if let Some(block) = super::super::slash_command_body::render_admitted(
            request,
            &effective_workspace,
            &turn_permissions,
            extension_manager.as_deref(),
            Arc::clone(&self.inline_consent),
            &cancel_token,
        )
        .await?
        {
            transient_blocks.insert(0, block);
        }

        // Prepare the shared catalog before the prompt and effective tool set.
        if let Some(turn) = crate::skill::provider::current_turn() {
            let mode = match &self.app_config {
                Some(config) => config.read().await.execution.prompt_mode,
                None => crate::thinker::prompt_mode::PromptMode::default(),
            };
            let _ = turn
                .prepare(matches!(
                    mode,
                    crate::thinker::prompt_mode::PromptMode::Full
                ))
                .await;
        }

        // Always remind the model to write into its working directory — for both
        // default `~/.aleph/workspaces/{agent_id}` runs and project-scoped runs.
        // Without it the model, asked to save a file, invents an arbitrary
        // absolute path under the user's home instead of writing into its
        // workspace. The *path itself* is not repeated here: the system prompt's
        // `## Runtime Environment` line states it once as `cwd=` (fed by the same
        // `effective_workspace`), so this carries only the behavioural half.
        // Delivered as a transient trailing reminder (never baked into the
        // persisted user message) so the stored message — and the session title
        // derived from it — stays equal to the raw input.
        transient_blocks.push(format!(
            "<system-reminder>\n{}\n</system-reminder>",
            workspace_directive()
        ));

        // Join the per-turn reminders into the ephemeral trailing context the
        // harness bridge appends to the LLM prompt (merged into
        // `HarnessDeps::recall_context`) and never persists. `None` when no
        // reminder applies keeps the pre-feature prompt byte-identical.
        let transient_context =
            (!transient_blocks.is_empty()).then(|| transient_blocks.join("\n\n"));

        // Prepare media now. Archive only after the turn mode has been resolved.
        let request_envelope = request.turn_envelope();
        let local_only = request_envelope.local_only;
        if !continuing && !request.attachments.is_empty() {
            state.pending_media = self.media_processor.as_ref().map(|processor| {
                Arc::new(
                    crate::media::processor::PendingMedia::new(
                        processor.clone(),
                        request.attachments.clone(),
                    )
                    .with_local_only(local_only),
                )
            });
        }
        let pending_media = state.pending_media.clone();
        let attachment_markers: Vec<_> =
            inbound_attachment_markers(&request.attachments, local_only)
                .iter()
                .filter_map(|block| serde_json::to_value(block).ok())
                .collect();

        // === Retry loop: resolve provider → build agent loop → run ===
        const MAX_FALLBACK_ATTEMPTS: usize = 3;
        let mut attempt = state.retries;
        let next_scratchpad_completion = &state.next_scratchpad_completion;
        let callback_state = Arc::new(StreamCallbackState::new(trace_task_id.and_then(
            |task_id| {
                self.state_database.as_ref().map(|db| {
                    let usage_run = crate::teams::usage_run::TeamUsageRun::for_run(
                        run_id,
                        &request.session_key,
                    );
                    Arc::new(TracePersistence::new(db.clone(), task_id).with_usage_run(usage_run))
                })
            },
        )));

        // Whether this run is unattended (autonomous continuation / headless
        // producer). One read, three consumers: the turn context below (so
        // delegation tools can propagate it), `ScopedToolService`'s fail-closed
        // confirm gate, and the redacting trace sink. The same predicate
        // (`is_unattended`) withholds a `/<skill>`'s pre-grant.
        let unattended = crate::gateway::execution_engine::is_unattended(&request.metadata);
        let turn_deadline = *deadline.lock().await;
        if state.decision.is_none() {
            let decision = self
                .execution_mode(
                    request,
                    memory_mode.injects().then_some(agent.as_ref()),
                    &cancel_token,
                    turn_deadline,
                )
                .await?;
            output
                .mode
                .set(decision.resolved())
                .map_err(|_| ExecutionError::Failed("turn mode already selected".into()))?;
            state.decision = Some(decision);
        }
        let decision = state.decision.as_ref().expect("mode selected for the run");
        let session_mode = decision.mode;
        if session_mode == SessionMode::Research && state.research.is_none() {
            let meta = agent
                .session_store()
                .get_metadata(&request.session_key)
                .await
                .map_err(|e| ExecutionError::Failed(e.to_string()))?
                .ok_or_else(|| ExecutionError::Failed("research session unavailable".into()))?;
            let owner = crate::gateway::visibility::effective_owner(&meta);
            state.research = Some(
                crate::research::runtime::Run::begin(
                    request,
                    run_id,
                    &effective_workspace,
                    owner,
                    cancel_token.clone(),
                    meta.message_count > 1 || !super::super::turn_mode::is_human_turn(request),
                )
                .map_err(ExecutionError::Failed)?,
            );
        }
        // Keep study attachments out of generic artifact downloads and prevent
        // unrelated private memory from entering a public research prompt.
        let memory_mode = if session_mode == SessionMode::Research {
            crate::memory::session_memory_mode::MemoryMode::Off
        } else {
            if let Some(media) = pending_media.as_ref().filter(|_| !continuing) {
                archive_inbound_attachments(
                    &request.attachments,
                    &request.session_key.to_key_string(),
                    media.cache_key(),
                    run_id,
                    self.event_bus.as_deref(),
                )
                .await;
            }
            memory_mode
        };
        let mut mode_core_tools = decision
            .presentation
            .effective_core_tools(&self.config.core_tools);

        // Unattended security tax, emitter leg. `UnattendedRedactingSink` below
        // covers the TraceSink leg only — persistence, the scratchpad channel
        // push, the `agent_trace` WS mirror. Everything a run emits as
        // `ResponseChunk` / `ToolStart` / `ToolEnd` / `RunComplete` leaves down
        // THIS leg instead, and `OriginFanoutEmitter` hands
        // `summary.final_response` straight to the bound channel with only
        // `sanitize_final_response` (a `<think>` stripper, not a masker) in the
        // way. So the same final text used to be masked on the trace leg and
        // delivered in the clear to Telegram in the same run.
        //
        // Shadowing here, before every downstream use, is the point: wrapping
        // at one of the two hand-off sites would leave the other unmasked, and
        // the incoming `emitter` is already `OriginFanoutEmitter`-wrapped, so
        // this lands OUTSIDE the fanout — masked bytes reach the channel too.
        // Attended runs keep the original emitter and pay nothing.
        let emitter: Arc<dyn EventEmitter> = if unattended {
            Arc::new(crate::gateway::event_emitter::RedactingEmitter::new(
                emitter,
            ))
        } else {
            emitter
        };

        // Routing context for HITL tools (sandbox escalation,
        // `requires_confirmation`, `ask_user`). Constant across retries.
        // Built by the resolver that owns the permission facts riding in it —
        // see `TurnPermissions::turn_context`.
        let turn_context = turn_permissions.turn_context(request, run_id, unattended);

        // A cold handshake may start configured processes before any tool dispatch.
        let mcp_manager = self.mcp_manager.as_ref().filter(|_| {
            exec_tier != ExecTier::Plan && turn_context.caller_role.as_deref() != Some("guest")
        });
        if let Some(manager) = mcp_manager {
            let access = crate::extension::plugin_target::PluginAccess::for_run();
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
            let prepare = async {
                manager.prepare_scope(&access, deadline).await?;
                manager.wait_for_tool_projection(deadline).await
            };
            tokio::select! {
                biased;
                () = cancel_token.cancelled() => return Err(ExecutionError::Cancelled),
                result = prepare => if let Err(error) = result {
                    tracing::debug!(run_id, %error, "MCP discovery or projection did not settle during preparation");
                },
            }
        }

        // A provider retry belongs to the original turn and its reply scope.
        let panel_submission = super::super::shell_authority::PanelShellSubmission::capture(
            request,
            &agent,
            turn_permissions.shell_policy.clone(),
        );
        let shell_ingress = super::super::shell_authority::ShellIngress::capture(
            turn_permissions.shell_policy.clone(),
            &agent,
            &request.session_key,
            self.channel_registry.get(),
        );
        loop {
            if cancel_token.is_cancelled() {
                return Err(ExecutionError::Cancelled);
            }
            attempt += 1;

            let (loop_registry, allowed_names, deferred) = self
                .project_request_tools(
                    run_id,
                    &agent,
                    &visibility,
                    extension_manager.as_ref(),
                    slash_skill_scope.as_ref(),
                    decision.presentation,
                    &mut mode_core_tools,
                    false,
                )
                .await?;

            // Build parent view ToolService WITHOUT the subagent tool — and
            // without a `/<skill>`'s pre-grant: a person typed that for this
            // turn, and a child's task is model-written
            // (`TurnToolPolicy::for_children`).
            let parent_view_for_children: Arc<dyn crate::tools::service::ToolService> = Arc::new(
                build_scoped_request_tool_service(
                    loop_registry.clone(),
                    allowed_names.clone(),
                    None,
                    Some(turn_context.clone().without_telecom_authority()),
                    hook_executor.clone(),
                    request.execution_key().to_key_string(),
                    turn_permissions
                        .explicit
                        .as_ref()
                        .and_then(|explicit| explicit.for_children()),
                    exec_tier,
                    unattended,
                    &mode_core_tools,
                    self.config.truncate_tool_descriptions,
                    deferred.clone(),
                    self.tool_health.clone(),
                )
                .with_session_mode(session_mode),
            );

            // R5 progress side-channel: when enabled and this run is bound to a
            // user channel, scratchpad progress + watchdog-boundary events
            // mirror to that channel (Telegram / Panel / …). Pure I/O bypass;
            // absent when the channel registry isn't up yet or no channel is
            // bound.
            let locale = crate::gateway::i18n::Locale::from_run_metadata(&request.metadata);
            let scratchpad_target =
                if self.config.scratchpad_progress_push && !turn_context.channel_id.is_empty() {
                    self.channel_registry.get().map(|registry| {
                        super::super::run_trace_sinks::ScratchpadTarget {
                            registry: registry.clone(),
                            channel_id: turn_context.channel_id.clone(),
                            chat_id: turn_context.conversation_id.clone(),
                            locale,
                        }
                    })
                } else {
                    None
                };

            // Trace sinks — built before SubagentTool, which receives them.
            // `RunTraceSinks::build` (`run_trace_sinks.rs`) is the ONE place
            // that decides what this run and its spawned subagents write into:
            //
            // * this run: `[UnattendedRedactingSink if unattended] →
            //   AgentTraceEmitSink → [ScratchpadProgressSink if armed] →
            //   persistence`. The emit sink publishes `agent_trace` frames on
            //   the run's OWN flow channel (created here, handed to `dispatch`
            //   through `FlowRequest.event_tx`), so trace frames take their
            //   `seq` from the same serial drain as the text and tool frames;
            //   the redacting sink wraps OUTSIDE it, so every event is masked
            //   before it is published or persisted.
            // * a subagent's HARNESS LOOP (both spawn twins): `[redact if
            //   unattended] → [scratchpad, sharing this run's queue, if armed]
            //   → nothing`. A child's turns never reach this run's
            //   `agent_trace` frames or its persisted trace — they are not this
            //   run's steps. Background children's progress still reaches the
            //   tracker through `ForwardingTraceSink`.
            // * a subagent's `MeteringProvider`s (the accounting exception):
            //   this run's own chain, so a child's `ProviderUsage` /
            //   `CacheHealthDegraded` are persisted under this run's task for
            //   `teams.usage` and the doctor, and published live only while
            //   this run's strong senders live — a background child's later
            //   usage is persisted only (`agent_trace_emit_sink.rs`, "Why it
            //   holds a `WeakSender`").
            //
            // Sender-lifetime invariant: the only STRONG senders of this
            // channel are the request's (`event_tx`, moved by value into the
            // `FlowRequest` below, dropped when `dispatch` returns) and
            // dispatch's own clone for the harness task; the sink holds a
            // weak half only. Keeping a strong clone in this scope — which
            // awaits the drain — would hang the drain on a harness that
            // returns without `Complete` (`helpers.rs`, the `Ok(Err(_))` arm),
            // waiting for a `Closed` this scope itself prevents. The initial
            // receiver is dropped at once; `dispatch` subscribes its own.
            let (event_tx, initial_rx) = crate::orchestrator::flow_event_channel();
            drop(initial_rx);
            let run_trace_sinks = super::super::RunTraceSinks::build(
                super::super::run_trace_sinks::persistence_leaf(callback_state.clone()),
                scratchpad_target,
                &event_tx,
                Arc::clone(next_scratchpad_completion),
                unattended,
            );
            let trace_sink = run_trace_sinks.run_sink();

            let subagent_tool = Arc::new(
                self.native_subagent_tool(
                    run_id,
                    request,
                    parent_view_for_children,
                    extension_manager.as_ref(),
                    session_mode,
                    Some((&run_trace_sinks, &cancel_token)),
                )
                .await?
                .with_pending_media(run_id, pending_media.clone()),
            );

            let tool_service = build_scoped_request_tool_service(
                loop_registry,
                allowed_names,
                Some(subagent_tool),
                Some(turn_context.clone()),
                hook_executor.clone(),
                request.execution_key().to_key_string(),
                turn_permissions.explicit.clone(),
                exec_tier,
                unattended,
                &mode_core_tools,
                self.config.truncate_tool_descriptions,
                deferred.clone(),
                self.tool_health.clone(),
            )
            .with_caller_loopback(
                request
                    .metadata
                    .get("caller_is_loopback")
                    .is_some_and(|v| v == "true"),
            )
            .with_user_grant(super::super::LiveUserTurn::grant(request))
            .with_session_mode(session_mode)
            .with_workflow_parent(self.orchestrator.get().and_then(|owner| {
                crate::workflow::launch::ParentTurn::from_request(
                    request,
                    run_id,
                    false,
                    cancel_token.clone(),
                    agent.session_store(),
                    owner.session_service.clone(),
                    owner.agent_registry.clone(),
                )
            }))
            .with_remote_clarification(chat_cancellation);
            let tool_service = tool_service
                .with_shell_ingress(shell_ingress.clone())
                .with_panel_submission(panel_submission.clone());
            let tool_service = tool_service.with_paired_shell(
                super::super::shell_authority::PairedShellRoute::for_turn(request, agent.clone()),
            );
            let tool_service = if decision.presentation.includes_code_tools() {
                tool_service.into_code_mode_service()
            } else {
                Arc::new(tool_service)
            };

            // Legacy backfill: a session with `messages` rows but no
            // `session_events` (pre-event-log era) would have its history
            // re-emitted by `seed_session` and re-materialized by the projector
            // → duplicate `messages` rows. Populate the event log directly here
            // (raw store append, bypassing the projector) so `seed_session`'s
            // History guard sees a non-empty log and skips re-seeding. Idempotent
            // and best-effort. The cheap `load_head_seq` gate keeps ongoing
            // (events already present) runs off the message store's read path;
            // only a first turn / legacy continuation reads `get_history`.
            if let (Some(event_store), Some(svc)) = (
                crate::session::store::global_session_event_store(),
                crate::session::service::global_session_service(),
            ) {
                let events_empty = event_store
                    .load_head_seq(&request.session_key)
                    .await
                    .map(|h| h == 0)
                    .unwrap_or(false);
                if original_history && events_empty {
                    if let Ok(legacy_msgs) = agent
                        .session_store()
                        .get_history(&request.session_key, None)
                        .await
                    {
                        let _ = crate::orchestrator::harness_bridge::backfill::backfill_events_from_messages(
                            &request.session_key,
                            svc.as_ref(),
                            event_store.as_ref(),
                            &legacy_msgs,
                        )
                        .await;
                    }
                }
            }

            // Build FlowRequest. A resumed run carries no fresh input — the
            // session event log already holds the full trajectory. The
            // `ResumeCoordinator` sets `metadata["resume"] = "true"`; the
            // harness bridge then skips seeding and replays the log.
            let retry = attempt > 1
                && crate::gateway::handoff::AdmittedTurn::capture(run_id, &request.session_key)
                    .is_some();
            let resume_in_run = continuing || retry;
            let resume = resume_in_run || request.is_resume();
            let (turn_input, feedback_marker) =
                crate::gateway::handlers::agent::AcceptedMessage::feedback_context(request, resume)
                    .await?;
            let flow_input = if resume_in_run {
                state.resume_input()
            } else if resume {
                crate::orchestrator::FlowInput::Resume
            } else if pending_media.is_some()
                || !attachment_markers.is_empty()
                || feedback_marker.is_some()
            {
                // Prior turns already exist in the event log. Seed only this
                // marked turn, never append a second copy of history.
                let mut blocks = attachment_markers.clone();
                blocks.extend(feedback_marker);
                let message = crate::session::events::MessageContent {
                    text: effective_user_input.clone(),
                    blocks,
                    thinking: None,
                    thinking_signature: None,
                };
                match &pending_media {
                    Some(media) => crate::orchestrator::FlowInput::PendingAttachments {
                        message,
                        media: media.clone(),
                    },
                    None => crate::orchestrator::FlowInput::Multimodal(vec![message]),
                }
            } else {
                super::super::helpers::history_to_flow_input(
                    history.clone(),
                    effective_user_input.clone(),
                )
            };

            // Phase 4 (F4): derive the channel's InteractionManifest from
            // the platform string already carried in request.metadata.
            // `paradigm_for_channel_type` maps "cli" → CLI, the messaging
            // channels (telegram/feishu/slack/whatsapp/etc.) → Messaging,
            // web variants → WebRich, and anything unknown → Background.
            // The harness bridge will adapt `OperationalGuidelinesLayer`,
            // `ProtocolTokensLayer`, etc. accordingly.
            let interaction_manifest = request.metadata.get("platform").map(|p| {
                crate::thinker::interaction::InteractionManifest::new(
                    crate::gateway::channel::paradigm_for_channel_type(p),
                )
            });

            // P1 data isolation: this run's owner/scope attribution, resolved
            // through the same reader the session row and the loop task-local
            // use — NOT read back out of `request.metadata`. The raw keys hold
            // the producer's own stamp; `request_scope` is what turns a bound
            // channel conversation's `personal:<speaker>` into the room's
            // scope, so reading them here dropped that upgrade at the harness
            // spawn while the row kept it. That `FlowRequest` carries strings
            // is why this converts (`ScopeId::render`, matching
            // `scope::stamp_metadata`), not why it should read another source.
            // `FlowScope`'s fields are private, so THAT SPELLING of the raw
            // read does not type-check here. Only that shape, though: one
            // public call — `ScopeAttribution::from_persisted` on the raw
            // map, whose signature is exactly the pair a metadata map yields
            // — still reaches this site and compiles, with every lexical
            // layer green. What holds PROVENANCE is behavioural:
            // `tests::the_flow_request_projection_carries_the_room_upgrade`
            // and `::the_projection_round_trips_through_the_dispatch_rebuild`.
            // See that type's doc and `flow_scope_census`'s layer list, which
            // states each layer's bound as a measured case rather than a
            // sentence.
            let scope = super::request_scope_strings(request);
            let req = crate::orchestrator::FlowRequest {
                flow_id: None,
                agent_id: agent.id().to_string(),
                // The same id `execute()` stamps on this run's meta; the
                // bridge writes it on the run's markers (FOLLOW-UP F1).
                run_id: run_id.to_string(),
                input: flow_input,
                channel: request.metadata.get("platform").cloned(),
                session_hint: Some(request.session_key.to_key_string()),
                scope,
                parent_session: None,
                depth: 0,
                tool_service: Some(tool_service.clone()),
                trace_sink: Some(trace_sink),
                // Moved, never cloned: see the sender-lifetime invariant at
                // the channel's creation above.
                event_tx: Some(event_tx),
                interaction_manifest,
                // Project mode — the workspace override flows into
                // `HarnessRunner::run` and lands on the `RunStarted` marker
                // for resume parity.
                workspace_override: request.workspace_path().map(std::path::Path::to_path_buf),
                // D2: forward the per-run iteration cap override so the
                // harness bridge can apply it as the highest-priority layer
                // in `resolve_max_iterations`.
                max_iterations_override: request.max_iterations_override,
                // Ephemeral per-turn reminders (working directory, project
                // CLAUDE.md/AGENTS.md, UserPromptSubmit hook additions).
                // Delivered to the model as the transient trailing recall
                // message and never persisted — see the assembly above.
                // Cloned because this FlowRequest is rebuilt each retry
                // iteration of the enclosing `loop` (mirrors
                // `effective_user_input.clone()`).
                transient_context: transient_context.clone(),
                // Reasoning depth for this turn — resolved above, forwarded to
                // the harness bridge, and finally stamped onto every
                // `RequestPayload` in `think.rs`.
                think_level,
                // This turn's operating envelope. Every field is the SAME value
                // already fed to the machinery it describes, so the prompt can
                // never advertise a regime the runtime does not apply:
                //   - `exec_tier` is the tier handed to the `ScopedToolService`
                //     gate above (codex `<approval_policy>` parity, R9);
                //   - `session_mode` is the concrete profile selected for this run;
                //   - `cwd` is `effective_workspace`, the same path published
                //     as `sandbox::context::EXEC_WORKSPACE` and used by
                //     `WorkspaceSandbox` as this run's jail root — i.e. where a
                //     shell call actually runs, and the anchor for `repo=`/`git=`.
                envelope: crate::thinker::TurnEnvelope {
                    exec_tier: Some(exec_tier),
                    session_mode: Some(session_mode),
                    mode_route_reason: decision.reason.clone(),
                    human_turn: !resume && super::super::turn_mode::is_human_turn(request),
                    mode_binding: decision.binding.clone(),
                    mode_instruction: decision.instruction.clone(),
                    //   - `memory_mode` is the mode `prompt_build` gates the
                    //     three injected memory envelopes on, so the prompt's
                    //     statement about what this turn remembers matches what
                    //     it was actually given.
                    memory_mode: Some(memory_mode),
                    // rust-doctor-disable-next-line excessive-clone
                    cwd: Some(effective_workspace.clone()),
                    //   - `serving_model` is NOT resolvable here: which model
                    //     actually answers is decided after the provider chain
                    //     is built. `runner_impl` fills it in from the same
                    //     `gauge_model` the context gauge and cost estimate
                    //     use, so all three agree.
                    serving_model: None,
                    // `response_language` is bound at the gateway layer
                    // (chat.send / voice / cron) from the request pill /
                    // session default; primary dispatch inherits whatever
                    // the gateway already resolved.
                    response_language: None,
                    // §6.3 per-run facts for the `RunStarted` envelope: the
                    // SAME scope that narrowed the tool surface above, and
                    // the SAME stamp `turn_permissions` read for the
                    // read-only ceiling. Neither is rendered; both are
                    // replayed on resume.
                    allowed_tools: slash_skill_scope.as_ref().map(|scope| {
                        let mut names: Vec<String> = scope.iter().cloned().collect();
                        names.sort();
                        names
                    }),
                    ..request_envelope.clone()
                },
                // This turn's explicit model pick. Cloned because the request is
                // rebuilt on each retry iteration of the enclosing loop.
                // rust-doctor-disable-next-line excessive-clone
                model_directive: request.run_model_directive(),
                // Typed copy of the originating request's provenance; the
                // retry loop rebuilds this FlowRequest but never alters it.
                telecom_public: request.telecom_public.clone(),
            };

            // Named transports can outlive the published eligibility after a
            // reconfiguration. A queued external choice must still be usable.
            request.validate_dispatch_model()?;

            // Dispatch via the orchestrator
            let orchestrator = match self.orchestrator.get() {
                Some(o) => o.clone(),
                None => {
                    error!(
                        run_id = run_id,
                        "Orchestrator not wired; ExecutionEngine::orchestrator empty"
                    );
                    return Err(ExecutionError::Orchestrator(
                        "orchestrator not yet initialised — boot ordering error".to_string(),
                    ));
                }
            };

            let emitter_dyn: Arc<dyn crate::gateway::event_emitter::EventEmitter> =
                Arc::clone(&emitter);

            let mut changes = super::super::shell_native::subscribe_guided();
            super::super::shell_native::wake_online(&tool_service, &cancel_token).await;
            let dispatch_result = {
                let dispatch = super::super::helpers::run_dispatch_and_drain_classified(
                    orchestrator,
                    req,
                    emitter_dyn,
                    run_id,
                    cancel_token.clone(),
                    locale,
                    &output,
                    // Whether THIS attempt still has a successor. It gates whether a
                    // transient failure gets to broadcast a terminal frame: the last
                    // attempt's failure is the run's answer, an earlier one's is not.
                    // Read here rather than inside the helper because the retry
                    // budget is this loop's, and a helper that guessed it would be a
                    // second answer to "how many attempts are there".
                    attempt < MAX_FALLBACK_ATTEMPTS,
                    chat_cancellation,
                );
                let dispatch = crate::context::turn_input::PENDING.scope(turn_input, dispatch);
                let listen = async {
                    while changes.changed().await.is_ok() {
                        super::super::shell_native::wake_online(&tool_service, &cancel_token).await;
                    }
                };
                tokio::select! {result=dispatch=>result, ()=listen=>unreachable!("static guided change sender")}
            };

            match dispatch_result {
                Ok(response) => {
                    // Cleanup runs now (and disarms the RAII guard) so it
                    // stays adjacent to the success log line; the guard's
                    info!(
                        run_id = run_id,
                        attempt = attempt,
                        "Orchestrator dispatch completed"
                    );
                    state.retries = attempt - 1;
                    // A directory change leaves this run open. Only its final phase
                    // knows the partition to use after the task-local scopes close.
                    if let Some(compactor) = self
                        .session_compactor
                        .as_ref()
                        .filter(|_| !crate::tools::directory_transition::ready())
                    {
                        output.compaction.get_or_init(|| {
                            super::super::helpers::CompactionTarget::capture(
                                agent.id(),
                                compactor.project_scoped,
                            )
                        });
                    }
                    return Ok(response);
                }
                Err(super::super::helpers::DispatchFailure::Cancelled) => {
                    return Err(ExecutionError::Cancelled);
                }
                Err(super::super::helpers::DispatchFailure::Transient {
                    provider: prov_name,
                    message,
                }) if attempt < MAX_FALLBACK_ATTEMPTS
                    && !crate::tools::directory_transition::ready() =>
                {
                    if let Some(cancellation) = chat_cancellation {
                        cancellation.check()?;
                    }
                    // The provider that actually failed is `prov_name`, carried
                    // on the failure itself and logged below. It used to *also*
                    // be recorded against a health table — but against
                    // `resolved.provider_name`, the pre-request prediction,
                    // rather than `prov_name`. That table is gone; the circuit
                    // breaker that does gate dialing lives in `FailoverProvider`
                    // and is fed by the walk, which is the only layer that knows
                    // which endpoint the failure came from.
                    warn!(
                        run_id = run_id,
                        attempt = attempt,
                        failed_provider = %prov_name,
                        message = %message,
                        "Provider transient failure via Orchestrator::dispatch — retrying"
                    );
                    // Surface the retry to the user — without this, a full
                    // provider outage looks like minutes of silent "thinking"
                    // before the run finally errors out.
                    let reason: String = message.chars().take(200).collect();
                    emitter
                        .emit_run_retrying(
                            run_id,
                            &prov_name,
                            (attempt + 1) as u32,
                            MAX_FALLBACK_ATTEMPTS as u32,
                            &reason,
                        )
                        .await;
                    continue;
                }
                Err(super::super::helpers::DispatchFailure::Transient {
                    provider: prov_name,
                    message,
                }) => {
                    error!(
                        run_id = run_id,
                        attempt = attempt,
                        failed_provider = %prov_name,
                        message = %message,
                        "Orchestrator dispatch exhausted retries"
                    );
                    return Err(ExecutionError::Failed(format!(
                        "provider {prov_name} transient: {message}"
                    )));
                }
                Err(super::super::helpers::DispatchFailure::Fatal(msg)) => {
                    error!(
                        run_id = run_id,
                        attempt = attempt,
                        error = %msg,
                        "Orchestrator dispatch failed"
                    );
                    return Err(ExecutionError::Failed(msg));
                }
            }
        }
    }
}

fn permits_unattended_subagents(
    turn: &super::super::turn_permissions::TurnPermissions,
    scope: Option<&HashSet<String>>,
) -> bool {
    let policy = turn
        .explicit
        .as_ref()
        .and_then(|policy| policy.for_children());
    !turn.side_question
        && super::super::slash_skill_scope::admits(scope, "subagent")
        && crate::config::types::policies::effective_permission(
            policy.as_ref().map(|p| &p.policy),
            Some(turn.tier),
            super::super::turn_permissions::builtin_tool_facts("subagent"),
        ) == crate::extension::PermissionAction::Allow
}

fn inbound_attachment_markers(
    attachments: &[crate::gateway::channel::Attachment],
    local_only: bool,
) -> Vec<crate::providers::message::ContentBlock> {
    attachments
        .iter()
        // The marker also contains raw bytes and is persisted in the session log.
        .filter(|attachment| !local_only || !crate::media::processor::is_image(attachment))
        .filter_map(|attachment| {
            let bytes = attachment.data.as_ref()?;
            Some(crate::providers::message::ContentBlock::Json {
                value: serde_json::json!({
                    "aleph_attachment": {
                        "name": attachment.filename,
                        "mime_type": attachment.mime_type,
                        "data": base64::engine::general_purpose::STANDARD.encode(bytes),
                    }
                }),
            })
        })
        .collect()
}

#[cfg(test)]
#[tokio::test]
async fn native_subagent_tool_inherits_local_only_from_text_request() {
    use super::super::tests::{gate_test_request, test_engine};
    use crate::agents::subagent_tool::BackgroundLaunchError;
    use crate::orchestrator::{
        FlowError, FlowInput, FlowOutcome, FlowRegistry, FlowSpec, FlowStreamEvent, HarnessRunner,
        Orchestrator,
    };
    use crate::routing::session_key::SessionKey;

    struct UnusedHarness;
    #[async_trait::async_trait]
    impl HarnessRunner for UnusedHarness {
        async fn run(
            &self,
            _: String,
            _: Arc<FlowSpec>,
            _: FlowInput,
            _: Arc<dyn crate::sandbox::Sandbox>,
            _: tokio::sync::broadcast::Sender<FlowStreamEvent>,
            _: CancellationToken,
            _: Option<Arc<dyn crate::tools::service::ToolService>>,
            _: Option<Arc<dyn crate::harness::TraceSink>>,
            _: Option<crate::thinker::InteractionManifest>,
            _: Option<std::path::PathBuf>,
            _: Option<u32>,
            _: Option<String>,
            _: Option<crate::agents::thinking::ThinkLevel>,
            _: crate::thinker::TurnEnvelope,
            _: Option<crate::orchestrator::dispatch::RunModelDirective>,
            _: String,
            _: Option<crate::gateway::telecom::TelecomPublicContext>,
        ) -> Result<FlowOutcome, FlowError> {
            unreachable!("restricted text must be rejected before dispatch")
        }
    }

    let engine = test_engine();
    let orchestrator = Orchestrator::new(
        Arc::new(FlowRegistry::new(HashMap::new())),
        Arc::new(HashMap::new()),
        crate::session::in_process::new_test_session_service(),
        Arc::new(|_| unreachable!("no child sandbox should be created")),
        Arc::new(UnusedHarness),
    )
    .with_agent_registry(Arc::new(crate::agents::AgentRegistry::with_builtins()));
    assert!(engine
        .orchestrator_cell()
        .set(Arc::new(orchestrator))
        .is_ok());
    let mut request = gate_test_request(&SessionKey::main("restricted-text"), "restricted-text");
    request.metadata.insert("local_only".into(), "true".into());
    let tool = engine
        .native_subagent_tool(
            &request.run_id,
            &request,
            Arc::new(crate::tools::NullToolService),
            None,
            SessionMode::Chat,
            None,
        )
        .await
        .unwrap();
    let error = tool
        .launch_supervised(
            &uuid::Uuid::new_v4().to_string(),
            &serde_json::json!({"task": request.input}),
            None,
            &CancellationToken::new(),
            async { unreachable!("restriction must precede worker acquisition") },
            async { unreachable!("restriction must precede batch admission") },
        )
        .await
        .unwrap_err();
    let BackgroundLaunchError::BeforeDispatch(reason) = error else {
        panic!("unexpected launch error: {error:?}");
    };
    assert_eq!(
        reason,
        "local-only dispatch requires a verified local route"
    );
}

#[cfg(test)]
#[test]
fn local_only_attachment_markers_exclude_images_from_session_history() {
    let image = crate::gateway::channel::Attachment {
        id: "photo".into(),
        mime_type: "Image/PNG".into(),
        filename: None,
        size: None,
        url: None,
        path: None,
        data: Some(b"pixels".to_vec()),
        is_voice_note: false,
        is_video_note: false,
    };
    let file = crate::gateway::channel::Attachment {
        id: "text".into(),
        mime_type: "text/plain".into(),
        data: Some(b"note".to_vec()),
        ..image.clone()
    };
    let items = [image, file];
    assert_eq!(inbound_attachment_markers(&items, false).len(), 2);
    let markers = inbound_attachment_markers(&items, true);
    assert_eq!(markers.len(), 1);
    assert!(
        matches!(&markers[0], crate::providers::message::ContentBlock::Json { value }
        if value["aleph_attachment"]["mime_type"] == "text/plain")
    );
}

/// Copy every inbound attachment into the durable artifact store, then ping
/// subscribers that the session's artifact list moved.
///
/// Entirely best-effort: a read-only data directory, an oversized payload or an
/// unreachable URL costs that one attachment, never the user's turn. The
/// attachment still reaches the model through `MediaProcessor` either way.
async fn archive_inbound_attachments(
    attachments: &[crate::gateway::channel::Attachment],
    session_key: &str,
    cache_key: &str,
    run_id: &str,
    event_bus: Option<&crate::gateway::event_bus::GatewayEventBus>,
) {
    let root = match crate::artifacts::ArtifactStore::default_root() {
        Ok(root) => root,
        Err(e) => {
            warn!(error = %e, "cannot resolve the artifact root; inbound attachments not archived");
            return;
        }
    };
    let store = crate::artifacts::ArtifactStore::new(root);
    let cache = crate::media::cache::MediaCache::new();
    let mut stored = 0usize;

    for attachment in attachments {
        // Inline bytes are the common case (Panel and Slack uploads) and need
        // no I/O at all. A `path` or `url` attachment goes through the media
        // cache so the same SSRF policy and 50 MB ceiling apply. Archival
        // and injection share the same run-scoped cleanup boundary.
        let bytes = match attachment.data.clone() {
            Some(bytes) => bytes,
            None => match cache.resolve(attachment, cache_key).await {
                Ok(cached) => match tokio::fs::read(&cached.local_path).await {
                    Ok(bytes) => bytes,
                    Err(e) => {
                        warn!(
                            attachment_id = %attachment.id,
                            error = %e,
                            "cannot read a resolved attachment for archiving"
                        );
                        continue;
                    }
                },
                Err(e) => {
                    warn!(
                        attachment_id = %attachment.id,
                        error = %e,
                        "cannot resolve an attachment for archiving"
                    );
                    continue;
                }
            },
        };

        let filename = attachment
            .filename
            .as_deref()
            .filter(|n| !n.is_empty())
            .unwrap_or(&attachment.id);
        match store
            .put(
                session_key,
                Some(run_id),
                crate::artifacts::ArtifactOrigin::Inbound,
                filename,
                &attachment.mime_type,
                &bytes,
            )
            .await
        {
            Ok(record) => {
                stored += 1;
                tracing::debug!(
                    artifact_id = %record.id,
                    filename = %record.filename,
                    size = record.size,
                    "archived an inbound attachment"
                );
            }
            Err(e) => warn!(
                attachment_id = %attachment.id,
                error = %e,
                "failed to archive an inbound attachment"
            ),
        }
    }

    if stored > 0 {
        publish_artifact_invalidation(event_bus, session_key);
    }
}

/// Broadcast the content-free `session.artifact` ping on the injected bus.
///
/// The frame itself is built in
/// [`crate::gateway::event_emitter::artifact_ping`] — the single source for its
/// shape, shared with the outbound harvest at the tool chokepoint. Only the bus
/// resolution differs between the two producers, and that difference is real:
/// here one was injected, there it has to be looked up.
fn publish_artifact_invalidation(
    event_bus: Option<&crate::gateway::event_bus::GatewayEventBus>,
    session_key: &str,
) {
    let Some(bus) = event_bus else { return };
    crate::gateway::event_emitter::artifact_ping::publish_artifact_ping_on(bus, session_key);
}

/// State observed from the installed projection host before canonical joining.
/// The production selector keeps missing installation distinct from an installed
/// host that is not ready or has failed closed; neither state may fall through to
/// hostless/plugin compatibility.
pub(super) enum CanonicalMcpHostState {
    Missing,
    Unavailable,
    Applied(CanonicalToolCut),
}

/// The selected canonical input for one run-loop request.
pub(super) enum CanonicalMcpProjection {
    HostlessCompatibility,
    MissingHost,
    UnavailableHost,
    Applied(CanonicalToolCut),
}

#[derive(Default)]
pub(super) struct CanonicalToolCut {
    pub(super) entries: Arc<HashMap<String, RegistryEntry>>,
    pub(super) plugin_packages: Arc<PluginPackageVisibility>,
}

/// Read the applied projection after it has caught up with the Tool bindings
/// available at request assembly, including bindings installed on this turn.
pub(super) async fn canonical_mcp_host_state(
    host: Option<&crate::capability::projection_host::ProjectionHost>,
    registry_revision: u64,
) -> CanonicalMcpHostState {
    let Some(host) = host else {
        return CanonicalMcpHostState::Missing;
    };
    let applied = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        host.wait_for_registry_revision(crate::capability::facade::Cursor(registry_revision)),
    )
    .await;
    match applied {
        Ok(Some(snapshot)) => CanonicalMcpHostState::Applied(CanonicalToolCut {
            entries: snapshot.entries,
            plugin_packages: snapshot.plugin_packages,
        }),
        _ => CanonicalMcpHostState::Unavailable,
    }
}

/// Select the canonical input without changing the canonical join itself.
/// This pure seam lets tests exercise applied, missing, and unavailable states
/// without resetting the install-once process slots.
pub(super) fn select_canonical_mcp_projection(
    canonical_registry_present: bool,
    host_state: CanonicalMcpHostState,
) -> CanonicalMcpProjection {
    if !canonical_registry_present {
        return CanonicalMcpProjection::HostlessCompatibility;
    }
    match host_state {
        CanonicalMcpHostState::Missing => CanonicalMcpProjection::MissingHost,
        CanonicalMcpHostState::Unavailable => CanonicalMcpProjection::UnavailableHost,
        CanonicalMcpHostState::Applied(entries) => CanonicalMcpProjection::Applied(entries),
    }
}

impl CanonicalToolCut {
    pub(super) fn join_request(
        &self,
        registry: &mut LoopToolRegistry,
        visibility: &VisibilityCtx,
        visible_mcp: &crate::tools::handlers::McpServerFilter,
        presentation: ToolPresentation,
        admits: impl Fn(&str) -> bool,
    ) -> BTreeSet<String> {
        let winners = plugin_request_winners(self, visibility, &admits);
        join_canonical_tools(
            &self.entries,
            registry,
            |provider, entry| {
                if crate::capability::codemode::is_code_only_tool(provider)
                    && !presentation.includes_code_tools()
                {
                    return None;
                }
                if matches!(
                    entry.descriptor.source,
                    crate::tools::service::ToolSource::Extension { .. }
                ) {
                    let identity = entry.plugin_tool.as_deref()?;
                    let request_name = identity.logical_name.as_str();
                    return winners
                        .get(request_name)
                        .is_some_and(|winner| std::ptr::eq(*winner, identity))
                        .then(|| request_name.to_owned());
                }
                admits(provider).then(|| provider.to_owned())
            },
            visible_mcp,
        )
    }
}

/// Choose an owner for each admitted logical name from the same cut as dispatch.
fn plugin_request_winners<'a>(
    snapshot: &'a CanonicalToolCut,
    visibility: &VisibilityCtx,
    admits: impl Fn(&str) -> bool,
) -> HashMap<&'a str, &'a PluginToolIdentity> {
    use std::collections::hash_map::Entry;

    let mut winners = HashMap::<_, &PluginToolIdentity>::new();
    for entry in snapshot.entries.values() {
        let Some(identity) = entry.plugin_tool.as_deref() else {
            continue;
        };
        let instance = &identity.instance;
        let logical_name = identity.logical_name.as_str();
        if !snapshot
            .plugin_packages
            .allows(&instance.scope, &instance.plugin_id, visibility)
            || !admits(logical_name)
        {
            continue;
        }
        match winners.entry(logical_name) {
            Entry::Vacant(winner) => {
                winner.insert(identity);
            }
            Entry::Occupied(mut winner) => {
                let previous = &winner.get().instance;
                if plugin_tool_owner_order(
                    Some(&instance.scope),
                    &instance.plugin_id,
                    Some(&previous.scope),
                    &previous.plugin_id,
                )
                .is_lt()
                {
                    winner.insert(identity);
                }
            }
        }
    }
    winners
}

/// Project the one canonical capability snapshot into the request's loop
/// registry. The snapshot pairs each handler and descriptor generation, so the
/// loop never observes a handler from one generation with metadata from another.
/// Returns only MCP-sourced names because the deferred MCP tier must not defer
/// builtin or markdown capabilities.
pub(super) fn join_canonical_tools(
    snapshot: &std::collections::HashMap<String, crate::tools::registry::RegistryEntry>,
    registry: &mut crate::tools::runtime::LoopToolRegistry,
    request_name: impl Fn(&str, &RegistryEntry) -> Option<String>,
    visible: &crate::tools::handlers::McpServerFilter,
) -> std::collections::BTreeSet<String> {
    use crate::tools::service::ToolSource;

    let mut mcp_names = std::collections::BTreeSet::new();
    for (name, entry) in snapshot {
        let Some(request_name) = request_name(name, entry) else {
            continue;
        };
        if registry.get(&request_name).is_some()
            || (&request_name != name
                && snapshot.get(&request_name).is_some_and(|other| {
                    !matches!(other.descriptor.source, ToolSource::Extension { .. })
                }))
            || !mcp_handler_admitted(entry.handler.as_ref(), visible)
        {
            continue;
        }
        registry.register(Box::new(
            crate::tools::adapters::McpRegistryTool::from_canonical_entry(entry, visible)
                .with_request_name(request_name.clone()),
        ));
        if matches!(&entry.descriptor.source, ToolSource::Mcp { .. }) {
            mcp_names.insert(request_name);
        }
    }
    mcp_names
}

/// The consumer side of `mcp::spawn_tool_bridge`: every entry of the
/// bridge-maintained registry `snapshot` (kept in sync with every connected
/// server's `tools/list`) becomes an LLM-visible `LoopTool` in `registry`.
/// Its own function so a test can drive it against a real
/// `ToolHandlerRegistry`: inline, deleting a gate here reddened nothing.
///
/// Gates, in order: `is_allowed` (the run's allow-set); face ⑤ of
/// `extension::visibility` — a server a plugin declared joins only when
/// `visible` admits it (the server PROCESS stays global, one manager, one
/// spawn; only its tools' presence on this run's surface is per-project); then
/// builtins win collisions (an existing name is never overwritten). A
/// capability builtin joins bound to `visible` (`bind_visible_servers`): it
/// enumerates or resolves servers at call time, so the same predicate decides
/// what it sees. `allowed_names` is only widened when already non-empty — an
/// empty set means allow-all in `ScopedToolService`, and inserting names would
/// flip it restrictive. Returns the joined names.
#[cfg_attr(not(test), allow(dead_code))]
pub(super) fn join_mcp_tools(
    snapshot: &std::collections::HashMap<String, crate::tools::registry::RegistryEntry>,
    registry: &mut crate::tools::runtime::LoopToolRegistry,
    is_allowed: impl Fn(&str) -> bool,
    visible: &crate::tools::handlers::McpServerFilter,
    allowed_names: &mut std::collections::BTreeSet<String>,
) -> std::collections::BTreeSet<String> {
    let mut joined = std::collections::BTreeSet::new();
    for (name, entry) in snapshot {
        if !is_allowed(name) {
            continue;
        }
        if !mcp_handler_admitted(entry.handler.as_ref(), visible) {
            continue;
        }
        if registry.get(name).is_some() {
            continue;
        }
        let handler = entry
            .handler
            .bind_visible_servers(visible)
            .unwrap_or_else(|| Arc::clone(&entry.handler));
        registry.register(Box::new(
            crate::tools::adapters::McpRegistryTool::from_registry_entry(
                handler,
                &entry.descriptor,
            ),
        ));
        if !allowed_names.is_empty() {
            allowed_names.insert(name.clone());
        }
        joined.insert(name.clone());
    }
    joined
}

/// Face ⑤ gate. A per-server MCP tool passes iff `visible` admits its server;
/// every other handler passes (a capability builtin is bound to `visible`
/// instead of being gated whole — see [`join_mcp_tools`]).
pub(super) fn mcp_handler_admitted(
    handler: &dyn crate::tools::handlers::ToolHandler,
    visible: &crate::tools::handlers::McpServerFilter,
) -> bool {
    match &handler.definition().source {
        crate::tools::service::ToolSource::Mcp { server_id } => visible(server_id),
        _ => true,
    }
}

/// Shared MCP-server visibility derivation used by the run loop and MCP face.
pub(super) use crate::gateway::execution_engine::tool_service_builder::visible_mcp_servers;

#[cfg(test)]
#[tokio::test]
async fn batch_revoked_while_waiting_for_worker_never_registers() {
    use super::super::tests::{gate_test_request, test_engine};
    use crate::agents::subagent_tool::{BackgroundLaunchError, SubagentTool};
    use crate::gateway::{
        handoff::{AdmittedTurn, HandoffFixture},
        subagents::Lease,
    };

    let (fixture, turn) = HandoffFixture::switched().await;
    let agent = fixture.agents.get("second").await.unwrap();
    let request = gate_test_request(&fixture.key, "batch-wake");
    let engine = test_engine();
    let tracker = engine.subagents.tracker().clone();
    let tool = engine.subagents.attach(
        SubagentTool::for_batch_test(tracker.clone(), &fixture.key.to_key_string())
            .with_parent_agent_id("second".to_owned()),
        &request.run_id,
    );
    let (lease, mut started) = Lease::for_test();
    let cancel = CancellationToken::new();
    let dispatch = uuid::Uuid::new_v4().to_string();
    let input = serde_json::json!({"task":"review", "context":"summary"});
    let (entered, mut acquiring) = tokio::sync::oneshot::channel();
    let (release, waiting) = tokio::sync::oneshot::channel();
    let acquire = async {
        entered.send(()).unwrap();
        waiting.await.unwrap();
        Ok(lease)
    };
    let launch = AdmittedTurn::scope(
        Some(turn),
        request.run_id.clone(),
        tool.launch_supervised(
            &dispatch,
            &input,
            None,
            &cancel,
            acquire,
            engine.batch_admission(&request, &agent),
        ),
    );
    tokio::pin!(launch);
    assert!(futures::poll!(&mut launch).is_pending());
    acquiring.try_recv().unwrap();
    assert!(
        fixture
            .agents
            .set_allowed_users("second", Some(vec!["bob".into()]))
            .await
    );
    release.send(()).unwrap();
    assert!(matches!(
        launch.await,
        Err(BackgroundLaunchError::Cancelled)
    ));
    assert!(tracker.flat_nodes(None).is_empty());
    assert!(started().is_none());
}
