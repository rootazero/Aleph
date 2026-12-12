//! Construction / builder helpers + small definition-shape utilities for
//! [`ScopedToolService`].
//!
//! Lives alongside [`super`] so the trait impl in `mod.rs` and the dispatch
//! body in [`super::dispatch`] can share these inherent helpers.

use std::collections::BTreeSet;

use serde_json::Value;

use crate::agents::subagent_tool::SubagentTool;
use crate::extension::hooks::HookExecutor;
use crate::sandbox::exec_approval::gate::ApprovalRequester;
use crate::session::events::ToolOutput;
use crate::sync_primitives::Arc;
use crate::tool_metadata::ToolHealthCache;
use crate::tools::runtime::{LoopTool, LoopToolRegistry};
use crate::tools::service::{ToolDefinition, ToolDefinitionMetadata, ToolError, ToolSource};

use super::traits::ToolDefinitionRewriter;
use super::ScopedToolService;

impl ScopedToolService {
    pub(crate) fn with_remote_clarification(
        mut self,
        run: Option<&crate::gateway::execution_adapter::ChatRunCancellation>,
    ) -> Self {
        self.remote_clarification = run.filter(|run| run.allows_remote_clarification()).cloned();
        self
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn with_paired_shell(
        mut self,
        route: Option<crate::gateway::execution_engine::shell_effect::PairedShellRoute>,
    ) -> Self {
        self.paired_shell = route;
        self
    }
    /// Create a new `ScopedToolService`.
    ///
    /// `allowed` — set of tool names visible through this service. Empty = allow all.
    #[must_use]
    pub fn new(inner: Arc<LoopToolRegistry>, allowed: BTreeSet<String>) -> Self {
        Self {
            canonical_registry: inner.canonical_registry(),
            capability_policy: inner.canonical_facade().map(|facade| facade.policy()),
            resource_visibility: Default::default(),
            canonical_facade: inner.canonical_facade(),
            live_builtin_allowlist: &[],
            code_mode_service: std::sync::Weak::new(),
            visible_mcp_servers: inner.visible_mcp_servers(),
            inner,
            allowed,
            subagent_tool: None,
            hook_executor: None,
            hook_session_id: String::new(),
            approval_requester: None,
            config_approval_requester: None,
            turn_context: None,
            desktop_invocation: None,
            remote_clarification: None,
            #[cfg(target_os = "linux")]
            paired_shell: None,
            result_store: None,
            result_transport: Default::default(),
            schema_cache: arc_swap::ArcSwap::from_pointee(None),
            cache_generation: std::sync::atomic::AtomicU64::new(0),
            health: None,
            last_health_generation: std::sync::atomic::AtomicU64::new(0),
            definition_rewriters: Vec::new(),
            deferred: super::DeferredTools::empty(),
            last_deferred_generation: std::sync::atomic::AtomicU64::new(0),
            tool_permissions: None,
            pregranted: BTreeSet::new(),
            skill_pregrant: None,
            exec_tier: None,
            unattended: false,
        }
    }

    /// Restrict Resources used by authorized tools in this request. The
    /// constructing Core caller supplies this scope before any tool input.
    #[must_use]
    pub fn with_resource_visibility(
        mut self,
        visibility: crate::capability::ownership::VisibilityScope,
    ) -> Self {
        self.resource_visibility = visibility;
        self
    }

    pub(crate) fn with_desktop_invocation(
        mut self,
        invocation: crate::gateway::desktop_capability::DesktopInvocation,
    ) -> Self {
        self.desktop_invocation = Some(invocation);
        self
    }

    /// Request-owned opt-in: deliver Layer 2 results as the structured value
    /// for an RPC transport instead of the budgeted model-context text.
    /// Only the service built for that single request carries it; it is never
    /// global or task-local.
    #[must_use]
    pub(crate) fn with_structured_rpc_transport(mut self) -> Self {
        self.result_transport = super::ResultTransport::StructuredRpc;
        self
    }

    /// Share startup restrictions; this never replaces existing Tool authorization.
    #[must_use]
    pub fn with_capability_policy(
        mut self,
        policy: Arc<crate::capability::policy::PolicyEngine>,
    ) -> Self {
        self.capability_policy = Some(policy);
        self
    }

    /// Attach the merged tool permission policy (global → agent → channel,
    /// most restrictive wins). `Deny` tools are hidden from listings and
    /// rejected at execute; `Ask` tools route through the confirmation gate.
    ///
    /// Callers should skip this for an all-default policy (`Allow` + no
    /// overrides) so the hot path stays a `None` check.
    pub fn with_tool_permissions(
        mut self,
        permissions: crate::config::types::policies::ToolPermissionsConfig,
    ) -> Self {
        self.tool_permissions = Some(permissions);
        self
    }

    /// Resolve these Builtins from the live canonical registry when invoked by RPC.
    pub(crate) fn with_live_builtin_allowlist(mut self, names: &'static [&'static str]) -> Self {
        self.live_builtin_allowlist = names;
        self
    }

