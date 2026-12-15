//! `ExecutionEngine` — bridges Gateway requests to the `AgentLoop`.
//!
//! This file contains the struct definition, constructor, builder methods,
//! and the main `execute()` / `get_status()` / `cancel()` public API.
//!
//! Slash command handling lives in `slash_command.rs`.
//! Agent loop execution and streaming live in `run_loop.rs`.

use crate::sync_primitives::Arc;
use std::collections::HashMap;

use tokio::sync::RwLock;
use tracing::info;

use super::{ActiveRun, ExecutionEngineConfig, ExecutionError, RunStatus};
use crate::gateway::agent_env::AgentEnvStore;
use crate::resilience::StateDatabase;

use crate::executor::ToolRegistry;
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

/// Deferred-injected deps for the post-run autonomous-continuation hook.
/// Named struct replacing the old 2-tuple, and carries the goal-loop's objective-gate handler.
/// When `gate` is `None` (no `config.toml [[stop_hooks]]`), loop behavior is unchanged.
#[derive(Clone)]
pub struct ContinuationDeps {
    pub registry: Arc<crate::gateway::agent_instance::AgentRegistry>,
    pub adapter: Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>,
    /// Objective-gate handler (shares the same instance as `StopHookVerifier`), guards
    /// the completion decision of autonomous continuations. `None` → no gate, a `complete`
    /// claim terminates immediately.
    pub gate: Option<Arc<Vec<Arc<dyn crate::verification::stop_hooks::StopHookHandler>>>>,
    /// Gateway event bus for broadcasting autonomous-continuation runs so the
    /// Panel and `aleph watch` see pursuit progress live, and the final reply
    /// fans out to the session's origin channel (G1, R5/R6). `None` in tests /
    /// non-gateway contexts → the continuation falls back to a collect-and-drop
    /// emitter, keeping those paths behavior-identical to before.
    pub event_bus: Option<Arc<crate::gateway::event_bus::GatewayEventBus>>,
}

