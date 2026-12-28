//! `ScopedToolService` — bridges `LoopToolRegistry` + `SubagentTool` to `ToolService`.
//!
//! Adapts the Gateway-side `LoopToolRegistry` (with optional `SubagentTool`,
//! `ToolRefreshSource`, and hook decorator) to the `ToolService` trait consumed
//! by `AgentHarness`. This is a read-only adapter; it does not modify the
//! underlying registry.
//!
//! ## Layout
//! - `traits` — public extension points (`ToolDefinitionRewriter`)
//! - `builder` — `new` + every `with_*` + small shape/helper utilities
//! - `gate_chain` — the ordered rule chain that decides (and NAMES) what gates a call
//! - `dispatch` — execute pipeline (`execute_inner` + hook seams + Layer-2 + sanitize)
//! - `artifact_harvest` — settles `_media` tool output into the artifact store
//! - `ledger` — what the signed operation ledger records at this chokepoint
//! - this module — `ScopedToolService` struct + `ToolService` trait impl

// `pub(crate)` for one reason: the slash-command fast path bypasses
// `ScopedToolService` entirely and has to reach the same harvest, or its media
// would be the only kind that never lands in the artifact store.
pub(crate) mod artifact_harvest;
mod builder;
mod cat_guard;
mod deferred;
pub(in crate::tools) mod dispatch;
pub(crate) use dispatch::{McpReadEntry, McpReadScope};
mod gate_chain;
mod ledger;
mod progressive_disclosure;
mod search_steer;
mod traits;

// The sub-agent allowlist wrapper refuses calls *above* this chokepoint; its
// refusals still belong on the signed ledger, in the same record shape.
pub(crate) use ledger::record_allowlist_refusal;

#[cfg(test)]
mod production_policy_tests;
#[cfg(test)]
mod tests;
// POSIX-only: the hooks under test are `sh` commands.
#[cfg(all(test, unix))]
mod hook_block_tests;
#[cfg(all(test, unix))]
mod refusal_tests;
// POSIX-only: the skills' inline commands under test run through `sh`.
#[cfg(all(test, unix))]
mod skill_inline_tests;

#[cfg(test)]
pub(crate) use crate::tools::dispatch_verdict::current_dispatch_verdict;
pub use deferred::DeferredTools;
pub use progressive_disclosure::ProgressiveDisclosureRewriter;
pub use traits::ToolDefinitionRewriter;

use std::collections::BTreeSet;

use arc_swap::ArcSwap;
use async_trait::async_trait;
use futures::future::BoxFuture;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::agents::subagent_tool::SubagentTool;
use crate::extension::hooks::HookExecutor;
use crate::sandbox::exec_approval::gate::ApprovalRequester;
use crate::session::events::ToolOutput;
use crate::sync_primitives::Arc;
use crate::tool_metadata::ToolHealthCache;
use crate::tools::runtime::{LoopTool, LoopToolRegistry};
use crate::tools::service::{ToolDefinition, ToolError, ToolService, ToolSource};

/// Selects the representation produced after a tool has already crossed the
/// normal admission and execution pipeline.
///
/// Model-facing calls keep the existing budgeted text representation. RPC
/// callers need the structured value so a valid protocol envelope is not
/// destroyed by a prompt-size budget before it reaches the transport.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) enum ResultTransport {
    #[default]
    ModelContext,
    StructuredRpc,
}

pub(super) enum ConfigApprovalRequester {
    Operator(Arc<crate::approval::OperatorApprovalRequester>),
    Generic(Arc<dyn ApprovalRequester>),
}

/// Identify the narrow legacy compatibility shape that has no canonical
/// descriptor but still carries an explicit plugin usage owner.
fn is_descriptorless_plugin_compat(tool: &dyn LoopTool) -> bool {
    tool.capability_descriptor().is_none()
        && matches!(
            tool.usage_origin(),
            Some(crate::tools::usage::UsageOrigin::Plugin(_))
        )
}

// =============================================================================
// ScopedToolService
// =============================================================================

