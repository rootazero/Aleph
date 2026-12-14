//! This turn's execution permissions: the effective [`ExecTier`] and the merged
//! explicit [`ToolPermissionsConfig`].
//!
//! One resolution, two consumers. The agent loop feeds the pair into
//! `ScopedToolService` (`run_loop::inner`), and the slash-command fast path
//! (`slash_command::execute_direct_tool`) consults it to decide whether it is
//! allowed to dispatch at all. The fast path used to answer that question by not
//! asking it: it called `ToolRegistry::execute_tool` directly, so a chat-tier
//! channel's `/bash …` ran with no tier, no permission policy, no operator gate
//! and no approval card. Both surfaces now resolve the same way, here.

use tracing::{info, warn};

use crate::config::types::policies::{ExecTier, ToolPermissionsConfig};
use crate::executor::ToolRegistry;
use crate::gateway::agent_instance::AgentInstance;
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

use super::engine::ExecutionEngine;
use super::RunRequest;

/// Everything one turn's permission resolution produces.
///
/// A struct rather than the tuple it grew out of: the third member arrived
/// with plan mode, and a bare `(ExecTier, Option<_>, Option<_>)` is exactly
/// the shape where the next caller destructures the wrong slot and nothing
/// says so.
pub(super) struct TurnPermissions {
    pub(super) shell_policy: Option<std::sync::Arc<super::shell_authority::ChannelShellSnapshot>>,
    /// The tier this turn is dispatched under.
    pub(super) tier: ExecTier,
    /// The merged EXPLICIT policy, or `None` when everything is all-default
    /// (so the `ScopedToolService` hot path stays a no-op).
    pub(super) explicit: Option<TurnToolPolicy>,
    /// The plan → build handoff cell — `Some` when `tier` is
    /// [`ExecTier::Plan`] **and this is not a `/btw` side question**. Rides the
    /// turn context into both tool services the run builds, so one human
    /// approval lifts the gate for the run and for anything it spawns.
    ///
    /// Not a biconditional, and the exception is the point: a side question
    /// always resolves to `Plan`, and it gets `None` because its ceiling is a
    /// bound on one turn with nothing to hand back to. See the mint site in
    /// [`ExecutionEngine::resolve_turn_permissions`] for why that is withheld
    /// rather than merely unreachable.
    pub(super) plan_gate: Option<std::sync::Arc<crate::tools::plan_gate::PlanGate>>,
    /// This turn is a `/btw` side question — see
    /// `crate::gateway::btw::BTW_METADATA_KEY` and `TurnContext::side_question`.
    pub(super) side_question: bool,
}

impl TurnPermissions {
    /// This turn's routing and permission facts, in the shape the run's tool
    /// services are built from.
    ///
    /// The crossing from resolution into enforcement, as a named function
    /// rather than a struct literal inside the agent loop. Two reasons, and
    /// the second is the load-bearing one:
    ///
    /// 1. `plan_gate` and `side_question` are resolved here and consumed
    ///    there, and a literal at the far end is where a newly resolved fact
    ///    gets left out — the resolution keeps passing its own tests while the
    ///    enforcement never hears about it.
    /// 2. It makes the crossing *exercisable*. A test that resolves
    ///    permissions from a real request and then calls this is running the
    ///    same hand-off production runs; a test that fills in `side_question`
    ///    itself is asserting about its own input.
    ///
    /// Every field comes from `self`, `request`, `run_id` or `unattended` —
    /// there is no fifth source, which is what makes this a faithful move of
    /// the literal rather than a second, thinner construction.
    pub(super) fn turn_context(
        &self,
        request: &RunRequest,
        run_id: &str,
        unattended: bool,
    ) -> crate::tools::turn_context::TurnContext {
        crate::tools::turn_context::TurnContext {
            session_key: request.session_key.clone(),
            run_id: run_id.to_string(),
            // Channel id / conversation id come from the inbound router's
            // metadata; empty for non-channel turns (cron, webhook) — the HITL
            // tools that read them degrade rather than fail.
            channel_id: request
                .metadata
                .get("channel_id")
                .cloned()
                .unwrap_or_default(),
            conversation_id: request
                .metadata
                .get("conversation_id")
                .cloned()
                .unwrap_or_default(),
            caller_role: request.metadata.get("caller_role").cloned(),
            channel_tool_permissions: request
                .metadata
                .get(super::CHANNEL_TOOL_PERMISSIONS_KEY)
                .cloned(),
            unattended,
            // Cloned into BOTH tool services the run builds (its own and the
            // parent view handed to spawned children), so the one human
            // approval that lifts the gate lifts it everywhere this run can
            // reach. `None` on every non-planning turn.
            plan_gate: self.plan_gate.clone(),
            side_question: self.side_question,
            telecom_authority: request
                .telecom_authority
                .as_ref()
                .filter(|authority| {
                    !request.is_resume() && !self.side_question && authority.valid_for_run(run_id)
                })
                .cloned(),
        }
    }

    /// What the run's tool gate answers for the builtin `name` on this turn:
    /// [`effective_permission`](crate::config::types::policies::effective_permission)
    /// over this turn's merged policy (global, agent, channel) and its tier —
    /// the derivation `ScopedToolService::permission_for` makes for every
    /// call. A tier that refuses (`Plan`, and so every `/btw` side question)
    /// denies whatever the policy says.
    pub(super) fn builtin_permission(&self, name: &str) -> crate::extension::PermissionAction {
        crate::config::types::policies::effective_permission(
            self.explicit.as_ref().map(|explicit| &explicit.policy),
            Some(self.tier),
            builtin_tool_facts(name),
        )
    }
}

/// A turn's merged explicit policy together with the provenance of its
/// entries: which exact `allow` entries a `/<skill>`'s `allowed-tools:`
/// pre-granted ([`apply_pregrant`]) rather than a person wrote.
///
/// One value, not two fields, because the two halves must never travel
/// apart: the entry lifts the tier's name-level `Ask` wherever the policy is
/// read, and the provenance is what keeps the tool gate from reading that same
/// entry as the operator's decision about the tool
/// (`ScopedToolService::explicitly_named`), which would stand down its
/// argument-level cards. A policy handed on without its provenance would do
/// exactly that.
#[derive(Debug, Clone)]
pub(crate) struct TurnToolPolicy {
    /// Global, agent and channel layers merged, most restrictive wins, with
    /// the pre-granted `allow` entries folded in.
    pub(crate) policy: ToolPermissionsConfig,
    /// The names [`apply_pregrant`] folded into [`Self::policy`].
    pub(crate) pregranted: std::collections::BTreeSet<String>,
    pub(crate) skill_pregrant: Option<std::sync::Arc<crate::skill::provider::SkillPregrant>>,
}

