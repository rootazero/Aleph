//! `TURN_CONTEXT` task-local — carries the originating channel + session of
//! the agent turn currently executing a tool, so human-in-the-loop tools can
//! route a prompt back to the user.
//!
//! Scoped by [`ScopedToolService::execute`](crate::tools::scoped::ScopedToolService)
//! for calls dispatched through that service. Ordinary raw `tools.invoke`
//! compatibility calls do not install this context or pass through its gates.
//! Reading it never crosses a `tokio::spawn` boundary; tools must not assume
//! that every execution surface supplies a turn context.
//!
//! Read by:
//! - the approval requester adapter (sandbox escalations + `requires_confirmation`)
//! - the `ask_user` clarification tool

use tokio::task_local;

use crate::routing::session_key::SessionKey;

/// Routing context of the agent turn currently executing a tool.
#[derive(Clone, Debug)]
pub struct TurnContext {
    /// Session key of the running turn — the key HITL managers register under.
    pub session_key: SessionKey,
    /// Gateway run id of the running turn. Lets the config-approval gate emit a
    /// run-scoped "waiting for operator approval" notice on the requester's own
    /// output stream. Empty for non-gateway runs (cron, internal, tests) — the
    /// notice is then skipped (best-effort).
    pub run_id: String,
    /// Originating channel id (e.g. `telegram`). Empty for non-channel turns
    /// (cron, webhook, internal).
    pub channel_id: String,
    /// Originating conversation id. Empty for non-channel turns.
    pub conversation_id: String,
    /// Originating gateway connection's authorization role (`"operator"` /
    /// `"guest"`), stamped at run start from `CALLER_ROLE`. `None` for
    /// non-gateway runs (cron, internal) and for the local no-auth daemon —
    /// both treated as trusted by the config-tier gate.
    pub caller_role: Option<String>,
    /// The originating channel's `tool_permissions` override layer, as the JSON
    /// string carried in run metadata under `CHANNEL_TOOL_PERMISSIONS_KEY`.
    /// `None` for non-channel turns. Delegation tools (`session_send`) forward
    /// this so a child run inherits the same restrictive deny layer the channel
    /// turn ran under — without it, a guest channel could bypass its own
    /// `deny` override by delegating (see `sessions/send_tool.rs`).
    pub channel_tool_permissions: Option<String>,
    /// True when this run is UNATTENDED — no human on any surface (a goal /
    /// loop continuation, heartbeat, A2A delegation, cron with no origin
    /// channel). Mirrors the `UNATTENDED_KEY` run-metadata marker the
    /// execution engine already feeds `ScopedToolService::with_unattended`.
    /// Carried here so delegation tools (`session_send`) can propagate it to
    /// wait-mode children too. Losing it in propagation got more expensive on
    /// 2026-08-28, not less: the child then reads as ATTENDED, and an attended
    /// approval has no deadline, so instead of failing closed instantly it now
    /// parks until the run's own wall clock — waiting on a human who is not
    /// there, because the parent already knew there was none.
    pub unattended: bool,
    /// The plan → build handoff cell, when this turn resolved to
    /// [`ExecTier::Plan`](crate::config::types::policies::ExecTier::Plan) and is
    /// not a `/btw` side question; `None` otherwise (and then everything below
    /// is byte-identical to a build with no plan mode at all).
    ///
    /// The side-question exception is deliberate, not an omission: a side
    /// question always resolves to `Plan`, and this cell is the one thing that
    /// can move a turn's tier mid-run. Its ceiling has nothing to hand back to,
    /// so it is withheld — see `resolve_turn_permissions`. Do not reintroduce a
    /// `Plan ⇒ Some` assertion at any consumer.
    ///
    /// It rides HERE rather than as a fourteenth parameter of
    /// `build_request_tool_service` because the run builds the tool service
    /// **twice** — once for itself and once as the parent view handed to
    /// spawned children — and both calls already pass this context. One
    /// `Arc`, therefore one gate: a second construction site would have given
    /// the children a gate that no approval ever opens.
    ///
    /// Read by `ScopedToolService::effective_exec_tier` (the enforcement
    /// chokepoint holds this struct) and flipped by `scratchpad`'s
    /// `request_approval` (which reaches it through the [`TURN_CONTEXT`]
    /// task-local this same struct is scoped into around every dispatch).
    pub plan_gate: Option<std::sync::Arc<crate::tools::plan_gate::PlanGate>>,
    /// This turn is a `/btw` side question.
    ///
    /// Minted beside `plan_gate` in `resolve_turn_permissions` — the one place
    /// that already resolves per-turn permission facts. Deliberately NOT
    /// derived from the session key's shape: matching an `ephemeral_id`
    /// prefix would be a second derivation of a fact the request already
    /// carries, and a string match is exactly the kind of predicate that
    /// keeps working right up until someone renames the prefix.
    pub side_question: bool,
    /// Server-minted capability for this exact run, never ambient role/JSON.
    pub telecom_authority: Option<crate::gateway::telecom::lifecycle_tools::TelecomToolAuthority>,
}