/// Adapts a `LoopToolRegistry` snapshot to the `ToolService` consumer trait.
///
/// Construction:
/// ```text
/// ScopedToolService::new(registry, allowed)
///     .with_subagent_tool(tool)
/// ```
///
/// `allowed` is a set of permitted tool names. Empty = allow-all.
pub struct ScopedToolService {
    pub(super) inner: Arc<LoopToolRegistry>,
    pub(super) code_mode_service: std::sync::Weak<Self>,
    /// Optional link to the unique canonical capability store, not a second map.
    /// `None` is projection-only fixture construction; production must bind the
    /// store before building either primary or subagent parent views.
    pub(super) canonical_registry: Option<Arc<crate::tools::registry::ToolHandlerRegistry>>,
    /// Handle to the mounted Zahir facade for canonical lease validation.
    /// This is a reference to the existing authority, never a second source.
    pub(super) canonical_facade: Option<Arc<crate::capability::zahir_facade::ZahirFacade>>,
    pub(super) live_builtin_allowlist: &'static [&'static str],
    /// Startup restrictions shared with the mounted canonical facade.
    pub(super) capability_policy: Option<Arc<crate::capability::policy::PolicyEngine>>,
    /// Resource restrictions from the trusted caller that owns this tool service.
    pub(super) resource_visibility: crate::capability::ownership::VisibilityScope,
    visible_mcp_servers: Option<crate::tools::handlers::McpServerFilter>,
    pub(super) allowed: BTreeSet<String>,
    pub(super) subagent_tool: Option<Arc<SubagentTool>>,
    /// Extension-shipped hook executor. Fires `BeforeToolCall` interceptors
    /// (`block/deny/ask/update_input`) and `AfterToolCall`/`AfterToolCallFailure`
    /// observers around every tool execution. `None` = no extension hooks.
    pub(super) hook_executor: Option<Arc<HookExecutor>>,
    /// Session identifier surfaced into `HookContext` for extension hooks
    /// (env var `SESSION_ID`, log correlation). Empty string when unset.
    pub(super) hook_session_id: String,
    /// Transport used to obtain user confirmation. `None` = no approval
    /// channel wired, so confirm-required tools fail closed (denied).
    pub(super) approval_requester: Option<Arc<dyn ApprovalRequester>>,
    /// Operator-targeted approval requester for config-tier tools (Phase 2b
    /// sudo). Distinct from `approval_requester` (which routes to the
    /// requester's OWN channel for `requires_confirmation`); this routes to the
    /// server operator. `None` → config gate hard-rejects (fail closed).
    pub(super) config_approval_requester: Option<ConfigApprovalRequester>,
    /// Routing context of the agent turn this service serves. When set,
    /// `execute()` scopes it into the `TURN_CONTEXT` task-local so HITL tools
    /// (sandbox escalation, `requires_confirmation`, `ask_user`) can route a
    /// prompt back to the originating channel.
    pub(super) workflow_parent: Option<crate::workflow::launch::ParentTurn>,
    pub(super) turn_context: Option<crate::tools::turn_context::TurnContext>,
    pub(super) caller_is_loopback: bool,
    pub(super) user_grant: Option<crate::tools::turn_context::UserGrant>,
    pub(super) desktop_invocation: Option<crate::gateway::desktop_capability::DesktopInvocation>,
    pub(super) remote_clarification: Option<crate::gateway::execution_adapter::ChatRunCancellation>,
    pub(super) shell_ingress:
        Option<Arc<crate::gateway::execution_engine::shell_authority::ShellIngress>>,
    pub(super) panel_submission:
        Option<Arc<crate::gateway::execution_engine::shell_authority::PanelShellSubmission>>,
    pub(super) paired_shell:
        Option<crate::gateway::execution_engine::shell_authority::PairedShellRoute>,
    /// Layer 2 of the tool-result budget: persists oversized outputs to
    /// disk and replaces them with a compact marker before they enter
    /// the conversation history.
    pub(super) result_store: Option<Arc<crate::tools::result_store::ToolResultStore>>,
    /// Layer 2 representation for the transport consuming this service.
    pub(super) result_transport: ResultTransport,
    pub(super) schema_cache: ArcSwap<Option<(u64, Arc<[crate::tool_metadata::ToolDefinition]>)>>,
    pub(super) cache_generation: std::sync::atomic::AtomicU64,
    /// Optional runtime health cache. When set, `list()` and
    /// `metadata_schema()` strip tools whose probe reports Unhealthy
    /// (and the entry hasn't expired) so the LLM never sees a tool whose
    /// dependencies are dead.
    pub(super) health: Option<Arc<ToolHealthCache>>,
    /// Last observed health-cache generation. Bumping this on a generation
    /// drift invalidates the `schema_cache`, so a tool flipping
    /// healthy↔unhealthy retransmits to the LLM on the next turn.
    pub(super) last_health_generation: std::sync::atomic::AtomicU64,
    /// Request-time tool definition rewriters. Applied per tool in
    /// attachment order from `list()` and (on cache miss) from
    /// `metadata_schema()`. See [`ToolDefinitionRewriter`].
    pub(super) definition_rewriters: Vec<Arc<dyn ToolDefinitionRewriter>>,
    /// Tools dropped from `list()` / `metadata_schema()` (the "deferred"
    /// exposure tier) but kept executable + describable. Empty = no-op.
    /// Populated at the request seam from the MCP tool set when
    /// `[tools] defer_mcp_tools` is on.
    ///
    /// Shared (not owned) with `ToolSearchTool`, which SHRINKS it: a tool the
    /// model discovers via `tool_search` is promoted back into the native tool
    /// array so it can actually be called. It used to be an immutable set, which
    /// made every deferred tool permanently uncallable — see [`DeferredTools`].
    pub(super) deferred: Arc<DeferredTools>,
    /// Last `deferred.generation()` folded into `cache_generation`. Mirrors
    /// `last_health_generation`: a discovery must invalidate the cached schema,
    /// or the promoted tool stays absent from the array anyway.
    pub(super) last_deferred_generation: std::sync::atomic::AtomicU64,
    /// Merged tool permission policy (global → agent → channel, most
    /// restrictive wins; see `ToolPermissionsConfig::merge`). `Deny` tools are
    /// hidden from `list()` / `describe()` and rejected at `execute()`;
    /// `Ask` tools route through the confirmation gate exactly like
    /// `confirm_tools`. `None` = no policy configured (allow-all default,
    /// byte-identical to pre-wiring behavior).
    pub(super) tool_permissions: Option<crate::config::types::policies::ToolPermissionsConfig>,
    /// The names whose exact `allow` entry in [`Self::tool_permissions`] is a
    /// `/<skill>`'s `allowed-tools:` pre-grant rather than an entry a person
    /// wrote. The entry lifts the tier's name-level `Ask` like any other; it
    /// does NOT count as the operator's decision about the tool
    /// ([`Self::explicitly_named`]), so the argument-level cards stay. Empty
    /// on every turn that is not a skill's.
    pub(super) pregranted: BTreeSet<String>,
    skill_pregrant: Option<SkillPregrantPolicy>,
    /// Effective execution tier for this turn (global → session → channel
    /// clamp, resolved by the run loop). Consulted by `permission_for` only
    /// for tools no explicit override names, and it reads the tool's DECLARED
    /// metadata, not its name. `None` = no tier wired (unit tests, pre-boot);
    /// the production path always wires one via `build_request_tool_service`.
    pub(super) exec_tier: Option<crate::config::types::policies::ExecTier>,
    pub(super) session_mode: Option<crate::config::types::policies::SessionMode>,
    /// True when this service serves an UNATTENDED run (an autonomous goal
    /// continuation — no human on the channel). Confirm-gated tools fail closed
    /// (auto-denied) instead of awaiting an approval that can never arrive.
    /// Defaults `false`; interactive turns are unaffected.
    pub(super) unattended: bool,
}