impl TurnToolPolicy {
    pub(crate) fn policy_without_pregrant(&self) -> ToolPermissionsConfig {
        let mut policy = self.policy.clone();
        for name in &self.pregranted {
            policy.overrides.remove(name);
        }
        policy
    }
    /// The policy a subagent this turn spawns runs under: this one without the
    /// pre-granted entries. A person typed `/<skill>` for THIS turn; a child's
    /// task is model-written, so it gets the tier's cards back for those
    /// tools. The entries were folded only where nothing bound the name
    /// ([`apply_pregrant`]), so removing them restores the policy the layers
    /// wrote. `None` when that policy is all-default — the same "no policy"
    /// the resolution hands over.
    pub(crate) fn for_children(&self) -> Option<Self> {
        let policy = self.policy_without_pregrant();
        let all_default = policy.default == crate::extension::PermissionAction::Allow
            && policy.overrides.is_empty();
        (!all_default).then(|| Self {
            policy,
            pregranted: std::collections::BTreeSet::new(),
            skill_pregrant: None,
        })
    }
}

/// The facts the tier reads for a builtin or plugin tool known by name — the
/// ones `ScopedToolService::tool_facts` answers for those tools, and what the
/// name-keyed callers of `effective_permission` (the slash-command fast path,
/// [`TurnPermissions::builtin_permission`]) share. `requires_approval` is the
/// adapter's own declaration list, not a guess: builtin and plugin tools are
/// exactly the tools that list covers.
pub(super) fn builtin_tool_facts(name: &str) -> crate::config::types::policies::ToolFacts<'_> {
    // Slash fast path: no registry at hand, so `for_tool(name, None)` is
    // exactly `is_idempotent_builtin_name` ∨ `is_confirmation_gated`, which is
    // what this used to spell by hand. Going through `for_tool` keeps the
    // single-constructor invariant the `exec_tier` D8 census guards.
    crate::config::types::policies::ToolFacts::for_tool(name, None)
}

/// Fold a `/<skill>` turn's pre-granted names into the merged explicit
/// policy as exact-name `Allow` entries, and return the names folded.
///
/// What this lifts is the tier's NAME-level `Ask` for those names and nothing
/// else — Claude Code's "your permission settings still govern tools that
/// are not listed", and govern the listed ones wherever they say something:
///
/// - an explicit entry (exact or glob) that already binds the name wins, so
///   an operator's or a channel's `deny` / `ask` stands;
/// - a policy whose `default` is not `allow` gets nothing: an exact `allow`
///   would outrank that default, and the operator's default is not the tier;
/// - a tool the gate-removal floor covers
///   ([`ExecTier::has_argument_floor`]) gets nothing, not even the
///   name-level lift: a skill author's list is not the operator's decision
///   about the tool that retires the gates;
/// - the `Plan` floor (`effective_permission` rung 0) and a tool's own
///   `requires_confirmation` gate are read independently of any entry.
///
/// The argument-level cards stay: the returned names ride with the policy
/// ([`TurnToolPolicy::pregranted`]) so the tool gate does not read a folded
/// entry as the operator's decision about the tool
/// (`ScopedToolService::explicitly_named`) — a skill's author wrote it, not a
/// person at this install.
pub(super) fn apply_pregrant(
    merged: &mut ToolPermissionsConfig,
    pregrant: &[String],
) -> Vec<String> {
    use crate::extension::PermissionAction;
    if merged.default != PermissionAction::Allow {
        return Vec::new();
    }
    let mut folded = Vec::new();
    for name in pregrant {
        if ExecTier::has_argument_floor(name) || merged.resolve_explicit(name).is_some() {
            continue;
        }
        merged
            .overrides
            .insert(name.clone(), PermissionAction::Allow);
        folded.push(name.clone());
    }
    folded
}