    /// Mark which exact `allow` entries of [`Self::with_tool_permissions`]'s
    /// policy are a `/<skill>`'s pre-grant rather than a person's decision —
    /// see `Self::pregranted`. The names are the ones
    /// `turn_permissions::apply_pregrant` folded into that same policy.
    #[must_use]
    pub fn with_pregranted(mut self, names: BTreeSet<String>) -> Self {
        self.pregranted = names;
        self
    }

    pub(crate) fn with_skill_pregrant(
        mut self,
        grant: Arc<crate::skill::provider::SkillPregrant>,
        baseline: crate::config::types::policies::ToolPermissionsConfig,
    ) -> Self {
        self.skill_pregrant = Some(super::SkillPregrantPolicy { grant, baseline });
        self
    }

    pub(super) fn pregrant_is_current(&self, name: &str) -> bool {
        self.pregranted.contains(name)
            && self.skill_pregrant.as_ref().is_none_or(|policy| {
                super::SKILL_PREGRANT_VALIDATION
                    .try_with(|(grant, verified)| *verified && Arc::ptr_eq(grant, &policy.grant))
                    .unwrap_or(false)
                    && policy.grant.is_current()
            })
    }

    pub(super) fn permissions_for_call(
        &self,
        name: &str,
    ) -> Option<&crate::config::types::policies::ToolPermissionsConfig> {
        match &self.skill_pregrant {
            Some(policy) if !self.pregrant_is_current(name) => Some(&policy.baseline),
            _ => self.tool_permissions.as_ref(),
        }
    }

    /// Attach the effective execution tier for this turn. The tier decides
    /// every tool no explicit override names — see `Self::permission_for`.
    #[must_use]
    pub fn with_exec_tier(mut self, tier: crate::config::types::policies::ExecTier) -> Self {
        self.exec_tier = Some(tier);
        self
    }

    /// Mark this service as serving an unattended (autonomous continuation)
    /// run. Confirm-gated tools then fail closed. See `Self::unattended`.
    #[must_use]
    pub fn with_unattended(mut self, unattended: bool) -> Self {
        self.unattended = unattended;
        self
    }

    /// Attach a [`ToolDefinitionRewriter`]. Rewriters run in attachment
    /// order on every `list()` / `metadata_schema()` build (the latter
    /// only on cache miss; call [`Self::bump_cache_generation`] when
    /// external state that the rewriter consults has changed).
    pub fn with_definition_rewriter(mut self, rewriter: Arc<dyn ToolDefinitionRewriter>) -> Self {
        self.definition_rewriters.push(rewriter);
        self
    }

    /// Attach the shared deferred tier. The SAME `Arc` must be handed to
    /// `ToolSearchTool`, which shrinks it when the model discovers a tool —
    /// that is what makes a deferred tool callable rather than merely visible.
    #[must_use]
    pub fn with_deferred(mut self, deferred: Arc<super::DeferredTools>) -> Self {
        self.deferred = deferred;
        self
    }

    /// Whether `name` is in the deferred tier (dropped from LLM-visible lists).
    pub(super) fn is_deferred(&self, name: &str) -> bool {
        self.deferred.is_deferred(name)
    }