// =============================================================================
// ToolService trait impl
// =============================================================================

struct SkillPregrantPolicy {
    grant: Arc<crate::skill::provider::SkillPregrant>,
    baseline: crate::config::types::policies::ToolPermissionsConfig,
}

tokio::task_local! {
    static SKILL_PREGRANT_VALIDATION: (Arc<crate::skill::provider::SkillPregrant>, bool);
    pub(super) static PINNED_CODE_WORKER_INPUT: String;
    pub(super) static PINNED_ACP_WORKER_CANCEL: CancellationToken;
}

pub(crate) fn pinned_acp_worker_cancel() -> Option<CancellationToken> {
    PINNED_ACP_WORKER_CANCEL.try_with(Clone::clone).ok()
}

pub(crate) fn is_pinned_worker_launch() -> bool {
    PINNED_CODE_WORKER_INPUT
        .try_with(|name| name == "subagent")
        .unwrap_or(false)
}

impl ScopedToolService {
    async fn in_turn_scope<T>(&self, handler: impl std::future::Future<Output = T>) -> T {
        let handler = crate::tools::turn_context::TURN_CALLER_IS_LOOPBACK
            .scope(self.caller_is_loopback, handler);
        let handler =
            crate::tools::turn_context::USER_GRANT.scope(self.user_grant.clone(), handler);
        let Some(turn) = self.turn_context.clone() else {
            return handler.await;
        };
        crate::sandbox::context::SESSION_ID
            .scope(
                turn.session_key.clone(),
                crate::tools::turn_context::TURN_CONTEXT.scope(turn, handler),
            )
            .await
    }

    pub(crate) fn native_approval(&self) -> Option<&crate::approval::OperatorApprovalRequester> {
        match self.config_approval_requester.as_ref()? {
            ConfigApprovalRequester::Operator(requester) => Some(requester),
            ConfigApprovalRequester::Generic(_) => None,
        }
    }

    pub(crate) fn into_code_mode_service(mut self) -> Arc<Self> {
        Arc::new_cyclic(|service| {
            self.code_mode_service = service.clone();
            self
        })
    }

    pub(crate) async fn execute_code_mode_child(
        &self,
        name: &str,
        input: Value,
        cancel: CancellationToken,
        claim: crate::tools::concurrency::ConcurrencyClaim,
    ) -> Result<ToolOutput, ToolError> {
        use crate::tools::execution_journal::ExecutionJournal;
        let parent = ExecutionJournal::in_handler().ok_or_else(|| ToolError::PermissionDenied {
            name: name.into(),
            reason: "Code Mode requires a journaled parent call".into(),
        })?;
        parent
            .dispatch_child_with_claim(name, claim, self.execute_with_cancel(name, input, cancel))
            .await
    }
    pub(crate) async fn execute_code_worker_child(
        &self,
        name: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        use crate::tools::execution_journal::ExecutionJournal;
        let parent = ExecutionJournal::in_handler().ok_or_else(|| ToolError::PermissionDenied {
            name: name.into(),
            reason: "Code workers require a journaled parent call".into(),
        })?;
        parent
            .dispatch_child(
                name,
                PINNED_CODE_WORKER_INPUT
                    .scope(name.into(), self.execute_with_cancel(name, input, cancel)),
            )
            .await
    }