/// Resolve this turn's execution tier.
///
/// Precedence: the tier the REQUEST carries (the composer's pick, possibly made
/// in a conversation whose session did not exist yet) > the session's stored
/// tier > the fallback tier. An explicit choice REPLACES the fallback and may
/// RAISE it as well as lower it — an authorized caller's deliberate decision,
/// safe because the undisableable `[sandbox.command_policy]` floor holds under
/// every tier.
///
/// ## The non-operator ceiling (2026-08-08)
///
/// "An explicit choice REPLACES the fallback and may RAISE it" is true for an
/// operator and was true for everyone. For a **non-operator** it is now bounded:
/// the resolved tier is clamped to the operator's own `[policies.exec_tier]`,
/// so a member may go stricter than the install's posture and never looser.
///
/// This closes a hole the paragraph below used to paper over. The P1 hardening
/// gave a member the `Ask` *default* and wrote that "the clamp below and the
/// undisableable `[sandbox.command_policy]` floor are what actually bound
/// member tool execution" — but the clamp below is
/// [`channel_permission_level_from_role`](crate::gateway::channel_policy::channel_permission_level_from_role),
/// which maps `"guest"` and `"operator"` and returns `None` for everything
/// else. It **never fires for `"member"`.** So the sentence named a predicate
/// that was structurally unreachable for exactly the role it claimed to bound,
/// and `chat.send { exec_tier: "full" }` — a plain per-request parameter any
/// member can send — resolved to `Full`, at which the tier gates nothing.
///
/// The ceiling is the existing global dial rather than a new
/// `member_max_exec_tier` knob: `[policies]` is a server-global section, so
/// setting it to `Full` is already an install-wide statement that this tier
/// axis gates nothing here. **What that makes harder:** an operator who raises
/// the global tier for their own convenience raises every member's ceiling with
/// it, and there is no way to say "Full for me, Auto for everyone else" without
/// introducing that second knob. That is the trade accepted here — one dial
/// with one meaning beats two dials nobody has asked to set differently, and
/// the second knob layers on top of this clamp cleanly if the day comes.
///
/// The fallback is normally the global `[policies.exec_tier]`. P1 member
/// hardening (spec §11): when the caller is NOT an operator and neither rung
/// above named a tier, the fallback is `Ask` instead — a non-operator never
/// silently inherits an operator-configured `Auto`/`Full` default. The
/// predicate is the repo-wide [`role_is_operator`] (absent role = trusted
/// local/internal, `"operator"` = operator, everything else is not), NOT a
/// `role == Some("member")` equality test: that spelling put `"guest"` — the
/// role chat-tier channels default to — on the OPERATOR side of the branch.
/// It is not exploitable today (the login wall admits guests to no method but
/// `connect`), but a gate that reads "member" where it means "not operator" is
/// a wrong precedent for the next person to copy, and `tools_invoke.rs` already
/// uses the canonical predicate for the same question. This is a DEFAULT, not a
/// clamp: an explicit member pick (which lands in `requested` or `stored`) still
/// wins over `Ask` and may raise above it — up to the ceiling above. Operator /
/// absent-role callers are byte-identical to before (fallback stays `global`,
/// and clamping an operator to the global tier is a no-op on their own dial).
///
/// Both clamps run AFTER the three rungs, never before: an untrusted (`Chat`)
/// channel must not run at `Full` with nobody at the keyboard, and a member must
/// not exceed the install's posture, whichever rung asked for it. Panel / CLI /
/// cron turns carry no `caller_role` and are subject to neither.
pub(crate) fn resolve_exec_tier(
    global: ExecTier,
    requested: Option<ExecTier>,
    stored: Option<ExecTier>,
    caller_role: Option<&str>,
) -> ExecTier {
    let is_operator = crate::tools::turn_context::role_is_operator(caller_role);
    let fallback = if is_operator { global } else { ExecTier::Ask };
    let tier = requested.or(stored).unwrap_or(fallback);

    // Ceiling first: a non-operator may never resolve looser than the install's
    // own posture. `role_is_operator` treats an ABSENT role as trusted
    // (loopback / CLI / cron), so this touches only connections that carry a
    // role word and it is not one of the operator spellings.
    let tier = if is_operator {
        tier
    } else {
        ExecTier::most_restrictive(tier, global)
    };

    match caller_role.and_then(crate::gateway::channel_policy::channel_permission_level_from_role) {
        Some(level) => crate::gateway::channel_policy::clamp_tier_for_channel(level, tier),
        None => tier,
    }
}

/// [`resolve_exec_tier`] plus a crash-recovery ceiling.
///
/// The ceiling is the tier the crashed run was executing under, read off its
/// `RunStarted` envelope. It composes through `most_restrictive` **after** the
/// three rungs, so a resume can only ever TIGHTEN: the snapshot cannot raise a
/// conversation the operator has since pulled down to `ask`, and a snapshot of
/// `plan` still holds over a session that has since gone to `full`.
///
/// The asymmetry is the point (判据 #14): the two directions of this gate are
/// not equally safe. A resume that runs too tight costs an approval prompt; a
/// resume that runs too loose executes, unattended, at a tier the operator
/// revoked while the daemon was down.
///
/// One function rather than two composed at the call site so the production
/// path and the tests derive the answer the same way.
pub(super) fn resolve_exec_tier_with_ceiling(
    global: ExecTier,
    requested: Option<ExecTier>,
    stored: Option<ExecTier>,
    caller_role: Option<&str>,
    ceiling: Option<ExecTier>,
) -> ExecTier {
    let tier = resolve_exec_tier(global, requested, stored, caller_role);
    match ceiling {
        Some(c) => ExecTier::most_restrictive(tier, c),
        None => tier,
    }
}

/// The tier a planning conversation hands back to once a human approves.
///
/// The SAME resolution the turn just ran, with the plan picks taken out of the
/// running — "what would this turn have resolved to if the conversation had
/// never said `plan`". Both clamps therefore still apply: a member cannot come
/// out of a plan above the install's posture, and a chat-tier channel cannot
/// come out at `Full`.
///
/// Deliberately a derivation rather than a remembered pre-plan tier. A second
/// per-session key would need writing by BOTH tier writers (`sessions.patch`
/// from the composer pill and the request-carried stamp), and 判据 §0 has
/// already collected the bill for convergences that forgot to count their
/// writers. What it costs, stated plainly: entering plan mode REPLACES a
/// per-conversation tier rather than suspending it, so a conversation that was
/// explicitly at `ask` returns to the install's posture rather than to `ask`.
pub(super) fn plan_restore_tier(
    global: ExecTier,
    requested: Option<ExecTier>,
    stored: Option<ExecTier>,
    caller_role: Option<&str>,
) -> ExecTier {
    resolve_exec_tier(
        global,
        requested.filter(|t| *t != ExecTier::Plan),
        stored.filter(|t| *t != ExecTier::Plan),
        caller_role,
    )
}

pub(super) fn stored_exec_tier(
    meta: &crate::gateway::session_store::types::SessionMetadata,
) -> Result<Option<ExecTier>, &serde_json::Value> {
    use crate::config::types::policies::EXEC_TIER_SESSION_KEY;

    let Some(raw) = meta
        .identity_meta
        .as_ref()
        .and_then(|identity| identity.custom.get(EXEC_TIER_SESSION_KEY))
    else {
        return Ok(None);
    };
    raw.as_str()
        .and_then(ExecTier::from_id)
        .map(Some)
        .ok_or(raw)
}

/// Re-derive `bash` permission from the live paired route's guarded facts.
/// A request tier, channel overlay, skill grant, or plan handoff is not a
/// durable authority for delivery. The caller excludes those route shapes.
pub(super) fn panel_shell_permission(
    config: &crate::Config,
    ingress: crate::config::types::policies::PanelIngress,
    effect: crate::config::types::policies::exec_tier::ShellEffect,
    session: &crate::gateway::session_store::types::SessionMetadata,
    agent: &AgentInstance,
    role: crate::gateway::security::store::UserRole,
) -> Result<crate::extension::PermissionAction, crate::sandbox::shell_lifecycle::ShellEffectDenied>
{
    use crate::config::types::policies::effective_permission;
    use crate::sandbox::shell_lifecycle::ShellEffectDenied;

    let stored = stored_exec_tier(session).map_err(|_| ShellEffectDenied::Stale)?;
    let tier = resolve_exec_tier(
        config.policies.exec_tier,
        None,
        stored,
        Some(role.wire_role()),
    );
    let merged = ToolPermissionsConfig::merge(
        &config.policies.tool_permissions,
        &agent.config().tool_permissions(),
    );
    let merged = config.policies.panel_ingress.merge_into(merged, ingress);
    Ok(effect.apply(
        tier,
        effective_permission(Some(&merged), Some(tier), builtin_tool_facts("bash")),
    ))
}