    /// Invalidate the cached `metadata_schema()` output so the next call
    /// re-runs the rewriter chain. Use this when external state that a
    /// rewriter reads (e.g. an agent's permission set, an extension's
    /// description override) has changed since the last build.
    pub fn bump_cache_generation(&self) {
        self.cache_generation
            .fetch_add(1, std::sync::atomic::Ordering::AcqRel);
    }

    /// Apply every attached [`ToolDefinitionRewriter`] to each `def` in
    /// `defs`. No-op when no rewriters are attached.
    pub(super) fn apply_definition_rewriters(&self, defs: &mut [ToolDefinition]) {
        if self.definition_rewriters.is_empty() {
            return;
        }
        for def in defs.iter_mut() {
            for rewriter in &self.definition_rewriters {
                rewriter.rewrite(def);
            }
        }
    }

    /// Attach the tool catalog's runtime health cache.
    ///
    /// When set, `list()` and `metadata_schema()` consult the cache and
    /// silently strip any tool whose registered probe reports a non-expired
    /// `Unhealthy`. Cache-key drift on the underlying health generation is
    /// detected on every read so a flip propagates within one turn.
    pub fn with_health(mut self, health: Arc<ToolHealthCache>) -> Self {
        self.health = Some(health);
        self
    }

    /// Attach a Layer 2 result store. When the underlying tool returns a
    /// result whose token estimate exceeds the tool's `max_result_tokens`,
    /// the full text is written to `~/.aleph/data/tool_results/<sess>/...`
    /// and the LLM sees `[Full output persisted: <path> (<n> tokens, <tool>)]`
    /// instead. Without a store wired the service falls back to head+tail
    /// truncation when the budget is exceeded.
    pub fn with_result_store(
        mut self,
        store: Arc<crate::tools::result_store::ToolResultStore>,
    ) -> Self {
        self.result_store = Some(store);
        self
    }

    /// Wire the transport that obtains user confirmation.
    ///
    /// When a confirm-gated tool is invoked — one declaring
    /// `LoopTool::requires_confirmation()`, or one the merged permission policy
    /// resolves to `Ask` — `execute()` first routes a confirmation request
    /// through `requester`; the tool runs only on an `Approved` outcome. With
    /// no requester wired, confirm-gated tools fail closed.
    pub fn with_confirmation(mut self, requester: Arc<dyn ApprovalRequester>) -> Self {
        self.approval_requester = Some(requester);
        self
    }

    /// Wire the operator-targeted config approval requester (Phase 2b sudo).
    pub fn with_config_approval(mut self, requester: Arc<dyn ApprovalRequester>) -> Self {
        self.config_approval_requester = Some(super::ConfigApprovalRequester::Generic(requester));
        self
    }

    pub(crate) fn with_operator_approval(
        mut self,
        requester: Arc<crate::approval::OperatorApprovalRequester>,
    ) -> Self {
        self.config_approval_requester = Some(super::ConfigApprovalRequester::Operator(requester));
        self
    }

    /// Attach the routing context of the agent turn this service serves.
    ///
    /// `execute()` scopes it into the `TURN_CONTEXT` task-local for the
    /// duration of every tool call, letting HITL tools route a prompt back to
    /// the originating channel.
    pub fn with_turn_context(mut self, ctx: crate::tools::turn_context::TurnContext) -> Self {
        self.turn_context = Some(ctx);
        self
    }

    /// Attach a `SubagentTool` that will appear in listings and can be executed.
    pub fn with_subagent_tool(mut self, tool: Arc<SubagentTool>) -> Self {
        self.subagent_tool = Some(tool);
        self
    }

    /// Attach an extension-shipped `HookExecutor`. Wires `BeforeToolCall`
    /// interceptors (block / deny / ask / `update_input`) and
    /// `AfterToolCall` / `AfterToolCallFailure` observers around every tool
    /// dispatch. `session_id` flows into `HookContext` so command hooks see
    /// the `$SESSION_ID` variable.
    ///
    /// Inert when `executor.hook_count() == 0`; callers can pass a snapshot
    /// without first counting.
    pub fn with_hook_executor(
        mut self,
        executor: Arc<HookExecutor>,
        session_id: impl Into<String>,
    ) -> Self {
        self.hook_executor = Some(executor);
        self.hook_session_id = session_id.into();
        self
    }