    /// Run any probe whose cached verdict is missing or expired, then snapshot.
    ///
    /// Nothing else in the process drives `ToolHealthCache::refresh`, so without
    /// this the cache stays empty forever, `is_healthy` answers `true` for every
    /// missing entry, and the three retain gates below — plus the
    /// `<tool_runtime_state>` block built from `unhealthy_iter()` — are
    /// unreachable. The probes were registered at boot and never ran: on a
    /// machine with no Chromium the model still received all ~24 `browser_*`
    /// schemas every turn and burned a call finding out.
    ///
    /// Cost is bounded by construction: `needs_refresh` is false for a name with
    /// no probe and TTL-gated otherwise (the browser probe's TTL is well over
    /// 30 s), `refresh` is single-flight through a `OnceCell`, and each probe is
    /// hard-capped at `PROBE_DEADLINE` (200 ms). Running the stale ones
    /// concurrently makes the worst case one 200 ms wait per TTL window, not one
    /// per probe.
    ///
    /// `metadata_schema()` is sync and cannot await this; it reads whatever the
    /// cache holds and re-bumps its own generation when `health.generation()`
    /// moves, so a refresh performed here reaches it on the next read.
    async fn refreshed_health_snapshot(&self) -> Option<crate::tool_metadata::HealthSnapshot> {
        let health = self.health.as_ref()?;
        let stale: Vec<String> = health
            .probe_names()
            .into_iter()
            .filter(|name| health.needs_refresh(name))
            .collect();
        if !stale.is_empty() {
            futures::future::join_all(stale.iter().map(|name| health.refresh(name))).await;
        }
        Some(health.snapshot())
    }

    /// The gated definition list both `list()` and `metadata_schema()`
    /// publish: loop tools projected to `ToolDefinition`, the subagent tool
    /// appended, then the allow / deny / health / deferred gates **in this
    /// order**, then the request-time rewriter pass (after gating, so removed
    /// tools are not visited). One derivation so the two readers cannot
    /// drift: `metadata_schema()` previously re-spelled this body with
    /// "Mirror list()" comments.
    ///
    /// `health_snap` is ONE snapshot for the whole call, so the health gate is
    /// consistent across every tool. `list()` passes a freshly refreshed one
    /// (`refreshed_health_snapshot`); the sync `metadata_schema()` passes the
    /// cache's current snapshot.
    fn gated_definitions(
        &self,
        health_snap: Option<&crate::tool_metadata::HealthSnapshot>,
    ) -> Vec<ToolDefinition> {
        let mut defs: Vec<ToolDefinition> = self
            .inner
            .tool_definitions()
            .into_iter()
            .map(|d| {
                let metadata = Self::builtin_metadata(
                    &d.name,
                    d.concurrent_safe,
                    d.requires_confirmation,
                    d.max_duration_ms,
                );
                ToolDefinition {
                    name: d.name,
                    description: d.description,
                    input_schema: d.parameters,
                    source: ToolSource::Builtin,
                    metadata,
                }
            })
            .collect();

        // Append subagent tool if configured.
        if let Some(ref st) = self.subagent_tool {
            defs.push(Self::subagent_definition(st.as_ref()));
        }

        // Apply allowed-set filter. `is_allowed` exempts the attached
        // subagent so it survives the retain even when `allowed` is non-empty
        // and doesn't list "subagent" (which it never does — see is_allowed).
        defs.retain(|d| self.is_allowed(&d.name));

        // Permission-policy gate: a `Deny` tool is invisible to the LLM —
        // listing it would only invite calls that `execute()` rejects. The one
        // exception is a denial plan mode itself created; see
        // `is_hidden_from_model`.
        defs.retain(|d| !self.is_hidden_from_model(&d.name));

        // Health gate: strip any tool whose probe reports a non-expired
        // Unhealthy. Tools without a registered probe pass through (the
        // snapshot reports them healthy by default).
        if let Some(snap) = health_snap {
            defs.retain(|d| snap.is_healthy(&d.name));
        }

        // Deferred-tier drop: remove tools deferred out of the model's initial
        // list. They stay executable (execute resolves against self.inner) and
        // describable, and are discoverable via `tool_search`.
        if !self.deferred.is_empty() {
            defs.retain(|d| !self.is_deferred(&d.name));
        }

        // Request-time rewriter pass: extensions / host code may rewrite
        // descriptions or schemas without touching the underlying registry
        // entry. Runs after gating so removed tools are not visited.
        self.rewrite_request_definitions(&mut defs);

        defs
    }