impl<P: ThinkerProviderRegistry + 'static, R: ToolRegistry + 'static> ExecutionEngine<P, R> {
    /// Effective execution tier + explicit tool permission policy for this turn.
    /// Two inputs to one enforcement chokepoint
    /// ([`crate::config::types::policies::effective_permission`]): the explicit
    /// policy decides the tools it names, the tier decides everything else from
    /// each tool's declared metadata.
    ///
    /// The tier is resolved by [`resolve_exec_tier`] at turn setup. The global
    /// tier is read from shared config, so changes apply when the next turn
    /// resolves permissions. A request-carried tier is stamped onto the session
    /// so later turns and page reloads retain it, as with `project_root`.
    ///
    /// Explicit policy: global `[policies.tool_permissions]` merged with the
    /// agent's override and the originating channel's override (stamped into
    /// metadata by the inbound router — absent for Panel / CLI / cron turns);
    /// most restrictive wins at both layers. Then a `/<skill>` turn's
    /// pre-granted names, which lift only the tier's `Ask`
    /// ([`apply_pregrant`]). `None` when everything is all-default, so the
    /// `ScopedToolService` hot path stays a no-op.
    pub(super) async fn resolve_turn_permissions(
        &self,
        request: &RunRequest,
        agent: &AgentInstance,
    ) -> TurnPermissions {
        let panel = crate::gateway::busy_queue::paired_shell_owners_for_run(request);
        let ingress = panel.as_ref().map(|(origin, _)| origin.ingress());
        let (global_tier, explicit, ingress_policy, epoch) = match self.app_config.as_ref() {
            Some(cfg) => {
                let guard = cfg.read().await;
                (
                    guard.policies.exec_tier,
                    guard.policies.tool_permissions.clone(),
                    ingress.and_then(|key| guard.policies.panel_ingress.get(key).cloned()),
                    ingress.map(|key| guard.policies.shell_epoch(key)),
                )
            }
            None => Default::default(),
        };
        let requested = request
            .metadata
            .get(crate::config::types::policies::EXEC_TIER_SESSION_KEY)
            .map(String::as_str)
            .and_then(ExecTier::from_id);
        // Read the tier and capture its mutation source together. Never attach
        // a newer session to an older turn after permission resolution.
        let captured = match (
            crate::gateway::inbound_router::current_ingress_receipt(),
            &self.session_manager,
        ) {
            (receipt, Some(store)) if receipt.is_some() || panel.is_some() => {
                store
                    .capture_channel_shell_session(&request.session_key)
                    .await
            }
            _ => None,
        };
        let (stored, mut channel_session) = match captured {
            Some((meta, session)) if meta.agent_id == agent.id() => match stored_exec_tier(&meta) {
                Ok(tier) => (tier, Some(session)),
                Err(_) => (None, None),
            },
            _ => (self.session_exec_tier(&request.session_key).await, None),
        };
        if let Some(t) = super::knob_to_stamp(requested, stored, request.is_resume()) {
            self.persist_session_exec_tier(&request.session_key, t)
                .await;
            // A tier write retires the old pin. Accept only the value Core just committed.
            if let Some((origin, owners)) = panel.as_ref() {
                channel_session = owners
                    .sessions
                    .capture_channel_shell_session(&request.session_key)
                    .await
                    .filter(|(meta, _)| {
                        meta.agent_id == agent.id()
                            && stored_exec_tier(meta).ok() == Some(Some(t))
                            && crate::gateway::visibility::session_visible_to(
                                meta,
                                origin.user_id(),
                            )
                    })
                    .map(|(_, session)| session);
            }
        }
        let resume_ceiling = request
            .metadata
            .get(super::RESUME_TIER_CEILING_KEY)
            .map(String::as_str)
            .and_then(ExecTier::from_id);
        let tier = resolve_exec_tier_with_ceiling(
            global_tier,
            requested,
            stored,
            request.metadata.get("caller_role").map(String::as_str),
            resume_ceiling,
        );

        let mut merged =
            ToolPermissionsConfig::merge(&explicit, &agent.config().tool_permissions());
        if let Some(policy) = &ingress_policy {
            merged = ToolPermissionsConfig::merge(&merged, policy);
        }
        if let Some(raw) = request.metadata.get(super::CHANNEL_TOOL_PERMISSIONS_KEY) {
            match serde_json::from_str::<ToolPermissionsConfig>(raw) {
                Ok(channel_perms) => merged = ToolPermissionsConfig::merge(&merged, &channel_perms),
                Err(e) => warn!(
                    run_id = %request.run_id,
                    error = %e,
                    "Malformed channel tool_permissions metadata — channel layer skipped"
                ),
            }
        }
        // A `/<skill>`'s pre-grant (`slash_skill_pregrant::split`), folded into
        // THIS merge — the one value the tool gate, the fast path and a plugin
        // command's inline shell all read — after every layer that may
        // restrict it.
        let pregrant = super::slash_skill_scope::pregrant_from_metadata(&request.metadata);
        let mut skill_pregrant = None;
        let mut pregranted = std::collections::BTreeSet::new();
        if !pregrant.is_empty() {
            skill_pregrant =
                super::slash_skill_pregrant::validate_provider_pregrant(request, agent.id()).await;
        }
        let legacy_pregrant = super::slash_skill_pregrant::permits_legacy_pregrant(request);
        if !pregrant.is_empty() && (skill_pregrant.is_some() || legacy_pregrant) {
            let folded = apply_pregrant(&mut merged, &pregrant);
            info!(
                run_id = %request.run_id,
                pregrant = ?pregrant,
                folded = ?folded,
                "Skill allowed-tools pre-granted for this turn"
            );
            pregranted.extend(folded);
        }
        let is_all_default = merged.default == crate::extension::PermissionAction::Allow
            && merged.overrides.is_empty();

        // This turn is a `/btw` side question. Minted here — the one place
        // that already resolves per-turn permission facts — rather than
        // re-derived downstream from the session key's shape (see
        // `TurnContext::side_question`).
        let side_question = request
            .metadata
            .contains_key(crate::gateway::btw::BTW_METADATA_KEY);

        // A side question is read-only whatever the conversation's own tier
        // says. Composed through `most_restrictive` — the same rule the
        // non-operator ceiling above composes through, and the same
        // only-ever-tighten discipline `clamp_tier_for_channel` keeps by hand
        // (it is a two-arm match, not a call to this) — so it can only ever
        // tighten: a session already at `Plan` is
        // byte-identical, and no tier, no explicit `[policies.tool_permissions]`
        // entry and no request-carried pick can raise it, because `Plan`'s
        // refusal is a floor rather than a default (`effective_permission`
        // rung 0).
        let tier = if side_question {
            ExecTier::most_restrictive(tier, ExecTier::Plan)
        } else {
            tier
        };

        // The plan → build handoff cell, minted only for a turn that actually
        // resolved to `Plan`.
        //
        // Its restore target is "what would this turn have resolved to if the
        // conversation had never said `plan`" — the SAME three rungs and the
        // SAME two clamps, re-run with the plan picks dropped out of the
        // running. Deliberately not a remembered pre-plan tier: that would be
        // a second per-session key, and it would need writing by BOTH tier
        // writers (`sessions.patch` from the pill and the request-carried
        // stamp below), which is the shape 判据 §0 collects bills for. A
        // derivation has one author by construction.
        //
        // What this makes harder, stated out loud: entering plan mode
        // REPLACES a per-conversation tier rather than suspending it, so a
        // conversation that was explicitly at `ask` returns to the install's
        // posture, not to `ask`. That is the trade — one write, one writer,
        // no key that can go stale — and the tier is one pill click away.
        //
        // NOT minted for a side question, even though one always resolves to
        // `Plan`. The gate is the one thing that may move a turn's tier
        // mid-run, and a side question's ceiling is not the conversation's
        // request to plan — it is a bound on this single turn, with nothing to
        // hand back to when the turn ends. Withholding it makes that bound
        // immovable by construction. It is *also* unreachable today by another
        // route (`scratchpad`, the only thing that flips a gate, is revoked
        // for a side question by `PLAN_REACHABLE_TOOLS`) — but a ceiling that
        // holds only because a list in another module happens to name the
        // right tool is a ceiling resting on someone else's invariant.
        let plan_gate = (tier == ExecTier::Plan && !side_question).then(|| {
            std::sync::Arc::new(crate::tools::plan_gate::PlanGate::new(plan_restore_tier(
                global_tier,
                requested,
                stored,
                request.metadata.get("caller_role").map(String::as_str),
            )))
        });

        info!(
            run_id = %request.run_id,
            exec_tier = tier.id(),
            default = ?merged.default,
            overrides = merged.overrides.len(),
            plan_restores_to = plan_gate.as_ref().map(|g| g.restore_to().id()),
            side_question,
            "Execution permissions resolved for this turn"
        );
        // Use the exact global facts read for this turn, even if configuration changed
        // during session lookup. A later read must not stand in for the original policy.
        let shell_policy =
            channel_session
                .zip(self.app_config.as_ref())
                .map(|(session, config)| {
                    use super::shell_authority::{ChannelShellPolicy, ChannelShellSnapshot};
                    let policy = ChannelShellPolicy::new(config, global_tier, explicit);
                    let policy = match ingress.zip(epoch) {
                        Some((key, epoch)) => policy.for_panel(key, ingress_policy, epoch),
                        None => policy,
                    };
                    std::sync::Arc::new(ChannelShellSnapshot { session, policy })
                });
        TurnPermissions {
            shell_policy,
            tier,
            explicit: (!is_all_default).then_some(TurnToolPolicy {
                policy: merged,
                pregranted,
                skill_pregrant,
            }),
            plan_gate,
            side_question,
        }
    }