/// Canonical operator-role predicate for a raw `caller_role` string. `None`
/// (absent = loopback/local) and `"operator"` are operator; everything else
/// (chat-tier channels default to `"guest"`) is not.
#[must_use]
pub fn role_is_operator(role: Option<&str>) -> bool {
    matches!(role, None | Some("operator"))
}

impl TurnContext {
    /// A parent tool view may restrict a child but cannot grant call authority.
    pub fn without_telecom_authority(mut self) -> Self {
        self.telecom_authority = None;
        self
    }

    /// True when the turn has a reachable channel to deliver a prompt to.
    /// HITL tools must deny / fail gracefully when this is false.
    #[must_use]
    pub const fn is_channel_routable(&self) -> bool {
        !self.channel_id.is_empty() && !self.conversation_id.is_empty()
    }

    /// True when the originating connection may mutate Aleph's own config.
    /// Absent role = trusted local/internal run; `"operator"` = config tier;
    /// any other value (e.g. `"guest"`) = chat tier (gated).
    #[must_use]
    pub fn caller_is_operator(&self) -> bool {
        role_is_operator(self.caller_role.as_deref())
    }
}

task_local! {
    /// The routing context of the agent turn currently executing a tool.
    pub static TURN_CONTEXT: TurnContext;
}

tokio::task_local! {
    /// The exec tier the running turn resolved to (`ask` / `auto` / `full`;
    /// `plan` composes through the plan gate instead), scoped by
    /// `ScopedToolService::execute` — the same chokepoint that scopes
    /// [`TURN_CONTEXT`] — from `ScopedToolService::effective_exec_tier`.
    ///
    /// Sole consumer: [`crate::approval::lift_ask_under_full_tier`], which
    /// lets a policy-level `Ask` resolve to `Allow` when the operator already
    /// answered the question by picking the Full tier for this conversation.
    /// Unset (cron, internal, tests, any non-gateway run) reads as `None`,
    /// and `None` lifts nothing — the fail-closed default.
    pub static TURN_EXEC_TIER: crate::config::types::policies::ExecTier;
}

tokio::task_local! {
    pub(crate) static TURN_SESSION_MODE: crate::config::types::policies::SessionMode;
}

/// Only explicit delegation may copy this decision into another run.
pub(crate) fn current_session_mode() -> Option<crate::config::types::policies::SessionMode> {
    TURN_SESSION_MODE.try_with(|mode| *mode).ok()
}

/// The exec tier of the turn currently executing a tool, when the dispatch
/// chokepoint published one. See [`TURN_EXEC_TIER`].
#[must_use]
pub fn current_exec_tier() -> Option<crate::config::types::policies::ExecTier> {
    TURN_EXEC_TIER.try_with(|t| *t).ok()
}