    fn rewrite_request_definitions(&self, definitions: &mut [ToolDefinition]) {
        self.apply_definition_rewriters(definitions);
        // Human PTY mutations stay on the operator RPC. AI jobs use the Bash lease.
        if let Some(terminal) = definitions
            .iter_mut()
            .find(|d| d.name == "terminal_capability")
        {
            terminal.description = "List the operator's terminal sessions. For AI terminal jobs use bash only when it advertises interactive commands.".into();
            terminal.input_schema = serde_json::json!({
                "type": "object", "additionalProperties": false,
                "properties": {"operation": {"type":"string", "const":"list"}},
                "required": ["operation"]
            });
        }
        if let Some(bash) = definitions
            .iter_mut()
            .find(|definition| definition.name == "bash")
        {
            #[cfg(target_os = "linux")]
            if self.can_offer_shell_jsonl() {
                crate::builtin_tools::bash_jsonl::extend_definition(bash);
            }
            if self.can_offer_git_dialogue() {
                crate::builtin_tools::bash_interaction::extend_definition(bash);
                if let Ok(route) = self.shell_route() {
                    crate::builtin_tools::bash_interaction::extend_terminal_definition(
                        bash,
                        &route.terminal_adapters(),
                    );
                }
            }
        }
    }
}

#[async_trait]
impl ToolService for ScopedToolService {
    fn journals_tool_execution(&self) -> bool {
        true
    }
    #[cfg(all(feature = "test-helpers", target_os = "linux"))]
    fn paired_shell_test_service(&self) -> Option<&Self> {
        Some(self)
    }

    /// The tier this chokepoint will enforce, straight from the method the
    /// gate itself calls — including a `PlanGate` that a human has already
    /// released. One derivation, two readers (the gate, and the sub-agent
    /// prompt that has to describe the gate).
    fn enforced_exec_tier(&self) -> Option<crate::config::types::policies::ExecTier> {
        self.effective_exec_tier()
    }

    /// The derivation this service's own Layer-2 footer uses (the inherent
    /// `recovery_tools`, which method resolution picks over this one) — one
    /// derivation, read here by the harness's Layer-3 spill.
    fn recovery_tools(&self) -> crate::tools::result_processing::RecoveryTools {
        Self::recovery_tools(self)
    }

    async fn list(&self) -> Vec<ToolDefinition> {
        // Refresh stale probes, then take a single snapshot so the health
        // gate is consistent across every tool in this list call.
        let health_snap = self.refreshed_health_snapshot().await;
        self.gated_definitions(health_snap.as_ref())
    }

    /// `list()` plus the deferred tier: everything `execute()` would actually
    /// dispatch. Deferred tools are hidden from the model's tool array but are
    /// still executable, so tool-name repair must consider them — otherwise a
    /// correct call to a deferred tool misses the Exact tier and the Fuzzy tier
    /// rewrites it into whichever resident tool happens to look similar.
    ///
    /// The allow / deny / health gates still apply: those tools are not
    /// dispatchable, and offering them to the repairer would let it "fix" a call
    /// into something `execute()` will reject.
    async fn dispatchable_list(&self) -> Vec<ToolDefinition> {
        let mut defs = self.list().await;
        if self.deferred.is_empty() {
            return defs;
        }
        let visible: std::collections::BTreeSet<String> =
            defs.iter().map(|d| d.name.clone()).collect();
        let health_snap = self.health.as_ref().map(|h| h.snapshot());
        for name in self.deferred.snapshot().iter() {
            if visible.contains(name) {
                continue;
            }
            if !self.is_allowed(name) || self.is_hidden_from_model(name) {
                continue;
            }
            if health_snap.as_ref().is_some_and(|s| !s.is_healthy(name)) {
                continue;
            }
            if let Some(def) = self.describe(name).await {
                defs.push(def);
            }
        }
        defs
    }

    async fn describe(&self, name: &str) -> Option<ToolDefinition> {
        // Enforce allowed filter first.
        if !self.is_allowed(name) {
            return None;
        }
        // Permission-policy gate mirrors list(): Deny tools don't exist
        // from the consumer's point of view.
        if self.is_hidden_from_model(name) {
            return None;
        }

        // Check subagent tool.
        let mut def = if let Some(ref st) = self.subagent_tool {
            if st.name() == name {
                Some(Self::subagent_definition(st.as_ref()))
            } else {
                self.inner.get(name).map(Self::loop_tool_to_definition)
            }
        } else {
            self.inner.get(name).map(Self::loop_tool_to_definition)
        };

        // Honor request-time rewriters so a `describe()` consumer (per-tool
        // budget probe, single-tool catalogue refresh) sees the same
        // definition that `list()` / `metadata_schema()` would publish.
        if let Some(ref mut d) = def {
            self.rewrite_request_definitions(std::slice::from_mut(d));
        }
        def
    }

    async fn execute(&self, name: &str, input: Value) -> Result<ToolOutput, ToolError> {
        // Backward-compat shim: callers that don't have a CancellationToken
        // get a never-fired one. The real per-call cancel is plumbed via
        // `execute_with_cancel` from the harness Act phase.
        self.execute_with_cancel(name, input, CancellationToken::new())
            .await
    }

    async fn execute_with_cancel(
        &self,
        name: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        self.execute_with_cancel_effective(name, input, cancel)
            .await
            .0
    }