    /// Per-session execution tier, carried in the session's identity metadata
    /// under `custom["exec_tier"]` (same carrier as `custom["project_root"]`,
    /// written through the existing `sessions.patch` RPC).
    ///
    /// A malformed or unknown value is ignored — the turn falls back to the
    /// global tier rather than failing.
    async fn session_exec_tier(
        &self,
        session_key: &crate::gateway::router::SessionKey,
    ) -> Option<ExecTier> {
        let store = self.session_manager.as_ref()?;
        let meta = match store.get_metadata(session_key).await {
            Ok(meta) => meta?,
            Err(e) => {
                warn!(error = %e, "Failed to read session metadata — session exec tier skipped");
                return None;
            }
        };
        match stored_exec_tier(&meta) {
            Ok(tier) => tier,
            Err(raw) => {
                if let Some(value) = raw.as_str() {
                    warn!(%value, "Unknown session exec_tier — falling back to the global tier");
                }
                None
            }
        }
    }

    /// Stamp a request-carried tier onto the session, so the choice outlives
    /// the turn that carried it (later turns send nothing; a page reload reads
    /// the session back). Best-effort: a store failure must not fail the run —
    /// the tier for THIS turn is already resolved and enforced either way.
    async fn persist_session_exec_tier(
        &self,
        session_key: &crate::gateway::router::SessionKey,
        tier: ExecTier,
    ) {
        use crate::config::types::policies::EXEC_TIER_SESSION_KEY;
        use crate::gateway::session_store::types::SessionPatch;

        let Some(store) = self.session_manager.as_ref() else {
            return;
        };
        let patch = SessionPatch {
            metadata: Some(serde_json::json!({ EXEC_TIER_SESSION_KEY: tier.id() })),
            ..Default::default()
        };
        if let Err(e) = store.patch_session(session_key, &patch).await {
            warn!(error = %e, tier = tier.id(), "Failed to persist session exec tier");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{plan_restore_tier, resolve_exec_tier, resolve_exec_tier_with_ceiling};
    use crate::config::types::policies::ExecTier;

    // -------------------------------------------------------------------
    // Crash recovery: the ceiling that may only tighten.
    // -------------------------------------------------------------------

    /// ④ The crash-recovery ceiling only tightens. A `full` snapshot over a
    /// session the operator has since pulled to `ask` resumes at `ask` — the
    /// direction that costs an approval prompt, not the one that executes
    /// unattended at a tier that was revoked.
    #[test]
    fn a_resume_ceiling_never_raises_the_resolved_tier() {
        assert_eq!(
            resolve_exec_tier_with_ceiling(
                ExecTier::Auto,
                None,
                Some(ExecTier::Ask),
                None,
                Some(ExecTier::Full),
            ),
            ExecTier::Ask,
        );
    }

    /// …and it does tighten when the snapshot is the stricter of the two: a
    /// run that crashed while planning comes back planning, even though the
    /// session has since been opened up.
    #[test]
    fn a_resume_ceiling_tightens_when_the_snapshot_is_stricter() {
        assert_eq!(
            resolve_exec_tier_with_ceiling(
                ExecTier::Full,
                None,
                Some(ExecTier::Full),
                None,
                Some(ExecTier::Plan),
            ),
            ExecTier::Plan,
        );
    }

    /// No ceiling ⇒ byte-identical to the three-rung resolution. Guards the
    /// carve-out that every non-resume turn takes.
    #[test]
    fn no_resume_ceiling_leaves_the_resolution_alone() {
        for stored in [None, Some(ExecTier::Plan), Some(ExecTier::Full)] {
            assert_eq!(
                resolve_exec_tier_with_ceiling(ExecTier::Auto, None, stored, None, None),
                resolve_exec_tier(ExecTier::Auto, None, stored, None),
            );
        }
    }

    // -------------------------------------------------------------------
    // Plan mode: what a conversation hands back to.
    // -------------------------------------------------------------------

    /// The plan pick is taken out of the running on BOTH rungs it can arrive
    /// on. Reading only one of them is how the restore tier would come back
    /// `Plan` — a conversation that approves its plan and starts planning
    /// again, with the approval spent getting there.
    #[test]
    fn the_restore_tier_ignores_the_plan_pick_on_every_rung() {
        for (requested, stored) in [
            (Some(ExecTier::Plan), None),
            (None, Some(ExecTier::Plan)),
            (Some(ExecTier::Plan), Some(ExecTier::Plan)),
        ] {
            assert_eq!(
                plan_restore_tier(ExecTier::Auto, requested, stored, None),
                ExecTier::Auto,
                "requested={requested:?} stored={stored:?}"
            );
        }
    }

    /// It is the same resolution, so both clamps still apply. A member cannot
    /// come out of a plan above the install's posture…
    #[test]
    fn the_restore_tier_still_ceilings_a_member() {
        assert_eq!(
            plan_restore_tier(ExecTier::Ask, Some(ExecTier::Plan), None, Some("member")),
            ExecTier::Ask
        );
    }

    /// …and a chat-tier channel cannot come out at `Full` either. It lands on
    /// `Ask`, not on the `Auto` the channel clamp alone would give: taking the
    /// plan pick out of the running leaves a guest with NO explicit tier on
    /// any rung, and a non-operator with no explicit tier defaults to `Ask`
    /// before the clamp is even consulted. Written out because "the clamp
    /// still applies" and "the clamp is what decides" are different claims,
    /// and only the first one is true here.
    #[test]
    fn a_guest_comes_out_of_a_plan_at_the_non_operator_default() {
        for global in [ExecTier::Ask, ExecTier::Auto, ExecTier::Full] {
            assert_eq!(
                plan_restore_tier(global, Some(ExecTier::Plan), None, Some("guest")),
                ExecTier::Ask,
                "global {global:?}"
            );
        }
    }

    /// A conversation that reaches `plan` never resolves out of it by
    /// accident: `plan` is the strictest rung, so both clamps leave it alone.
    #[test]
    fn plan_survives_both_clamps() {
        for role in [Some("member"), Some("guest"), Some("operator"), None] {
            assert_eq!(
                resolve_exec_tier(ExecTier::Auto, Some(ExecTier::Plan), None, role),
                ExecTier::Plan,
                "role {role:?} must be able to put its own conversation in plan mode"
            );
        }
    }

    #[test]
    fn request_tier_outranks_session_and_global() {
        assert_eq!(
            resolve_exec_tier(
                ExecTier::Auto,
                Some(ExecTier::Ask),
                Some(ExecTier::Full),
                None
            ),
            ExecTier::Ask
        );
    }

    #[test]
    fn session_tier_outranks_global_when_the_request_carries_none() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Auto, None, Some(ExecTier::Ask), None),
            ExecTier::Ask
        );
    }

    #[test]
    fn global_tier_governs_when_neither_request_nor_session_names_one() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Ask, None, None, None),
            ExecTier::Ask
        );
    }

    /// The behavior two doc comments used to disagree about — pin it. An
    /// explicit per-chat choice REPLACES the global tier and may raise it.
    #[test]
    fn an_explicit_tier_may_raise_above_the_global_tier() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Ask, None, Some(ExecTier::Full), None),
            ExecTier::Full
        );
        assert_eq!(
            resolve_exec_tier(ExecTier::Ask, Some(ExecTier::Full), None, None),
            ExecTier::Full
        );
    }

    /// The clamp runs AFTER the three rungs, not before: a chat-tier channel
    /// that asks for Full lands on Auto even though Full won the precedence
    /// contest. This is what keeps the raise above from being a hole.
    #[test]
    fn the_channel_clamp_applies_after_resolution_not_before() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Auto, Some(ExecTier::Full), None, Some("guest")),
            ExecTier::Auto
        );
        assert_eq!(
            resolve_exec_tier(ExecTier::Auto, None, Some(ExecTier::Full), Some("guest")),
            ExecTier::Auto
        );
        // The clamp is a ceiling, not an override: a chat channel that asks for
        // Ask still gets Ask.
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, Some(ExecTier::Ask), None, Some("guest")),
            ExecTier::Ask
        );
    }

    #[test]
    fn operator_and_absent_roles_are_not_clamped() {
        // Config-tier channel: an operator surface, runs at the resolved tier.
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, None, None, Some("operator")),
            ExecTier::Full
        );
        // Panel / CLI / cron carry no role at all.
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, None, None, None),
            ExecTier::Full
        );
        // An operator may still raise above their own global dial, because the
        // ceiling is theirs: clamping an operator to their own configuration
        // would turn a default into a cage.
        assert_eq!(
            resolve_exec_tier(ExecTier::Ask, Some(ExecTier::Full), None, Some("operator")),
            ExecTier::Full
        );
        assert_eq!(
            resolve_exec_tier(ExecTier::Ask, Some(ExecTier::Full), None, None),
            ExecTier::Full
        );
    }

    /// An unrecognized role word is not an operator, so it is ceilinged like a
    /// member. This flipped on 2026-08-08 and the flip is the point: the old
    /// pin asserted "an unknown role is not a channel — no clamp, same as no
    /// role", which put every future role word on the *unbounded* side of the
    /// branch by default. `None` (no role at all) means local/internal and is
    /// trusted; a role STRING nobody recognizes means a caller we cannot place,
    /// and those two must not share an answer.
    #[test]
    fn an_unrecognized_role_is_ceilinged_like_any_other_non_operator() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Ask, Some(ExecTier::Full), None, Some("bogus")),
            ExecTier::Ask
        );
    }

    /// Final-review minor: the non-operator default is keyed on the repo-wide
    /// `role_is_operator` predicate, not a `== Some("member")` equality test.
    /// The spelling matters for exactly the roles that are neither: `"guest"`
    /// (what chat-tier channels default to) and anything unrecognized used to
    /// land on the OPERATOR side of the branch and inherit an operator's
    /// configured `Full`. Now they fail closed to `Ask`, like a member.
    #[test]
    fn every_non_operator_role_defaults_to_ask_not_just_the_literal_member() {
        for role in ["member", "guest", "bogus", ""] {
            assert_eq!(
                resolve_exec_tier(ExecTier::Full, None, None, Some(role)),
                ExecTier::Ask,
                "role {role:?} is not an operator and must not inherit the global tier"
            );
        }
        // The two operator spellings are unaffected, byte-identical to before.
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, None, None, Some("operator")),
            ExecTier::Full
        );
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, None, None, None),
            ExecTier::Full
        );
    }

    // -------------------------------------------------------------------
    // P1 member hardening (Task 9): member default tier = Ask.
    // -------------------------------------------------------------------

    /// A member with no explicit pick anywhere (this request and no
    /// persisted session choice) falls back to `Ask`, not the operator-
    /// configured global tier — the actual defect this task closes.
    #[test]
    fn member_with_no_explicit_tier_defaults_to_ask() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, None, None, Some("member")),
            ExecTier::Ask
        );
        assert_eq!(
            resolve_exec_tier(ExecTier::Auto, None, None, Some("member")),
            ExecTier::Ask
        );
    }

    /// Operator resolves the global tier exactly as before — byte-identical.
    #[test]
    fn operator_with_no_explicit_tier_still_resolves_the_global_tier() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, None, None, Some("operator")),
            ExecTier::Full
        );
    }

    /// This is a DEFAULT, not a clamp: an explicit member pick (composer
    /// pill, landing in `requested`) still wins over the `Ask` default and
    /// may raise above it — **up to the install's own posture**.
    #[test]
    fn a_members_explicit_pick_still_wins_over_the_member_default() {
        // Global `Full` — the operator has said the tier axis gates nothing
        // here, so the member's pick stands.
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, Some(ExecTier::Auto), None, Some("member")),
            ExecTier::Auto
        );
    }

    /// Same for a session-stored tier from an earlier explicit pick: it
    /// outranks the member default exactly like it outranks the global one.
    #[test]
    fn a_members_stored_session_tier_still_wins_over_the_member_default() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Auto, None, Some(ExecTier::Auto), Some("member")),
            ExecTier::Auto
        );
    }

    // -------------------------------------------------------------------
    // Round 2 (2026-08-08): the non-operator ceiling.
    // -------------------------------------------------------------------

    /// The defect these pins close. `chat.send { exec_tier: "full" }` is a
    /// plain per-request parameter (`handlers/agent.rs`, rejected only if the
    /// id is unknown), and it landed in `requested`, which outranked
    /// everything. The clamp the doc named as the thing bounding members —
    /// `channel_permission_level_from_role` — returns `None` for `"member"`,
    /// so it never ran. A member could turn the tier off entirely.
    #[test]
    fn a_member_cannot_raise_above_the_operators_global_tier() {
        for global in [ExecTier::Ask, ExecTier::Auto] {
            assert_eq!(
                resolve_exec_tier(global, Some(ExecTier::Full), None, Some("member")),
                global,
                "a member asking for Full under a global {global:?} must land on \
                 {global:?} — the tier axis is the operator's to set"
            );
            // The stored rung is the same door with a longer hinge: pick Full
            // once and every later turn reads it back from the session row.
            assert_eq!(
                resolve_exec_tier(global, None, Some(ExecTier::Full), Some("member")),
                global
            );
        }
    }

    /// The ceiling only ever tightens. A member who deliberately picks a
    /// STRICTER tier than the install's keeps it — arming your own gate is
    /// never something a ceiling should undo.
    #[test]
    fn the_ceiling_never_raises_a_members_own_stricter_choice() {
        assert_eq!(
            resolve_exec_tier(ExecTier::Full, Some(ExecTier::Ask), None, Some("member")),
            ExecTier::Ask
        );
        assert_eq!(
            resolve_exec_tier(ExecTier::Auto, Some(ExecTier::Ask), None, Some("member")),
            ExecTier::Ask
        );
    }

    /// An operator's own resolution is byte-identical to before the ceiling
    /// existed — including the case where they raise above their global dial.
    #[test]
    fn the_ceiling_is_invisible_to_operators_and_to_local_callers() {
        for role in [Some("operator"), None] {
            for global in [ExecTier::Ask, ExecTier::Auto, ExecTier::Full] {
                for pick in [ExecTier::Ask, ExecTier::Auto, ExecTier::Full] {
                    assert_eq!(
                        resolve_exec_tier(global, Some(pick), None, role),
                        pick,
                        "role {role:?} must resolve its explicit pick unchanged"
                    );
                }
                assert_eq!(resolve_exec_tier(global, None, None, role), global);
            }
        }
    }

    // -------------------------------------------------------------------
    // A skill's `allowed-tools` pre-grant: the tier's Ask, and nothing else.
    // -------------------------------------------------------------------

    fn mutating(name: &str) -> crate::config::types::policies::ToolFacts<'_> {
        crate::config::types::policies::ToolFacts {
            name,
            idempotent: false,
            requires_approval: false,
        }
    }

    #[test]
    fn a_pregrant_lifts_the_tier_ask_but_never_an_explicit_deny() {
        use crate::config::types::policies::{effective_permission, ToolPermissionsConfig};
        use crate::extension::PermissionAction;
        let mut merged = ToolPermissionsConfig::default();
        merged
            .overrides
            .insert("bash".into(), PermissionAction::Deny);
        merged
            .overrides
            .insert("net_*".into(), PermissionAction::Ask);
        let folded = super::apply_pregrant(
            &mut merged,
            &[
                "bash".to_string(),
                "net_fetch".to_string(),
                "file_write".to_string(),
            ],
        );
        assert_eq!(folded, vec!["file_write".to_string()]);
        let at = |tier, name| effective_permission(Some(&merged), Some(tier), mutating(name));
        // Explicit deny and a glob survive the pre-grant.
        assert_eq!(at(ExecTier::Ask, "bash"), PermissionAction::Deny);
        assert_eq!(at(ExecTier::Ask, "net_fetch"), PermissionAction::Ask);
        // The tier's Ask is lifted for the pre-granted mutating tool …
        assert_eq!(at(ExecTier::Ask, "file_write"), PermissionAction::Allow);
        // … and not for an unlisted one.
        assert_eq!(at(ExecTier::Ask, "file_edit"), PermissionAction::Ask);
        // Plan's refusal is a floor, not an Ask: still denied.
        assert_eq!(at(ExecTier::Plan, "file_write"), PermissionAction::Deny);
    }

    /// An exact `allow` outranks the policy's `default`, and a `default` the
    /// operator (or a channel) set to `deny` / `ask` is not the tier's Ask —
    /// so a policy that does not default to `allow` takes no pre-grant.
    #[test]
    fn a_pregrant_never_outranks_a_default_that_is_not_allow() {
        use crate::config::types::policies::{effective_permission, ToolPermissionsConfig};
        use crate::extension::PermissionAction;
        for default in [PermissionAction::Deny, PermissionAction::Ask] {
            let mut merged = ToolPermissionsConfig {
                default,
                ..Default::default()
            };
            let folded = super::apply_pregrant(&mut merged, &["bash".to_string()]);
            assert!(folded.is_empty(), "default {default:?}: folded {folded:?}");
            assert_eq!(
                effective_permission(Some(&merged), Some(ExecTier::Full), mutating("bash")),
                default,
                "default {default:?} must still govern a pre-granted tool"
            );
        }
    }

    /// The gate-removal floor stands down for an exact entry — "a decision a
    /// person wrote". A skill author's list is not one, so a tool that floor
    /// covers is never folded.
    #[test]
    fn a_pregrant_never_names_a_tool_the_gate_removal_floor_covers() {
        use crate::config::types::policies::ToolPermissionsConfig;
        assert!(ExecTier::has_argument_floor("self_config"));
        let mut merged = ToolPermissionsConfig::default();
        let folded = super::apply_pregrant(
            &mut merged,
            &["self_config".to_string(), "bash".to_string()],
        );
        assert_eq!(folded, vec!["bash".to_string()]);
        assert!(!merged.overrides.contains_key("self_config"));
    }

    // -------------------------------------------------------------------
    // `/btw` side questions: the withheld `PlanGate`.
    // -------------------------------------------------------------------

    /// The `&& !side_question` clause at the mint site, pinned by effect
    /// rather than by prose.
    ///
    /// A side question always resolves to `Plan` — the read-only ceiling puts
    /// it there — so it satisfies the gate's own condition and is still
    /// denied the cell: a `PlanGate` is the one thing that can move a turn's
    /// tier mid-run, and a side question's ceiling is a bound on one turn with
    /// nothing to hand back to. Dropping the clause is
    /// observable-consequence-free TODAY (`scratchpad`, the only thing that
    /// flips a gate, is revoked for a side question by `PLAN_REACHABLE_TOOLS`),
    /// which is exactly the shape a prose-only ruling loses to the next
    /// sincere fixer.
    ///
    /// The control arm is what keeps the side arm from passing vacuously: a
    /// turn that reached `Plan` the ordinary way, on the same engine and the
    /// same agent, DOES mint one — so a green side arm reads "withheld", not
    /// "nothing mints here". The tier assertion carries the same load in the
    /// other direction: `plan_gate.is_none()` would also be true of a turn
    /// that never reached `Plan` at all.
    #[tokio::test]
    async fn a_side_question_mints_no_plan_gate_but_an_ordinary_plan_turn_does() {
        use super::super::slash_command::stamp_btw;
        use super::super::tests::{gate_test_agent, gate_test_request, test_engine};
        use crate::config::types::policies::EXEC_TIER_SESSION_KEY;
        use crate::routing::session_key::SessionKey;

        let temp = tempfile::tempdir().expect("tempdir");
        let engine = test_engine();
        let agent = gate_test_agent(&temp, "btw-plan-gate").await;
        let key = SessionKey::main("btw-plan-gate");

        // The metadata key comes from `execute()`'s own first statement, not
        // from a hand-written insert — the flag under test is the one the
        // production path produces.
        let mut side = gate_test_request(&key, "run-btw-plan-gate-side");
        side.input = "/btw what does this module do?".to_string();
        stamp_btw(&side.input, &mut side.metadata);
        let side = engine.resolve_turn_permissions(&side, &agent).await;

        assert!(
            side.side_question,
            "`stamp_btw` must have marked this turn — with the flag off the \
             rest of this test asserts nothing"
        );
        assert_eq!(
            side.tier,
            ExecTier::Plan,
            "the read-only ceiling must have put this turn at `Plan`, so the \
             withheld gate is withheld from a turn that qualifies for it"
        );
        assert!(
            side.plan_gate.is_none(),
            "a side question must mint no `PlanGate`: its ceiling is a bound \
             on this one turn, with nothing to hand back to when it ends"
        );

        let mut plan = gate_test_request(&key, "run-btw-plan-gate-control");
        plan.metadata.insert(
            EXEC_TIER_SESSION_KEY.to_string(),
            ExecTier::Plan.id().to_string(),
        );
        let plan = engine.resolve_turn_permissions(&plan, &agent).await;

        assert!(
            !plan.side_question,
            "the control turn is not a side question"
        );
        assert_eq!(plan.tier, ExecTier::Plan);
        assert!(
            plan.plan_gate.is_some(),
            "a conversation that asked to plan still gets its handoff cell — \
             without this the side arm would pass on an engine that mints none"
        );
    }
}