    // -------------------------------------------------------------------------
    // Helpers (shared with the trait impl in mod.rs and dispatch.rs)
    // -------------------------------------------------------------------------

    /// Effective permission for `name` — the loop's enforcement chokepoint,
    /// which every permission gate here funnels through.
    ///
    /// Precedence, most binding first:
    /// -1. **the side-question floor**: this turn is a `/btw` side question
    ///    and `name` is one of the two [`PLAN_REACHABLE_TOOLS`] carve-outs
    ///    ([`crate::config::types::policies::PLAN_REACHABLE_TOOLS`]). Above
    ///    the tier verdict, because it is not removable by any configuration
    ///    and not resolvable by approving a plan — the two repairs the rules
    ///    beneath it point at. `scratchpad` writes the MAIN session's
    ///    execution list, and `subagent` can spawn a child that outlives the
    ///    side session with no surface able to enumerate it, so both must
    ///    stay denied even though `Plan` alone would let them through.
    ///    Derived from the same constant [`ExecTier::rule_for`] reads for the
    ///    carve-out, not a second list: a third member added there is denied
    ///    for btw automatically, which is the safe direction.
    /// 0. a tier verdict of **`Deny`** — a floor no entry below may outrank.
    ///    Today that is [`ExecTier::Plan`] and only [`ExecTier::Plan`]: it is
    ///    the one tier that refuses instead of asking, so an entry naming the
    ///    tool cannot answer a question it never posed;
    /// 1. **explicit exact-name** entry in the merged [`ToolPermissionsConfig`]
    ///    — an operator who names a tool has made a deliberate decision;
    /// 2. **explicit glob** entry (same call: [`ToolPermissionsConfig::resolve_explicit`]);
    /// 3. the configured `default` (`Allow` when no policy is attached),
    ///    TIGHTENED by the exec tier's rule ([`ExecTier::rule_for`], read off the
    ///    tool's declared metadata, never off its name). Every tier but `Plan`
    ///    can only raise a tool to `Ask`; none can lower a `Deny`.
    ///
    /// The precedence below rung -1 lives in
    /// [`crate::config::types::policies::effective_permission`] — shared with the
    /// gateway slash-command fast path so the two surfaces cannot drift. Rung
    /// -1 is NOT shared with that fast path: neither carve-out is registered
    /// as a direct-tool slash command there, so there is nothing for it to
    /// gate yet — see the fast path's own `TurnPermissions` destructure.
    ///
    /// [`ToolPermissionsConfig`]: crate::config::types::policies::ToolPermissionsConfig
    /// [`ToolPermissionsConfig::resolve_explicit`]: crate::config::types::policies::ToolPermissionsConfig::resolve_explicit
    /// [`ExecTier::rule_for`]: crate::config::types::policies::ExecTier::rule_for
    /// [`PLAN_REACHABLE_TOOLS`]: crate::config::types::policies::PLAN_REACHABLE_TOOLS
    pub(super) fn permission_for(&self, name: &str) -> crate::extension::PermissionAction {
        self.permission_for_descriptor(name, None)
    }

    pub(super) fn permission_for_descriptor(
        &self,
        name: &str,
        descriptor: Option<&crate::tools::descriptor::ToolCapabilityDescriptor>,
    ) -> crate::extension::PermissionAction {
        use crate::extension::PermissionAction;

        if self.is_side_question()
            && crate::config::types::policies::PLAN_REACHABLE_TOOLS.contains(&name)
        {
            return PermissionAction::Deny;
        }
        crate::config::types::policies::effective_permission(
            self.permissions_for_call(name),
            self.effective_exec_tier(),
            self.tool_facts_for_descriptor(name, descriptor),
        )
    }