tokio::task_local! {
    /// Why the tool call running now may run no inline shell command
    /// (`` !`cmd` `` in a skill's body), or `None` when it may: the one rule
    /// ([`inline_shell_refusal`](crate::extension::inline_shell::inline_shell_refusal))
    /// over this turn's caller role and what the tool gate answers for
    /// `bash` on this call. Scoped by `ScopedToolService::execute` — the
    /// chokepoint that scopes [`TURN_CONTEXT`] and [`TURN_EXEC_TIER`], and
    /// the one place that holds both facts. The command face derives the
    /// same rule from the same two facts at render time
    /// (`slash_command_body::inline_shell_refusal`).
    ///
    /// Sole consumer: `skill_read` (`skill::preprocess`).
    pub static TURN_INLINE_SHELL: Option<&'static str>;
}

/// Why the tool call running now may run no inline shell command, or `None`
/// ([`TURN_INLINE_SHELL`]). A call no tool gate judged — outside the dispatch
/// chokepoint: the `tools.invoke` RPC, a direct call, a test — may run none:
/// "not judged" is not "allowed".
#[must_use]
pub fn current_inline_shell_refusal() -> Option<&'static str> {
    TURN_INLINE_SHELL
        .try_with(|refusal| *refusal)
        .unwrap_or(Some("no tool gate judged this call"))
}

tokio::task_local! {
    /// Raw channel user id of the human whose message triggered the current
    /// run — the approval "originator".
    ///
    /// Unlike [`TURN_CONTEXT`] (scoped per-agent at the tool-dispatch
    /// chokepoint), this is one value for the whole run tree, so it is scoped
    /// once at the run-loop boundary alongside `FsScope` / agent-id /
    /// project-root (`run_agent_loop`). `None` for non-channel runs (cron,
    /// internal, Panel) and for spawned subagents that do not re-publish it —
    /// a missing originator makes the approval-originator gate a no-op, so the
    /// behaviour degrades to the pre-existing "any paired user" rule. Read by
    /// the channel approval bridge so a pending record can carry it to the
    /// button-callback gate (`ManagerCallbackSink::handle_callback`).
    pub static TURN_ORIGINATOR: Option<String>;
}

/// Run `fut` with `originator` visible to [`current_originator`] for the
/// lifetime of the future. Publishing `None` explicitly keeps a nested run from
/// leaking an outer run's originator.
pub async fn with_originator<F, T>(originator: Option<String>, fut: F) -> T
where
    F: std::future::Future<Output = T>,
{
    TURN_ORIGINATOR.scope(originator, fut).await
}

/// The originating channel user id of the current run, or `None` outside a
/// scope / for non-channel runs.
#[must_use]
pub fn current_originator() -> Option<String> {
    TURN_ORIGINATOR.try_with(Clone::clone).ok().flatten()
}

/// Returns the current turn's routing context, or `None` outside a turn scope.
#[must_use]
pub fn current_turn_context() -> Option<TurnContext> {
    TURN_CONTEXT.try_with(|t| t.clone()).ok()
}

tokio::task_local! { pub(crate) static TURN_CALLER_IS_LOOPBACK: bool; }

pub(crate) fn turn_caller_is_loopback() -> bool {
    TURN_CALLER_IS_LOOPBACK
        .try_with(|local| *local)
        .unwrap_or(false)
}

// A child can share the parent's routing context. Only the root service
// receives the additional grant. A dropped engine guard revokes it.
pub(crate) type UserGrant = std::sync::Weak<crate::workflow::admission::UserTurn>;
tokio::task_local! { pub(crate) static USER_GRANT: Option<UserGrant>; }

/// Preserve a live root grant across the owned tool task, never across a new agent.
pub(crate) fn carry_tool_invocation<F>(future: F) -> futures::future::BoxFuture<'static, F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    use crate::gateway::handoff::AdmittedTurn;

    let grant = current_user_turn().as_ref().map(std::sync::Arc::downgrade);
    let future = TURN_CALLER_IS_LOOPBACK.scope(turn_caller_is_loopback(), future);
    let future = USER_GRANT.scope(grant, future);
    let admitted = TURN_CONTEXT.try_with(|turn| {
        AdmittedTurn::capture_tool(&turn.run_id, &turn.session_key)
            .map(|proof| (turn.run_id.clone(), proof))
    });
    match admitted {
        Ok(Some((run, proof))) => {
            crate::memory::runtime::carry(AdmittedTurn::scope(Some(proof), run, future))
        }
        _ => crate::memory::runtime::carry(future),
    }
}