/// Execution engine that bridges Gateway to the `AgentLoop`
pub struct ExecutionEngine<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> {
    pub(super) config: ExecutionEngineConfig,
    pub(super) active_runs: Arc<RwLock<HashMap<String, ActiveRun>>>,
    /// Per-session run mutual-exclusion (replaces the per-agent `AgentState`
    /// gate — Task 6). Exactly one run may be `Running` per session; sessions
    /// of the same agent no longer contend with each other.
    pub(super) session_run_registry: Arc<super::session_run_registry::SessionRunRegistry>,
    /// Run-lifetime concurrency caps (global + per-agent), held for the whole
    /// run by the [`super::gate::RunSlot`] guard `execute()` binds at
    /// admission (Task 6).
    pub(super) concurrency: Arc<super::concurrency::ConcurrencyLimiter>,
    /// Provider registry for LLM access
    pub(super) provider_registry: Arc<P>,
    /// Tool registry for tool execution
    pub(super) tool_registry: Arc<R>,
    /// Workspace manager for workspace-scoped profile resolution
    pub(super) workspace_manager: Option<Arc<AgentEnvStore>>,
    /// Runtime tool-health cache, shared with the `ToolCatalog` that registers
    /// the probes. The per-request tool service consults it so the model never
    /// receives the schema of a tool whose dependency is dead (no Chromium →
    /// no `browser_*`). `None` in tests / non-gateway contexts, which is
    /// fail-open: every tool stays visible.
    pub(super) tool_health: Option<Arc<crate::tool_metadata::ToolHealthCache>>,
    /// Raw-memory writer, independent of the derived SQLite indexes.
    pub(super) raw_memory_writer: Option<Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>>,
    /// Stable source accessor; concrete compression services belong to each activation.
    pub(super) memory_runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    /// Live app config handle. Read once per turn (not snapshotted at boot) so
    /// an `[policies.exec_tier]` / `[policies.tool_permissions]` change takes
    /// effect on the very next tool call without a restart. `None` in tests /
    /// non-gateway contexts → the global permission layer is all-default.
    pub(super) app_config: Option<Arc<RwLock<crate::Config>>>,
    /// Startup-compiled capability policy used only to decide whether the raw
    /// slash shortcut must fall through to the guarded full loop. The full loop
    /// remains the sole evaluator; `None` preserves compatibility constructors.
    pub(super) capability_policy: Option<Arc<crate::capability::policy::PolicyEngine>>,
    /// Session compactor for hierarchical session summarization
    pub(super) session_compactor: Option<Arc<crate::memory::session_compactor::SessionCompactor>>,
    /// Session manager for auto-topic generation
    pub(super) session_manager: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    /// Event bus for broadcasting session updates
    pub(super) event_bus: Option<Arc<crate::gateway::event_bus::GatewayEventBus>>,
    /// Media processor for multimodal attachment handling (images, audio, etc.)
    pub(super) media_processor: Option<Arc<crate::media::processor::MediaProcessor>>,
    /// Optional resilience database for task/trace persistence.
    pub(super) state_database: Option<Arc<StateDatabase>>,
    /// Teammate manager for named sub-agent team creation/registration.
    pub(super) teammate_manager: Option<Arc<crate::agents::teammates::TeammateManager>>,
    /// Message router for sub-agent `send_message` actions.
    pub(super) message_router: Option<Arc<crate::teams::messages::router::MessageRouter>>,
    /// Inbox for sub-agent `read_inbox` actions.
    pub(super) inbox: Option<Arc<crate::teams::messages::inbox::Inbox>>,
    /// Core-owned subagent state outlives the turn that spawned the child.
    pub(super) subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
    /// Orchestrator handle injected after boot assembly. Populated by boot code
    /// via `orchestrator_cell()`'s `.set(...)` once `initialize_orchestrator`
    /// completes.
    pub(super) orchestrator: Arc<std::sync::OnceLock<Arc<crate::orchestrator::Orchestrator>>>,
    pub(super) mcp_manager: Option<crate::mcp::McpManagerHandle>,
    /// Continuation deps injected after boot assembly so the post-run hook
    /// can enqueue an autonomous continuation in the SAME session when the
    /// session's standing goal has `PursuitMode::Active` and `should_continue`.
    /// Holds (`AgentInstanceRegistry`, self-as-ExecutionAdapter). `None` / empty
    /// until populated via `continuation_cell()` + boot wiring; absent in all
    /// tests and non-production paths, so the hook is a safe no-op by default.
    pub(super) continuation_deps: Arc<std::sync::OnceLock<ContinuationDeps>>,
    /// Deferred channel-registry handle for the R5 progress side-channel.
    /// Shares the same `OnceCell` the boot path populates once channels are
    /// up (see `agent_init` / boot wiring); empty until then, so the progress
    /// sink degrades to a no-op decorator. Only read when
    /// `config.scratchpad_progress_push` is enabled.
    pub(super) channel_registry: crate::tasks::shared::targets::ChannelRegistryCell,
    /// Strategic-planner provider for the naked agent-loop StraTA planner
    /// (round 2). The same provider the goal/loop/workflow tools use, but
    /// gated additionally on `[strategy].plan_naked_loop`: `None` when either
    /// `enabled` or `plan_naked_loop` is off, so the first-message planner
    /// trigger in `execute.rs` stays dormant (fail-soft, P7).
    pub(super) planner_provider: Option<Arc<dyn crate::providers::AiProvider>>,
    /// Capture-filter registry threaded into spawned subagents. When set, a
    /// delegated child's completion fires `on_delegation` memory-extension hooks
    /// and the child's own memory writes go through the capture filter. Shares
    /// the same `Arc<MemoryExtensionRegistry>` the session compactor uses;
    /// `None` (tests / simple engine / no memory extensions) leaves subagent
    /// delegation capture dormant — `dispatch_on_delegation` no-ops on an empty
    /// registry, so this is a fail-soft default (P7).
    pub(super) capture_registry: Option<Arc<crate::memory::extensions::MemoryExtensionRegistry>>,
    /// Deferred handle to the process's single slash-command parser.
    ///
    /// Empty in tests and in simulated mode, which is why the resolver it
    /// backs degrades to "not a slash command" rather than to a second,
    /// weaker derivation: a fallback that resolved `/foo` a *different* way
    /// is precisely the drift this cell exists to remove.
    pub(super) command_parser: crate::command::CommandParserCell,
    /// The consent registry a `/command`'s inline shell commands are checked
    /// against (`slash_command_body::render_admitted`, in the run loop): the
    /// process-wide one a plugin's `hooks.json` commands use. Held here rather
    /// than taken from the run's hook-executor snapshot, which is `None` when
    /// no hook is registered.
    pub(super) inline_consent: Arc<crate::extension::hooks::ShellHookConsent>,
}

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    /// Read just this preference. A write is best-effort and never stamps a replayed envelope.
    pub(super) async fn session_preference<T: Copy + PartialEq>(
        &self,
        request: &super::RunRequest,
        key: &'static str,
        parse: fn(&str) -> Option<T>,
        id: fn(T) -> &'static str,
    ) -> (Option<T>, Option<T>) {
        use crate::gateway::session_snapshot::custom_str;
        use tracing::warn;

        let stored = match &self.session_manager {
            None => Ok(None),
            Some(store) => store.get_metadata(&request.session_key).await,
        };
        let stored = match stored {
            Ok(Some(meta)) => custom_str(&meta, key).and_then(|raw| {
                let value = parse(&raw);
                if value.is_none() {
                    warn!(key, value = %raw, "Unknown session preference skipped");
                }
                value
            }),
            Ok(None) => None,
            Err(e) => {
                warn!(key, error = %e, "Failed to read session metadata");
                None
            }
        };
        self.session_preference_from_snapshot(request, key, stored, parse, id)
            .await
    }

    /// Use the captured value without reading a newer session during authorization.
    pub(super) async fn session_preference_from_snapshot<T: Copy + PartialEq>(
        &self,
        request: &super::RunRequest,
        key: &'static str,
        stored: Option<T>,
        parse: fn(&str) -> Option<T>,
        id: fn(T) -> &'static str,
    ) -> (Option<T>, Option<T>) {
        use crate::gateway::session_store::types::SessionPatch;
        use tracing::warn;

        let requested = request.metadata.get(key).and_then(|s| parse(s));
        let Some(store) = &self.session_manager else {
            return (requested, stored);
        };
        if let Some(choice) = super::knob_to_stamp(requested, stored, request.is_resume()) {
            let value = id(choice);
            let patch = SessionPatch {
                metadata: Some(serde_json::json!({ (key): value })),
                ..Default::default()
            };
            if let Err(e) = store.patch_session(&request.session_key, &patch).await {
                warn!(key, value, error = %e, "Failed to persist session preference");
            }
        }
        (requested, stored)
    }

    /// Create a new execution engine
    pub fn new(
        config: ExecutionEngineConfig,
        provider_registry: Arc<P>,
        tool_registry: Arc<R>,
    ) -> Self {
        let engine = Self {
            session_run_registry: Arc::new(Default::default()),
            concurrency: Arc::new(super::concurrency::ConcurrencyLimiter::new(
                config.max_runs_global,
                config.max_runs_per_agent,
            )),
            config,
            active_runs: Arc::new(RwLock::new(HashMap::new())),
            provider_registry,
            tool_registry,
            workspace_manager: None,
            tool_health: None,
            raw_memory_writer: None,
            memory_runtime: None,
            app_config: None,
            capability_policy: None,
            session_compactor: None,
            session_manager: None,
            event_bus: None,
            media_processor: None,
            state_database: None,
            teammate_manager: None,
            message_router: None,
            inbox: None,
            subagents: Arc::new(crate::gateway::subagents::SubagentsCapability::default()),
            orchestrator: Arc::new(std::sync::OnceLock::new()),
            mcp_manager: None,
            continuation_deps: Arc::new(std::sync::OnceLock::new()),
            channel_registry: Arc::new(tokio::sync::OnceCell::new()),
            planner_provider: None,
            capture_registry: None,
            command_parser: Arc::new(tokio::sync::RwLock::new(None)),
            inline_consent: crate::extension::hooks::ShellHookConsent::shared(),
        };
        super::concurrency_handle::install_global(&engine.concurrency);
        engine
    }

    /// Check inline commands against `consent` instead of the process-wide
    /// registry (a test's own file). Only `#[cfg(unix)]` tests exercise the
    /// consented-shell path, so the setter is gated to match its callers.
    #[cfg(all(test, unix))]
    pub(super) fn with_inline_consent(
        mut self,
        consent: Arc<crate::extension::hooks::ShellHookConsent>,
    ) -> Self {
        self.inline_consent = consent;
        self
    }

    /// Share the gateway's Subagents Capability across tool calls and observations.
    pub fn with_subagents(
        mut self,
        subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
    ) -> Self {
        self.subagents = subagents;
        self
    }

    /// Inject the deferred channel-registry cell so the R5 progress sink can
    /// reach user channels. Pass the same cell the boot path populates
    /// (`tool_registry.channel_registry_cell()`); injecting a clone shares the
    /// underlying `OnceCell`, so the sink sees the registry once boot sets it.
    pub fn with_channel_registry_cell(
        mut self,
        cell: crate::tasks::shared::targets::ChannelRegistryCell,
    ) -> Self {
        self.channel_registry = cell;
        self
    }

    /// Inject the process-wide slash-command parser cell.
    ///
    /// Pass the same cell the boot path fills once the `ToolCatalog` is
    /// populated (`agent_init`'s `command_parser_cell`). Sharing the cell —
    /// rather than each surface constructing its own parser — is what keeps
    /// `chat.send`, `agent.run` and this engine's fallback answering `/foo`
    /// identically.
    #[must_use]
    pub fn with_command_parser_cell(mut self, cell: crate::command::CommandParserCell) -> Self {
        self.command_parser = cell;
        self
    }

    /// Return the orchestrator `OnceLock` handle so boot code can inject the
    /// `Arc<Orchestrator>` after `initialize_orchestrator` completes.
    #[must_use]
    pub fn orchestrator_cell(
        &self,
    ) -> Arc<std::sync::OnceLock<Arc<crate::orchestrator::Orchestrator>>> {
        self.orchestrator.clone()
    }

    /// Return the continuation-deps `OnceLock` handle so boot code can inject
    /// `(AgentRegistry, self-as-ExecutionAdapter)` after the engine is wrapped
    /// in `Arc`. Enables the post-run autonomous-continuation hook in
    /// `execute.rs` without storing a self-referential field at construction
    /// time (same deferred-injection pattern as `orchestrator_cell`).
    #[must_use]
    pub fn continuation_cell(&self) -> Arc<std::sync::OnceLock<ContinuationDeps>> {
        self.continuation_deps.clone()
    }

    /// Admit turn-based compression through the current Memory activation.
    pub fn with_memory_runtime(
        mut self,
        runtime: Arc<crate::memory::runtime::MemoryRuntime>,
    ) -> Self {
        self.memory_runtime = Some(runtime);
        self
    }

    /// Inject the raw-memory store inherited by spawned subagents.
    #[must_use]
    pub fn with_raw_memory_writer(
        mut self,
        writer: Arc<dyn crate::memory::store::raw_memory::RawMemoryStore>,
    ) -> Self {
        self.raw_memory_writer = Some(writer);
        self
    }

    /// Thread the capture-filter registry so spawned subagents inherit it — the
    /// child's memory writes go through the capture filter and its completion
    /// fires `on_delegation` memory-extension hooks. Shares the same registry
    /// the session compactor uses.
    #[must_use]
    pub fn with_capture_registry(
        mut self,
        registry: Arc<crate::memory::extensions::MemoryExtensionRegistry>,
    ) -> Self {
        self.capture_registry = Some(registry);
        self
    }

    /// Inject the strategic-planner provider for the naked agent-loop planner.
    /// `None` (the default) keeps the first-message planner trigger dormant.
    #[must_use]
    pub fn with_planner_provider(
        mut self,
        provider: Option<Arc<dyn crate::providers::AiProvider>>,
    ) -> Self {
        self.planner_provider = provider;
        self
    }

    /// Set a session compactor for hierarchical session summarization.
    #[must_use]
    pub fn with_session_compactor(
        mut self,
        compactor: Arc<crate::memory::session_compactor::SessionCompactor>,
    ) -> Self {
        self.session_compactor = Some(compactor);
        self
    }

    /// Share the live app-config handle so each turn resolves the current
    /// execution tier / tool permissions instead of a boot snapshot.
    #[must_use]
    pub fn with_mcp_manager(mut self, manager: Option<crate::mcp::McpManagerHandle>) -> Self {
        self.mcp_manager = manager;
        self
    }

    pub fn with_app_config(mut self, config: Arc<RwLock<crate::Config>>) -> Self {
        self.app_config = Some(config);
        self
    }

    /// Share the startup-compiled capability policy with the slash fast path.
    /// The fast path only uses its configured-ID presence check and falls
    /// through; admission and facts remain in the guarded full loop.
    #[must_use]
    pub fn with_capability_policy(
        mut self,
        policy: Arc<crate::capability::policy::PolicyEngine>,
    ) -> Self {
        self.capability_policy = Some(policy);
        self
    }

    /// Set session manager and event bus for auto-topic generation.
    pub fn with_session_topic_support(
        mut self,
        session_manager: Arc<dyn crate::gateway::session_store::SessionStore>,
        event_bus: Arc<crate::gateway::event_bus::GatewayEventBus>,
    ) -> Self {
        self.session_manager = Some(session_manager);
        self.session_run_registry.set_event_bus(event_bus.clone());
        self.event_bus = Some(event_bus);
        self
    }

    /// Announce a session update on the global event bus so UI sidebars can
    /// refresh their session list without polling.
    ///
    /// Published directly on the bus (mirrors
    /// `SessionManager::emit_session_updated`) rather than on the per-run
    /// emitter: channel runs use `ReplyEmitter`, which only routes
    /// channel-facing events, so an emitter-side announcement never reaches
    /// the Panel for runs originating from Telegram/Slack/etc.
    /// `origin_channel` is the triggering channel (`metadata["channel_id"]`),
    /// `"gui:chat"` for a Panel run. `origin_run_id` is the run that caused the
    /// update — required, not optional, because every caller of this method is
    /// inside a run and the frame's whole point is that a client can tell ITS
    /// run from somebody else's (see the field's doc on `SessionUpdated`).
    /// The one publisher with no run to name lives elsewhere
    /// (`SessionManager::emit_session_updated`) and passes `None` there.
    pub(super) fn publish_session_updated(
        &self,
        session_key: &crate::gateway::router::SessionKey,
        origin_channel: Option<&str>,
        origin_run_id: &str,
    ) {
        if let Some(bus) = &self.event_bus {
            let frame = crate::gateway::events::GatewayEventFrame::SessionUpdated {
                session_key: session_key.to_key_string(),
                origin_channel: origin_channel
                    .filter(|c| !c.is_empty())
                    .map(|c| c.to_string()),
                origin_run_id: (!origin_run_id.is_empty()).then(|| origin_run_id.to_string()),
            };
            let _ = bus.publish_frame(&frame);
        }
    }

    /// Announce that a turn on `request.session_key` has reached its terminal
    /// edge, whatever that edge was.
    ///
    /// # Why this is a function and not two copies of one statement
    ///
    /// `execute()` has two terminal arms and both must announce. Until
    /// 2026-08-10 only the success arm did, so a run that failed, timed out or
    /// was cancelled ended without any `SessionUpdated` — while the transcript
    /// had in fact moved (the harness appends the user message *before*
    /// dispatch, and the error receipt is persisted). Every surface that
    /// re-hydrates on this frame — a second Panel tab, another member of a
    /// project room, the sidebar row's `updated_at` — kept showing the state
    /// from before the failed turn until the viewer manually reselected the
    /// session.
    ///
    /// The three arguments are derived in exactly one place here rather than
    /// spelled out at each call site: `origin_channel` in particular is read
    /// out of `metadata["channel_id"]`, and a second hand-written copy of that
    /// lookup is precisely the drift this collapses. The two call sites are
    /// pinned by `execute_announces_the_turn_end_on_both_terminal_arms`.
    pub(super) fn announce_turn_end(&self, request: &super::RunRequest) {
        self.publish_session_updated(
            &request.session_key,
            request.metadata.get("channel_id").map(String::as_str),
            &request.run_id,
        );
    }

    /// The run currently claiming `session_key`'s single run slot, if any.
    ///
    /// The registry is the only authority that sees **every** run — Panel,
    /// CLI, channel, cron, resume — because it is the gate they all pass
    /// through (`AgentRunManager::active_runs` only holds Panel-originated
    /// ones). Surfaced so a client that opens a session *while a turn is
    /// already in flight* can bind that run and start rendering from the join
    /// point instead of watching a frozen transcript; see
    /// `handlers::chat::handle_history`.
    ///
    /// Carries no authorization of its own: the caller must already have
    /// established that it may address `session_key`. `handle_history` does
    /// that (`visibility::session_visible`) before it asks.
    #[must_use]
    pub fn active_run_for_session(&self, session_key: &str) -> Option<String> {
        self.session_run_registry.run_id_for(session_key)
    }

    /// How long `run_id` has been running, on the monotonic clock.
    ///
    /// Read from `ActiveRun::admitted_at` rather than `started_at` — see
    /// [`ExecutionAdapter::run_elapsed_ms`](crate::gateway::execution_adapter::ExecutionAdapter::run_elapsed_ms)
    /// for why the wall clock is the wrong reading to take here.
    ///
    /// Resolved from `active_runs` and not from the session registry: the
    /// registry answers "which run", it holds no timing at all. A run that has
    /// already left this map answers `None`, which is the same "I cannot tell"
    /// a caller gets from an adapter with no run table.
    pub async fn run_elapsed_ms(&self, run_id: &str) -> Option<u64> {
        let runs = self.active_runs.read().await;
        let elapsed = runs.get(run_id)?.admitted_at.elapsed().as_millis();
        // Saturating rather than truncating: a run older than 584 million
        // years is not a reading anybody should render, but wrapping it into
        // a small number would render it as "just started".
        Some(u64::try_from(elapsed).unwrap_or(u64::MAX))
    }

    /// Set the media processor for multimodal attachment handling.
    #[must_use]
    pub fn with_media_processor(
        mut self,
        processor: Arc<crate::media::processor::MediaProcessor>,
    ) -> Self {
        self.media_processor = Some(processor);
        self
    }

    /// Share the runtime tool-health cache the `ToolCatalog` writes probes into.
    #[must_use]
    pub fn with_tool_health(mut self, health: Arc<crate::tool_metadata::ToolHealthCache>) -> Self {
        self.tool_health = Some(health);
        self
    }

    /// Set the resilience state database for task/trace persistence.
    #[must_use]
    pub fn with_state_database(mut self, state_database: Arc<StateDatabase>) -> Self {
        self.state_database = Some(state_database);
        self
    }

    /// Set the workspace manager for workspace-scoped profile resolution.
    ///
    /// When set, the engine resolves the user's active workspace at the start
    /// of each run and injects the workspace profile into the prompt builder
    /// and the `workspace_id` into the request context metadata.
    #[must_use]
    pub fn with_workspace_manager(mut self, manager: Arc<AgentEnvStore>) -> Self {
        self.workspace_manager = Some(manager);
        self
    }

    /// Set the teammate manager for named sub-agent team creation/registration.
    #[must_use]
    pub fn with_teammate_manager(
        mut self,
        mgr: Arc<crate::agents::teammates::TeammateManager>,
    ) -> Self {
        self.teammate_manager = Some(mgr);
        self
    }

    /// Set the message router for sub-agent `send_message` actions.
    #[must_use]
    pub fn with_message_router(
        mut self,
        router: Arc<crate::teams::messages::router::MessageRouter>,
    ) -> Self {
        self.message_router = Some(router);
        self
    }

    /// Set the inbox for sub-agent `read_inbox` actions.
    #[must_use]
    pub fn with_inbox(mut self, inbox: Arc<crate::teams::messages::inbox::Inbox>) -> Self {
        self.inbox = Some(inbox);
        self
    }

    /// Get the number of currently active (non-completed) runs
    pub async fn active_run_count(&self) -> usize {
        self.active_runs.read().await.len()
    }

    /// Snapshot of the run-lifetime `ConcurrencyLimiter`'s slot usage
    /// (`global_in_use` / `global_total`, per-agent rows, and queue depth),
    /// surfaced via `gateway.metrics.run_concurrency` (Task 8, audit 3.4).
    #[must_use]
    pub fn concurrency_snapshot(&self) -> super::ConcurrencySnapshot {
        self.concurrency.snapshot()
    }

    /// Session keys with a run currently in flight in the authoritative
    /// in-memory admission gate (`SessionRunRegistry`).
    #[must_use]
    pub fn running_sessions(&self) -> Vec<String> {
        self.session_run_registry.running_keys()
    }

    /// Running session keys and their revision from a single registry read.
    #[must_use]
    pub fn running_sessions_snapshot(&self) -> (u64, Vec<String>) {
        self.session_run_registry.running_snapshot()
    }

    #[cfg(test)]
    pub(in crate::gateway) fn claim_session_for_test(
        &self,
        key: &crate::routing::session_key::SessionKey,
    ) {
        assert!(self
            .session_run_registry
            .try_claim(key, &key.to_key_string()));
    }

    /// Get the status of a run
    pub async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
        let runs = self.active_runs.read().await;
        runs.get(run_id).map(|run| RunStatus {
            run_id: run_id.to_string(),
            state: run.state.clone(),
            started_at: Some(run.started_at),
            completed_at: run.completed_at,
            steps_completed: run.steps_completed,
            current_tool: run.current_tool.clone(),
        })
    }

    /// Cancel a run
    pub async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        let (cancel_tx, cancel_token) = {
            let runs = self.active_runs.read().await;
            match runs.get(run_id) {
                Some(run) => match run.cancel_tx {
                    Some(ref tx) => (tx.clone(), Some(run.cancel_token.clone())),
                    None => return Err(ExecutionError::RunNotActive(run_id.to_string())),
                },
                None => return Err(ExecutionError::RunNotFound(run_id.to_string())),
            }
        };
        // Lock released before await
        // `try_send`, not `send`: the channel holds one token, and a stop
        // that arrives while the previous token is still queued would block
        // inside the stop path itself. A failed `try_send` means the channel
        // already carries a pending cancel, so the run still observes it.
        let _ = cancel_tx.try_send(());
        // The coarse token wakes the run loop's select. The run's own token is
        // what a fast-path dispatch — which never runs that select — watches.
        if let Some(token) = cancel_token {
            token.cancel();
        }
        info!("Sent cancellation signal for run {}", run_id);
        Ok(())
    }

    /// The session a live run belongs to. Inverse of
    /// [`Self::active_run_for_session`]; see
    /// [`crate::gateway::execution_adapter::ExecutionAdapter::session_of_run`]
    /// for why a run-id-addressed stop needs it.
    #[must_use]
    pub async fn session_of_run(
        &self,
        run_id: &str,
    ) -> Option<crate::routing::session_key::SessionKey> {
        self.active_runs
            .read()
            .await
            .get(run_id)
            .map(|r| r.request.session_key.clone())
    }

    /// Stop everything this session owns.
    ///
    /// "Owns" is wider than "is keyed on": it covers the session's own run, the
    /// delegated child runs the background tracker attributes to it, and the
    /// `/btw` side session derived from it. That last one is not a new kind of
    /// reach — a side session is a derived child, and it was invisible to this
    /// walk only because nothing told the walk about the derivation. Leaving it
    /// out made a side question unstoppable from every surface a user has: the
    /// only other way in is `chat.abort` with the run id, and no client is shown
    /// a btw run's id.
    ///
    /// Channel-facing seam for `/stop` and Panel `chat.abort`: channels know
    /// their session key, not the engine-internal run id.
    ///
    /// Returns the run id of whatever it stopped, preferring this session's own
    /// — the caller turns `Some` into "stopped" and `None` into "nothing was
    /// running", and a stopped side question must not be reported as nothing.
    ///
    /// # `Err` is never folded into "nothing was running"
    ///
    /// Only `Ok` may assert something about what was there. `cancel` fails with
    /// `RunNotActive` (the run is registered but has no cancel channel — it
    /// exists and cannot be stopped) or `RunNotFound` (it finished between the
    /// read and the send). Answering `Ok(None)` to either would tell the user
    /// nothing was running about a session where something was, so the side
    /// walk's error is reported rather than swallowed.
    ///
    /// It is reported only when there is nothing else to say, though: a side
    /// fault must not void a receipt for a main run that really was stopped.
    /// That asymmetry is the whole reason this is a `match` and not a `?`.
    pub async fn cancel_session(
        &self,
        session_key: &crate::routing::session_key::SessionKey,
    ) -> Result<Option<String>, ExecutionError> {
        let own = self.cancel_runs_keyed_on(session_key).await?;
        // One level deep by construction: `side_session_of` answers `None` for a
        // key that is already derived, so this cannot walk into a phantom
        // session nothing ever ran on.
        let side = match crate::gateway::btw::side_session_of(session_key) {
            Some(side) => self.cancel_runs_keyed_on(&side).await,
            None => Ok(None),
        };
        match (own, side) {
            // A stop that worked stays a stop, whatever the side walk found.
            (Some(own), _) => Ok(Some(own)),
            (None, Ok(side)) => Ok(side),
            (None, Err(e)) => Err(e),
        }
    }

    /// The single-session half of [`Self::cancel_session`]: the run keyed on
    /// this exact session, plus the delegated children attributed to it.
    ///
    /// Reuses the same same-session predicate as the busy-input paths
    /// (`find_steering_target_id`, with no run excluded — the empty exclusion id
    /// never matches a real run).
    ///
    /// Delegated member runs use engine run IDs. Background subagents use
    /// their tracker tokens. Both use the same root-session selection.
    async fn cancel_runs_keyed_on(
        &self,
        session_key: &crate::routing::session_key::SessionKey,
    ) -> Result<Option<String>, ExecutionError> {
        let target = {
            let runs = self.active_runs.read().await;
            super::steering::find_steering_target_id(&runs, "", session_key)
        };
        // Cancel the leader's own run (if any).
        let own = match target {
            Some(run_id) => {
                self.cancel(&run_id).await?;
                Some(run_id)
            }
            None => None,
        };
        // Also cancel any in-flight delegated child runs owned by this
        // session, regardless of whether the leader had its own run.
        let tracker = self.subagents.tracker();
        let root = session_key.to_key_string();
        for child in tracker.running_runs_of_session(&root) {
            tracker.cancel_in_scope(&child, Some(&root));
            let _ = self.cancel(&child).await;
        }
        Ok(own)
    }
}