    async fn execute_protected_input(
        &self,
        name: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> Result<ToolOutput, ToolError> {
        if self.session_mode == Some(crate::config::types::policies::SessionMode::Research) {
            return Err(ToolError::PermissionDenied {
                name: name.into(),
                reason: "research requires a confirmed study plan".into(),
            });
        }
        let handler = self.in_turn_scope(self.dispatch_protected_shell(name, input, cancel));
        if let Some(parent) = crate::tools::execution_journal::ExecutionJournal::in_handler() {
            return parent.dispatch_child(name, handler).await;
        }
        handler.await
    }

    /// [`Self::execute_with_cancel`], plus the post-guardrail `effective_input`
    /// the handler actually ran with (see
    /// [`ToolService::execute_with_cancel_effective`]). The second tuple
    /// element is `Some(input)` only when the call crossed the dispatch line.
    async fn execute_with_cancel_effective(
        &self,
        name: &str,
        input: Value,
        cancel: CancellationToken,
    ) -> (Result<ToolOutput, ToolError>, Option<Value>) {
        if crate::tools::protected_input::is_protected(name, &input) {
            return (
                self.execute_protected_input(name, input, cancel).await,
                None,
            );
        }
        if let Some(parent) = crate::tools::execution_journal::ExecutionJournal::in_handler() {
            let handler = async {
                Box::pin(self.execute_with_cancel_effective(name, input, cancel))
                    .await
                    .0
            };
            return (parent.dispatch_child(name, handler).await, None);
        }

        use futures::FutureExt;
        use std::panic::AssertUnwindSafe;
        use tracing::Instrument;

        // Per-call span mirrors opencode's `Effect.withSpan("Tool.execute", …)`.
        // Attributes mirror its `tool.name` / `session.id` / `tool.call_id`
        // contract; `tool.idempotent` is Aleph's extra (drives the one-shot
        // retry gate). Span lives across the whole dispatch — confirm gate,
        // pre-/post-hooks, retry, layer-2 budget — so downstream tracing
        // consumers see a single span tree per LLM tool call.
        let idempotent = crate::tools::retry::is_idempotent_builtin_name(name);
        let span = tracing::info_span!(
            "tool.execute",
            "tool.name" = %name,
            "tool.idempotent" = idempotent,
            "session.id" = %self.hook_session_id,
        );

        // Scope the turn's routing context so HITL tools (sandbox escalation,
        // `requires_confirmation`, `ask_user`) can reach the originating
        // channel, and the turn's `session_key` into `SESSION_ID` so exec-class
        // tools (`code_exec` / `bash` / `code_check`) discover the active
        // session via `sandbox::context::current_session()` and target the
        // right per-session workspace. The gateway path never funnels through
        // `invoke_with_session_trace`, so without this it would refuse every
        // exec call with "no active session context" and the model would loop
        // on the deterministic failure. Both are scoped here — the immediate
        // caller of every tool's `execute` — so they stay visible without
        // crossing a `tokio::spawn`.
        //
        // The exec tier is read INSIDE the inner async block, not snapshotted
        // before the move. A `PlanGate::release()` that fires during a
        // scratchpad chain should be visible to `lift_ask_under_full_tier`
        // during the SAME dispatch, not the next one — snapshotted tiers
        // would silently keep a Plan decision in place for the current call
        // after the gate had already flipped. Reading the gate's atomic
        // `Acquire` here costs nothing (one `Relaxed`/`Acquire` load) and
        // keeps the lift's verdict aligned with the live tier.
        //
        // We need to clone the bits of `self` that the tier-read uses BEFORE
        // `self` is consumed by the inner `async move` — `effective_exec_tier`
        // would otherwise read self after self was moved.
        let exec_tier_fallback = self.exec_tier;
        let turn_for_tier = self.turn_context.clone();
        let execution = Box::pin(self.execute_inner(name, input, cancel));
        let fut = self.in_turn_scope(execution);

        let fut = async move {
            match self.session_mode {
                Some(mode) => {
                    crate::tools::turn_context::TURN_SESSION_MODE
                        .scope(mode, fut)
                        .await
                }
                None => fut.await,
            }
        };

        // Publish the turn's resolved exec tier alongside its routing context
        // (`TURN_EXEC_TIER`, consumed by `approval::lift_ask_under_full_tier`).
        // The tier is read INSIDE the scope future, so a `PlanGate` flip made
        // during the inner dispatch is reflected in the tier the lift reads.
        let fut = async move {
            let tier = turn_for_tier
                .as_ref()
                .and_then(|t| t.plan_gate.as_ref())
                .map(|g| g.tier())
                .or(exec_tier_fallback);
            match tier {
                Some(t) => {
                    crate::tools::turn_context::TURN_EXEC_TIER
                        .scope(t, fut)
                        .await
                }
                None => fut.await,
            }
        };

        // Publish whether this call may run a skill's inline shell commands
        // (`TURN_INLINE_SHELL`, consumed by `skill_read`): the one rule every
        // inline face applies, over this turn's caller role and what this
        // gate itself answers for `bash` on this call — not a second reading
        // of the policy layers.
        let inline_shell = async {
            let refusal = self.inline_shell_refusal();
            crate::tools::turn_context::TURN_INLINE_SHELL
                .scope(refusal, fut)
                .await
        };
        let fut = async {
            match &self.skill_pregrant {
                Some(policy) if self.pregranted.contains(name) => {
                    let verified = policy.grant.revalidate().await;
                    SKILL_PREGRANT_VALIDATION
                        .scope((policy.grant.clone(), verified), inline_shell)
                        .await
                }
                _ => inline_shell.await,
            }
        };
        // Nested service calls must judge their own gates with no outer proof.
        let fut: BoxFuture<'_, (Result<ToolOutput, ToolError>, Option<Value>)> = Box::pin(fut);
        let fut = crate::tools::dispatch_verdict::without_admission(fut);

        // Contain a panic raised anywhere below this seam — gate chain, hook
        // stages, tool body — to the call that raised it. The Act phase polls
        // tool futures inline (`stream::iter(..).buffer_unordered`), with no
        // per-call task, so an escaping unwind kills the harness task: every
        // in-flight sibling is drop-cancelled and the run dies with a generic
        // "completion dropped" receipt naming neither the tool nor the panic.
        // Caught here — below every gate, above the harness — a panic
        // costs one call: siblings run on and the model gets an attributed
        // error it can route around. `Execution` is deliberately non-retryable
        // (`is_retryable`): a deterministic panic re-panics on a respin.
        //
        // `AssertUnwindSafe` is required because the captured `self` (registry
        // handle, hook executor, approval channels) is not `UnwindSafe`. It is
        // sound under the repo-wide poisoned-lock policy — lock sites recover
        // with `unwrap_or_else(|e| e.into_inner())` — so a lock the panicking
        // tool held is still usable by the next call.
        //
        // The unwind jumps over this call's post-hooks, ledger entry and
        // artifact harvest; that is the price of catching at the outermost
        // seam rather than putting a catch inside every gate stage.
        let journaled = crate::tools::execution_journal::ExecutionJournal::current().is_some();
        match AssertUnwindSafe(fut.instrument(span)).catch_unwind().await {
            Ok((result, effective_input)) => {
                (result, if journaled { None } else { effective_input })
            }
            Err(payload) => {
                let cause = crate::utils::panic_payload::panic_message(&*payload);
                tracing::error!(
                    tool = %name,
                    panic = %cause,
                    "panic in tool dispatch; contained to this call"
                );
                // A panicked handler DID cross the dispatch line, but its
                // `effective_input` was captured in a stack local that the
                // unwind dropped, so it is lost here. Fail closed: return
                // `None` rather than a guessed input. The call still gets a
                // (sanitized) ToolError receipt below, so it is answered and
                // never dangling — no marker is required for it anyway.
                (
                    Err(Self::sanitize_tool_error(
                        name,
                        ToolError::Execution {
                            name: name.to_string(),
                            cause: format!("tool panicked: {cause}"),
                        },
                    )),
                    None,
                )
            }
        }
    }

    async fn call_concurrency_claim(
        &self,
        name: &str,
        input: &Value,
    ) -> crate::tools::concurrency::ConcurrencyClaim {
        use crate::tools::concurrency::ConcurrencyClaim;
        // Canonicalize the emitted name first, mirroring `execute_gated`:
        // the gates below and the inner claim lookup must judge the SAME
        // spelling the registry will actually execute. Without this the two
        // sides diverge on alias forms (`file.ops` vs `file_ops`) — the
        // allow-filter misses on the literal name and the inner claim lookup
        // falls to the conservative `Global` instead of the tool's real
        // bounded scope.
        let resolved = self.inner.resolve(name);
        let canonical = resolved.map(|t| t.name().to_string());
        let name: &str = canonical.as_deref().unwrap_or(name);
        // Subagent dispatch and disallowed tools are whole-world exclusive so
        // they can never join a parallel batch. Everything else — INCLUDING
        // approval-gated calls — surfaces the inner tool's bounded scope.
        if let Some(ref st) = self.subagent_tool {
            if st.name() == name {
                return ConcurrencyClaim::global();
            }
        }
        if !self.is_allowed(name) {
            return ConcurrencyClaim::global();
        }
        if let Some(registry) = &self.canonical_registry {
            if !self.inner.is_request_local(name)
                && !resolved.is_some_and(is_descriptorless_plugin_compat)
            {
                // Scheduling cannot pin the generation dispatch will capture, so
                // the live handler's claim here only groups the batch. Dispatch
                // re-checks it against the captured handler and the final input
                // (`concurrency::scheduled_claim`) and refuses a call whose claim
                // changed, so neither a replacement nor a hook rewrite can widen
                // a parallel call. MCP handlers are rebound to the request's
                // servers at dispatch, so their claim is not known here. Only a
                // `Shared` claim is taken: a mutation's paths are lexical here
                // and resolved (symlinks, worktree remaps) only when it runs, so
                // every other claim stays `Global` and keeps the batch serial.
                let target = if self.live_builtin_allowlist.contains(&name) {
                    Some((name, &crate::tools::service::ToolSource::Builtin))
                } else {
                    resolved
                        .and_then(|projection| projection.capability_descriptor())
                        .map(|descriptor| (descriptor.name.as_str(), &descriptor.source))
                };
                let claim = target.and_then(|(projected, source)| {
                    let lease = registry.capture_entry(projected)?;
                    let entry = lease.entry();
                    (&entry.descriptor.source == source
                        && !matches!(source, crate::tools::service::ToolSource::Mcp { .. }))
                    .then(|| entry.handler.concurrency_claim(input))
                });
                return claim
                    .filter(|claim| *claim == ConcurrencyClaim::Shared)
                    .unwrap_or_else(ConcurrencyClaim::global);
            }
        }
        // Approval gates (confirm / permission-Ask / tier-argument / operator /
        // hook-Ask) no longer force `Global`. They used to, because the
        // approval path recovered the gated call's id by scanning for the
        // newest `ToolCallRequested` for this tool NAME — unambiguous only
        // when a gated call could never share a batch with a same-name
        // sibling. Correlation is now the ambient
        // [`crate::approval::CallIdentity`] the harness scopes around each
        // execute future: exact per call, immune to guardrail rewrites and
        // same-name siblings. The pending-approval store is a keyed map with
        // one oneshot per entry (`ExecApprovalManager`), so multiple cards
        // pend concurrently, each stamped with its own call id — disjoint
        // gated mutations (two Auto-tier `file_ops` deletes on different
        // paths, `node_invoke` on different nodes) now parallelize, and their
        // approval cards stack instead of queueing behind 120 s serial waits.
        // The underlying RESOURCE claim still governs: a gated `bash` remains
        // `Global` because bash's own claim is `Global`, not because it is
        // gated.
        self.inner
            .call_concurrency_claim(name, input)
            .unwrap_or_else(ConcurrencyClaim::global)
    }

    fn metadata_schema(&self) -> Arc<[crate::tool_metadata::ToolDefinition]> {
        self.schema(false)
    }

    fn inference_schema(&self) -> Arc<[crate::tool_metadata::ToolDefinition]> {
        self.schema(true)
    }
}

impl ScopedToolService {
    fn schema(&self, publish_native: bool) -> Arc<[crate::tool_metadata::ToolDefinition]> {
        use std::sync::atomic::Ordering;

        // Bump generation if the health cache rotated (a probe flipped
        // healthy↔unhealthy or `invalidate_all` fired). This keeps the
        // metadata schema cache aligned with the same gating snapshot
        // that `list()` sees.
        if let Some(health) = &self.health {
            let live_gen = health.generation();
            let prev = self.last_health_generation.swap(live_gen, Ordering::AcqRel);
            if prev != live_gen {
                self.cache_generation.fetch_add(1, Ordering::AcqRel);
            }
        }

        // Same treatment for the deferred tier: `tool_search` promoting a tool
        // out of it must show up in the very next array the provider sees.
        {
            let live_gen = self.deferred.generation();
            let prev = self
                .last_deferred_generation
                .swap(live_gen, Ordering::AcqRel);
            if prev != live_gen {
                self.cache_generation.fetch_add(1, Ordering::AcqRel);
            }
        }

        let gen_now = self.cache_generation.load(Ordering::Acquire);
        // The paired route can lose its live authority without a registry or
        // health generation change. Derive its profile from current owners.
        let cacheable = self.paired_shell.is_none();

        if cacheable {
            if let Some(ref cached) = **self.schema_cache.load() {
                if cached.0 == gen_now {
                    return Arc::clone(&cached.1);
                }
            }
        }

        // Cache miss: rebuild the gated list (one derivation with `list()`;
        // this sync path reads the cache's current health snapshot rather than
        // refreshing probes), then convert to the metadata form.
        let health_snap = self.health.as_ref().map(|h| h.snapshot());
        let mut defs = self.gated_definitions(health_snap.as_ref());
        if publish_native
            && self.paired_shell.is_some()
            && self.turn_context.is_some()
            && matches!(
                self.config_approval_requester,
                Some(ConfigApprovalRequester::Operator(_))
            )
        {
            if let Some(bash) = defs.iter_mut().find(|definition| definition.name == "bash") {
                crate::gateway::execution_engine::shell_native::advertise(self, bash);
            }
        }
        // Direct descriptor-field projection. No `ToolCapabilityDescriptor` is
        // available here: `self.inner` is a `LoopToolRegistry` of trait objects
        // carrying only name/description/schema/flags, so we project the fields
        // we have rather than fabricating a revision-1 descriptor.
        let schema: Arc<[crate::tool_metadata::ToolDefinition]> = defs
            .iter()
            .map(ToolDefinition::to_metadata_definition)
            .collect::<Vec<_>>()
            .into();
        if cacheable {
            self.schema_cache
                .store(Arc::new(Some((gen_now, Arc::clone(&schema)))));
        }
        schema
    }
}

pub(crate) use dispatch::ephemeral;