pub(crate) fn current_user_turn() -> Option<std::sync::Arc<crate::workflow::admission::UserTurn>> {
    let grant = USER_GRANT
        .try_with(Clone::clone)
        .ok()
        .flatten()?
        .upgrade()?;
    TURN_CONTEXT
        .try_with(|turn| {
            if turn.side_question || turn.unattended {
                return None;
            }
            let live = crate::gateway::execution_engine::LiveUserTurn::lookup(
                &turn.run_id,
                &turn.session_key,
            )?;
            std::sync::Arc::ptr_eq(&live, &grant).then_some(live)
        })
        .ok()
        .flatten()
}

/// The plan → build handoff cell of the turn currently executing a tool.
///
/// `None` outside a scoped turn and on every turn that is not planning — the
/// two are indistinguishable here on purpose, because the one caller
/// (`scratchpad`'s `request_approval`) treats both the same way: there is no
/// read-only gate to lift, so approval stays the advisory checkpoint it has
/// always been.
#[must_use]
pub fn current_plan_gate() -> Option<std::sync::Arc<crate::tools::plan_gate::PlanGate>> {
    TURN_CONTEXT
        .try_with(|t| t.plan_gate.clone())
        .ok()
        .flatten()
}

/// Agent id of the turn currently executing a tool, or `None` outside a
/// scoped turn (direct calls, non-gateway paths, tests).
///
/// Agent-scoped tools (`memory_search` workspace + smart-recall resolution)
/// MUST prefer this over the shared `Arc<RwLock<…>>` registry handles: those
/// handles are process-global and rewritten at every run start, so a
/// concurrent run of another agent can overwrite them mid-turn and the tool
/// would bind to the wrong agent's workspace/profile.
#[must_use]
pub fn current_agent_id() -> Option<String> {
    TURN_CONTEXT
        .try_with(|t| t.session_key.agent_id().to_string())
        .ok()
}

/// Session key (wire form) of the turn currently executing a tool, or `None`
/// outside a scoped turn (direct calls, non-gateway paths, tests).
///
/// Session-binding tools (`loop`, `goal`, `scratchpad`, `strategy`,
/// `memory_search` scope=current_session) MUST prefer this over the shared
/// `Arc<RwLock<String>>` registry handle: the handle is process-global and
/// rewritten at every run start, so a concurrent run of another agent can
/// overwrite it mid-turn and the tool would bind to the wrong session.
#[must_use]
pub fn current_session_key() -> Option<String> {
    TURN_CONTEXT
        .try_with(|t| t.session_key.to_key_string())
        .ok()
}

#[cfg(test)]
mod caller_tier_tests {
    use super::*;
    use crate::routing::session_key::SessionKey;

    fn ctx(role: Option<&str>) -> TurnContext {
        TurnContext {
            session_key: SessionKey::main("t"),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: role.map(String::from),
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        }
    }

    #[tokio::test]
    async fn worktree_directory_grant_survives_tool_dispatch_without_elevating_role() {
        for (role, local, expected) in [
            ("member", true, true),
            ("member", false, false),
            ("operator", false, true),
        ] {
            let turn = ctx(Some(role));
            let allowed = TURN_CONTEXT
                .scope(
                    turn,
                    TURN_CALLER_IS_LOOPBACK.scope(local, async move {
                        tokio::spawn(carry_tool_invocation(async move {
                            assert_eq!(
                                current_turn_context().unwrap().caller_is_operator(),
                                role == "operator"
                            );
                            crate::projects::authz::may_choose_worktree_directory()
                        }))
                        .await
                        .unwrap()
                    }),
                )
                .await;
            assert_eq!(allowed, expected);
            assert_eq!(
                allowed,
                crate::gateway::caller_identity::caller_may_choose_directory_as(Some(role), local)
            );
        }
    }