    /// Why this call may run no inline shell command (a skill's
    /// `` !`cmd` ``), or `None`: the one rule every inline face applies
    /// ([`inline_shell_refusal`](crate::extension::inline_shell::inline_shell_refusal)),
    /// over this turn's caller role and [`Self::permission_for`]`("bash")` —
    /// what this gate answers the model's own shell on this call. Published
    /// per call by `execute` as `turn_context::TURN_INLINE_SHELL`.
    pub(super) fn inline_shell_refusal(&self) -> Option<&'static str> {
        use crate::tools::AlephTool;
        crate::extension::inline_shell::inline_shell_refusal(
            self.turn_context
                .as_ref()
                .and_then(|t| t.caller_role.as_deref()),
            self.permission_for(crate::builtin_tools::BashExecTool::NAME),
        )
    }

    /// Whether this turn is a `/btw` side question — from [`TurnContext`],
    /// the same carrier [`Self::effective_exec_tier`]'s `plan_gate` read
    /// rides on.
    ///
    /// [`TurnContext`]: crate::tools::turn_context::TurnContext
    pub(super) fn is_side_question(&self) -> bool {
        self.turn_context.as_ref().is_some_and(|t| t.side_question)
    }

    /// The tier to enforce **right now**.
    ///
    /// Identical to the resolved `exec_tier` on every turn but one: a planning
    /// turn carries a [`PlanGate`](crate::tools::plan_gate::PlanGate), and the
    /// moment a human approves the plan that gate starts reporting the tier the
    /// conversation hands back to. Reading it here — at the one chokepoint —
    /// is what makes the handoff take effect on the NEXT tool call instead of
    /// the next message, with nothing in `src/harness/` learning that plan mode
    /// exists (R10).
    ///
    /// The gate rides on the turn context rather than beside `exec_tier`
    /// because that context is already the thing both of this run's tool
    /// services are built from — see `TurnContext::plan_gate`.
    pub(super) fn effective_exec_tier(&self) -> Option<crate::config::types::policies::ExecTier> {
        match self
            .turn_context
            .as_ref()
            .and_then(|t| t.plan_gate.as_ref())
        {
            Some(gate) => Some(gate.tier()),
            None => self.exec_tier,
        }
    }

    /// `true` when the ONLY thing denying `name` is that this conversation is
    /// planning — i.e. the identical call resolves to something other than
    /// `Deny` the instant the plan is approved.
    ///
    /// Two consumers, and they use it in opposite directions:
    ///
    /// * the LLM-facing listings keep such a tool VISIBLE (a plan that has to
    ///   be implementable needs the vocabulary of what can be done; hiding
    ///   half the toolbelt for the planning half of a turn would also churn
    ///   the cached tools block at the handoff, twice per plan); and
    /// * `deny_rule` names [`GateRule::PlanMode`](super::gate_chain::GateRule)
    ///   instead of `PolicyDeny`, so the refusal the model reads points at the
    ///   handoff rather than at a `[policies.tool_permissions]` entry that
    ///   does not exist.
    ///
    /// Derived by DIFFERENCE — "would this be denied at the restore tier?" —
    /// rather than by a table of plan-denied names, so it cannot drift from
    /// whatever `ExecTier::Plan::rule_for` actually does.
    pub(super) fn denied_only_by_plan(&self, name: &str) -> bool {
        self.denied_only_by_plan_for_descriptor(name, None)
    }

    pub(super) fn denied_only_by_plan_for_descriptor(
        &self,
        name: &str,
        descriptor: Option<&crate::tools::descriptor::ToolCapabilityDescriptor>,
    ) -> bool {
        use crate::config::types::policies::{effective_permission, ExecTier};
        use crate::extension::PermissionAction;

        // Keyed on the EFFECTIVE tier, not on "is there a gate": a released
        // gate already reports the restore tier here, and a `Plan` service
        // with no gate at all (a unit test, a caller that skipped the turn
        // context) must still refuse with the right sentence rather than
        // quoting a config entry that was never written.
        if self.effective_exec_tier() != Some(ExecTier::Plan) {
            return false;
        }
        // The counterfactual tier: what this call would resolve to once the
        // plan is approved. The gate knows; without one, the tier's own
        // default is the honest stand-in — the answer only decides whether an
        // operator's `deny` is being misattributed, and no tier makes that
        // difference.
        let restore = self
            .turn_context
            .as_ref()
            .and_then(|t| t.plan_gate.as_ref())
            .map_or_else(ExecTier::default, |g| g.restore_to());

        let facts = self.tool_facts_for_descriptor(name, descriptor);
        let perms = self.tool_permissions.as_ref();
        effective_permission(perms, Some(ExecTier::Plan), facts) == PermissionAction::Deny
            && effective_permission(perms, Some(restore), facts) != PermissionAction::Deny
    }

    /// The permission an override entry explicitly states for `name`, if any.
    /// Did the operator name THIS tool, by name?
    ///
    /// Exact lookup on purpose. Its one caller
    /// ([`Self::tier_asks_for_arguments`]) disarms the tier's argument-level
    /// approval card on the strength of "the operator already decided about
    /// this tool", and a glob is not that decision: `"*" = "allow"` — an
    /// ordinary way to say "stop interrupting me" — used to resolve here and
    /// silently switch off the LAST card standing in front of `file_ops
    /// delete` and of `loop_graph` writes to `root:`/`frozen:`, the two rules
    /// that exist precisely because a name-keyed policy cannot see arguments.
    /// The glob-resolving lookup is still what decides allow/ask/deny for the
    /// tool itself ([`Self::permission_for`]); only this one question is
    /// exact.
    ///
    /// A `/<skill>`'s pre-grant is an exact entry nobody here wrote — the
    /// skill's author did ([`Self::pregranted`]) — so, like a glob, it lifts
    /// the name-level `Ask` and leaves the argument-level cards standing.
    fn explicitly_named(&self, name: &str) -> bool {
        self.permissions_for_call(name)
            .is_some_and(|p| p.overrides.contains_key(name))
            && !self.pregrant_is_current(name)
    }

    /// The tool's DECLARED facts, as the tier rules consume them. An unknown
    /// name yields the fail-closed shape (non-idempotent = mutating), which is
    /// what makes the `Ask` tier hold for tools nobody has classified.
    pub(super) fn tool_facts<'a>(
        &self,
        name: &'a str,
    ) -> crate::config::types::policies::ToolFacts<'a> {
        self.tool_facts_for_descriptor(name, None)
    }

    pub(super) fn tool_facts_for_descriptor<'a>(
        &self,
        name: &'a str,
        descriptor: Option<&crate::tools::descriptor::ToolCapabilityDescriptor>,
    ) -> crate::config::types::policies::ToolFacts<'a> {
        match descriptor {
            Some(d) => crate::config::types::policies::ToolFacts::from_declared(
                name,
                // A captured canonical descriptor is the live capability
                // contract. Do not OR in the builtin name table here: that
                // would let a replacement inherit the old name's read-only
                // answer after it explicitly declares itself mutating.
                crate::config::types::policies::DeclaredFacts {
                    idempotent: d.idempotent,
                    requires_confirmation: d.requires_confirmation,
                },
            ),
            None => crate::config::types::policies::ToolFacts::for_tool(
                name,
                Some(crate::config::types::policies::DeclaredFacts {
                    idempotent: self.inner.is_idempotent(name),
                    requires_confirmation: self.inner.requires_confirmation(name),
                }),
            ),
        }
    }

    /// `true` when this *call*'s arguments trip the tier's destructive-argument
    /// hard filter (`file_ops` delete/move/…, `loop_graph` root/frozen writes),
    /// which a name-keyed rule cannot see. Skipped when an override explicitly
    /// names the tool: the operator already decided, and the tier — argument
    /// filter included — only speaks when nobody did. "Explicitly" is literal
    /// (see [`Self::explicitly_named`]); a glob is a blanket preference, not a
    /// decision about this tool.
    ///
    /// For a pre-granted tool ([`Self::pregranted`]) the argument rules are
    /// at least `Auto`'s: `ask` covers `file_ops delete` and its kin with the
    /// name-level `Ask` the pre-grant just lifted, so without this the
    /// stricter tier would leave the destructive call uncarded while `auto`
    /// cards it.
    pub(super) fn tier_asks_for_arguments(&self, name: &str, input: &Value) -> bool {
        use crate::config::types::policies::ExecTier;
        if self.explicitly_named(name) {
            return false;
        }
        if self.gate_removal_floor(name, input) {
            return true;
        }
        self.exec_tier.is_some_and(|tier| {
            let tier = if tier == ExecTier::Ask && self.pregrant_is_current(name) {
                ExecTier::Auto
            } else {
                tier
            };
            tier.asks_for_arguments(name, input)
        })
    }

    /// `true` when this call trips the argument-level rule **no tier stands
    /// down** — today, a `self_config` write that can reach the configuration
    /// deciding whether the gates fire at all
    /// ([`ExecTier::floor_asks_for_arguments`]).
    ///
    /// Read independently of `self.exec_tier`, which is `Option`: a service
    /// with no tier attached would otherwise skip the floor entirely, and a
    /// floor with an off switch is a tier rule wearing the word.
    ///
    /// Still stands down for an explicitly-named tool, same as the tier rules —
    /// that entry is a decision a person wrote, and the write that creates one
    /// cards through this very rule.
    ///
    /// [`ExecTier::floor_asks_for_arguments`]: crate::config::types::policies::ExecTier::floor_asks_for_arguments
    pub(super) fn gate_removal_floor(&self, name: &str, input: &Value) -> bool {
        !self.explicitly_named(name)
            && crate::config::types::policies::ExecTier::floor_asks_for_arguments(name, input)
    }

    /// `true` when the permission policy denies `name` outright.
    pub(super) fn is_permission_denied(&self, name: &str) -> bool {
        self.permission_for(name) == crate::extension::PermissionAction::Deny
    }

    /// `true` when `name` must not appear in any LLM-facing listing.
    ///
    /// Denial and invisibility used to be the same predicate, and for an
    /// operator's `deny` entry they still are: listing a tool the policy will
    /// never run only invites calls `execute()` rejects.
    ///
    /// Plan mode is the one denial that is deliberately still listed. It is
    /// **temporary by design** — the conversation is one human approval away
    /// from being able to run the tool — and the model is being asked, right
    /// now, to write a plan that another agent could implement. Handing it
    /// half a toolbelt to plan with produces plans that under-reach, and
    /// swapping the tools block twice per plan would re-pay the prefix cache
    /// for the privilege. The refusal it gets if it jumps the gun says what
    /// to do instead ([`GateRule::PlanMode`](super::gate_chain::GateRule)),
    /// which is the A2 shape: let the model see the error and self-heal.
    pub(super) fn is_hidden_from_model(&self, name: &str) -> bool {
        self.is_permission_denied(name) && !self.denied_only_by_plan(name)
    }

    pub(super) fn is_allowed(&self, name: &str) -> bool {
        // Attached SubagentTool always passes the allow filter. It is appended
        // to listings independently of `allowed` (which is derived from the
        // builtin tool registry — subagent isn't registered there), so without
        // this exception `list()` / `metadata_schema()` / `execute()` would
        // hide subagent from the LLM whenever a non-empty allow set was
        // configured (i.e. every real gateway path).
        if self
            .subagent_tool
            .as_ref()
            .is_some_and(|st| st.name() == name)
        {
            return true;
        }
        self.allowed.is_empty() || self.allowed.contains(name)
    }

    /// The retrieval tools this turn can dispatch — all the Layer-2 recovery
    /// footer may name (a footer that says "use `ctx_search`" to an agent that
    /// cannot call it is a handle that fails on first use).
    ///
    /// "Can dispatch" is the three facts `execute()` checks before a builtin
    /// runs: the name resolves in this registry, passes the allow set, and is
    /// not hidden by the permission policy (a denial the plan tier alone
    /// created stays listed — see [`Self::is_hidden_from_model`]).
    pub(super) fn recovery_tools(&self) -> crate::tools::result_processing::RecoveryTools {
        use crate::tools::AlephTool;
        let callable = |name: &str| {
            self.inner.resolve(name).is_some()
                && self.is_allowed(name)
                && !self.is_hidden_from_model(name)
        };
        crate::tools::result_processing::RecoveryTools {
            ctx_search: callable(<crate::builtin_tools::CtxSearchTool as AlephTool>::NAME),
            file_read: callable(<crate::builtin_tools::FileReadTool as AlephTool>::NAME),
        }
    }

    /// Build `ToolDefinitionMetadata` for a loop tool from what the tool
    /// declares plus the static budget + idempotency tables — the same data
    /// `BuiltinHandler::definition()` surfaces through the handler path.
    /// `ScopedToolService` is the harness's production `ToolService`, so
    /// without this the per-tool wall-clock budget consulted by `act.rs`
    /// via `describe()` would always be `None` and never fire.
    ///
    /// `declared_budget_ms` is [`crate::tools::runtime::LoopTool::max_duration_ms`]
    /// and wins over the table: an MCP tool's budget is only knowable from its
    /// owning server's configured request timeout. The resolution always yields
    /// `Some`. While the table was the only source, every tool outside it (all
    /// MCP / plugin / skill tools, ~100 builtins) advertised no budget at all —
    /// and the harness reads a missing budget as a run-level stall rather than
    /// a recoverable tool error.
    ///
    /// `concurrent_safe` flows through from the inner
    /// [`crate::tools::runtime::ToolDefinition::concurrent_safe`] so the
    /// harness can advertise / inspect parallel-safety per tool. The
    /// authoritative per-call dispatch decision still goes through
    /// [`crate::tools::service::ToolService::call_concurrency_claim`].
    pub(super) fn builtin_metadata(
        name: &str,
        concurrent_safe: bool,
        requires_approval: bool,
        declared_budget_ms: Option<u64>,
    ) -> ToolDefinitionMetadata {
        ToolDefinitionMetadata {
            idempotent: crate::tools::retry::is_idempotent_builtin_name(name),
            max_duration_ms: Some(crate::tools::budget::resolve_tool_budget_ms(
                name,
                declared_budget_ms,
            )),
            concurrent_safe,
            requires_approval,
            ..ToolDefinitionMetadata::default()
        }
    }

    pub(super) fn loop_tool_to_definition(tool: &dyn LoopTool) -> ToolDefinition {
        let name = tool.name();
        let concurrent_safe = tool.is_concurrent_safe(&Value::Null);
        ToolDefinition {
            name: name.to_string(),
            description: tool.description().to_string(),
            input_schema: tool.schema(),
            source: ToolSource::Builtin,
            metadata: Self::builtin_metadata(
                name,
                concurrent_safe,
                tool.requires_confirmation(),
                tool.max_duration_ms(),
            ),
        }
    }

    pub(super) fn subagent_definition(tool: &SubagentTool) -> ToolDefinition {
        ToolDefinition {
            name: tool.name().to_string(),
            description: tool.description().to_string(),
            input_schema: tool.schema(),
            source: ToolSource::Builtin,
            metadata: ToolDefinitionMetadata {
                // The subagent tool is attached beside the loop registry, so it
                // never passed through `builtin_metadata` and shipped a hardcoded
                // default: no budget → the harness killed the PARENT run on any
                // delegation slower than its own fallback.
                max_duration_ms: Some(crate::tools::budget::resolve_tool_budget_ms(
                    tool.name(),
                    tool.max_duration_ms(),
                )),
                ..ToolDefinitionMetadata::default()
            },
        }
    }

    pub(super) fn tool_result_to_output(
        name: &str,
        result: crate::tools::runtime::ToolResult,
    ) -> Result<ToolOutput, ToolError> {
        use crate::session::events::ToolOutputMetadata;
        use crate::tools::runtime::ToolResult;
        match result {
            ToolResult::Success { output } => Ok(ToolOutput {
                value: output,
                metadata: ToolOutputMetadata::default(),
            }),
            // Map `retryable=true` to `ToolError::Transport` so the
            // one-shot retry helper (which keys off `ToolError::is_retryable`,
            // currently `true` for `Timeout` / `Transport` only) actually
            // fires. Semantically the LoopTool layer reports "this is a
            // transient failure that may succeed if tried again"; `Transport`
            // is the best-fitting carrier in the public `ToolError` enum
            // without expanding its variant set.
            ToolResult::Error {
                error,
                retryable: true,
            } => Err(ToolError::Transport {
                name: name.to_string(),
                cause: error,
            }),
            ToolResult::Error { error, .. } => Err(ToolError::Execution {
                name: name.to_string(),
                cause: error,
            }),
        }
    }
}