    #[tokio::test]
    async fn desktop_loop_tool_task_keeps_only_its_registered_turn() {
        use crate::gateway::{
            agent_instance::AgentRegistry,
            caller_identity::with_verified_caller_identity,
            handoff::{AdmittedTurn, HandoffService},
            router::DesktopChat,
            session_store::{
                file_backend::{FileSessionStore, FileSessionStoreConfig},
                SessionStore,
            },
        };
        use std::sync::Arc;

        async fn forwarded(turn: TurnContext, key: SessionKey) -> Option<AdmittedTurn> {
            TURN_CONTEXT
                .scope(turn, async {
                    tokio::spawn(carry_tool_invocation(async move {
                        assert!(current_user_turn().is_none());
                        assert!(tokio::spawn(async { AdmittedTurn::author("run") })
                            .await
                            .unwrap()
                            .is_none());
                        AdmittedTurn::capture("run", &key)
                    }))
                    .await
                    .unwrap()
                })
                .await
        }

        let dir = tempfile::tempdir().unwrap();
        let sessions: Arc<dyn SessionStore> = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: dir.path().to_owned(),
                ..Default::default()
            })
            .unwrap(),
        );
        let service = HandoffService::new(
            sessions.clone(),
            Arc::new(AgentRegistry::new()),
            Default::default(),
        );
        let admitted = with_verified_caller_identity(
            Some("member".into()),
            Some("alice".into()),
            true,
            None,
            Some("alice".into()),
            async {
                let key = sessions
                    .create_desktop_chat(DesktopChat::new("main").unwrap())
                    .await
                    .unwrap();
                sessions
                    .switch_chat_agent(&aleph_protocol::chat_handoff::SwitchAgent {
                        session_key: key.to_key_string(),
                        agent_id: "second".into(),
                        expected_revision: 0,
                        request_id: "switch".into(),
                    })
                    .await
                    .unwrap();
                service.admit_turn(&key, Some(1)).await.unwrap()
            },
        )
        .await;
        let key = admitted.chat_key.clone();
        let mut turn = ctx(Some("member"));
        turn.run_id = "run".into();
        turn.session_key = admitted.execution_key.clone();
        assert!(forwarded(turn.clone(), key.clone()).await.is_none());
        AdmittedTurn::scope(Some(admitted.clone()), "run".into(), async {
            assert_eq!(forwarded(turn.clone(), key.clone()).await, Some(admitted));
            let mut other = turn.clone();
            other.run_id = "other".into();
            assert!(forwarded(other, key.clone()).await.is_none());
            turn.session_key = key.clone();
            assert!(forwarded(turn, key).await.is_none());
        })
        .await;
    }

    #[test]
    fn operator_and_local_are_operator() {
        assert!(ctx(Some("operator")).caller_is_operator());
        assert!(
            ctx(None).caller_is_operator(),
            "no role = trusted local/internal run"
        );
    }

    #[test]
    fn chat_tier_is_not_operator() {
        assert!(!ctx(Some("guest")).caller_is_operator());
    }

    #[test]
    fn role_is_operator_table() {
        assert!(role_is_operator(None), "absent role = local/operator");
        assert!(role_is_operator(Some("operator")));
        assert!(!role_is_operator(Some("guest")));
        assert!(!role_is_operator(Some("chat")));
    }

    /// Pin (spec §4.6, P0 identity foundation, Task 7): a `"member"` caller
    /// role — the role `resolve_connection_identity` stamps for a device
    /// bound to a `UserRole::Member` user — must NOT satisfy the operator
    /// predicate. This is what bounds member tool execution by the EXISTING
    /// per-tool operator gate (`ScopedToolService::check_operator_gate` in
    /// `src/tools/scoped/dispatch.rs`, which calls
    /// `TurnContext::caller_is_operator()`) without that gate needing any
    /// member-specific code of its own. If this assertion ever fails, the
    /// gate has silently loosened for every OPERATOR_TOOLS-gated tool.
    #[test]
    fn member_role_is_not_operator() {
        assert!(!ctx(Some("member")).caller_is_operator());
        assert!(!role_is_operator(Some("member")));
    }
}
