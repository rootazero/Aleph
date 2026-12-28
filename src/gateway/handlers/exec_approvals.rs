//! Exec approval RPC handlers.
//!
//! Handlers for exec approval operations:
//! - exec.approval.resolve - Resolve an approval with a decision
//! - exec.approvals.pending - List pending approvals
//!
//! Approval grants are in-memory only (once / session), so there is no
//! approval config to read or write.
//!
//! # Who may answer (2026-08-08)
//!
//! The `exec.` family used to be admin-gated wholesale, which made the DEFAULT
//! execution tier a dead end for every member: `Auto` parks any non-idempotent
//! tool call on an approval, and the only principal permitted to resolve it was
//! somebody else, so the call sat for the whole approval window and then died
//! as `Timeout`. Both methods are now carved open
//! (`method_admin::MEMBER_CARVE_OUTS`) and owner-scoped HERE instead, against
//! the approval record's own `session_key`.
//!
//! That carve-out and this scoping are ONE decision — deleting the checks below
//! silently hands every member every other member's parked commands, which is
//! also the argument for why the gate could not simply be widened to `"member"`
//! at the chokepoint.
//!
//! The shape is copied from [`super::clarification`], this module's twin, down
//! to the two asymmetric rulings it makes: a list drops anything it cannot
//! resolve, and an addressed resolve answers "not yours" with the SAME response
//! as "not there" so the id space cannot be probed.

#[cfg(any(test, feature = "test-helpers"))]
#[doc(hidden)]
pub use crate::gateway::execution_engine::shell_authority::guided_fixture::test_guided_card;

pub(crate) mod guided;
use crate::sync_primitives::Arc;

use serde::{Deserialize, Serialize};
use serde_json::json;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INVALID_PARAMS};
use super::super::router::SessionKey;
use super::HandlerRegistry;
use crate::exec::{ApprovalDecisionType, ExecApprovalManager, PendingApproval};
use crate::gateway::desktop_capability::{
    native_cards, native_control, native_request_session, NativeApprovalCard, NativeControl,
};
use crate::gateway::session_store::SessionStore;
use crate::gateway::visibility;

/// Parameters for exec.approval.resolve
#[derive(Debug, Deserialize)]
pub struct ApprovalResolveParams {
    /// Approval request ID
    pub id: String,
    /// Decision
    pub decision: ApprovalDecisionType,
    /// Deprecated wire-compatible display name. The audit actor comes from
    /// the authenticated Gateway caller, never from this client-provided value.
    #[serde(default)]
    pub resolved_by: Option<String>,
    /// Free-text reason for a `deny` decision, relayed verbatim to the model
    /// so it re-plans on the human's actual objection. Ignored on approvals.
    #[serde(default)]
    pub reason: Option<String>,
}

/// Response for list pending
#[derive(Debug, Serialize)]
pub struct PendingListResponse {
    pub pending: Vec<PendingApproval>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) native: Vec<NativeApprovalCard>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) native_available: Option<bool>,
}

/// Register all exec-approval methods in the JSON-RPC handler registry.
/// All methods share a single `Arc<ExecApprovalManager>`.
///
/// `sessions` backs the per-user visibility checks both handlers apply — the
/// same `SessionStore` every other session-scoped RPC resolves ownership
/// against, and the same argument [`super::clarification::register_handlers`]
/// takes for the same reason.
pub fn register_handlers(
    registry: &mut HandlerRegistry,
    manager: Arc<ExecApprovalManager>,
    sessions: Arc<dyn SessionStore>,
) {
    {
        let m = manager.clone();
        let s = sessions.clone();
        registry.register("exec.approval.resolve", move |req| {
            let m = m.clone();
            let s = s.clone();
            async move { handle_approval_resolve(req, m, s).await }
        });
    }
    {
        let m = manager.clone();
        let s = sessions.clone();
        registry.register("exec.approvals.pending", move |req| {
            let m = m.clone();
            let s = s.clone();
            async move { handle_approvals_pending(req, m, s).await }
        });
    }
    guided::register(registry, sessions.clone());
    registry.register("exec.native.control", move |req| {
        let sessions = sessions.clone();
        async move { handle_native_control(req, &*sessions).await }
    });
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NativeControlParams {
    id: uuid::Uuid,
    action: NativeControl,
}

async fn handle_native_control(
    request: JsonRpcRequest,
    sessions: &dyn SessionStore,
) -> JsonRpcResponse {
    if guided::requested(&request) {
        return guided::handle(request, sessions).await;
    }
    let params = request
        .params
        .and_then(|params| serde_json::from_value::<NativeControlParams>(params).ok());
    let caller = crate::gateway::caller_identity::current_session_control_user();
    if let (Some(params), Some(caller)) = (params, caller) {
        if let Some(key) = native_request_session(&caller, params.id) {
            if native_session_visible(sessions, &key).await
                && native_control(&caller, params.id, params.action)
            {
                return JsonRpcResponse::success(request.id, json!({ "ok": true }));
            }
        }
    }
    JsonRpcResponse::error(
        request.id,
        INVALID_PARAMS,
        "Native authorization request unavailable",
    )
}

async fn native_session_visible(sessions: &dyn SessionStore, session_key: &str) -> bool {
    let Some(key) = SessionKey::from_key_string(session_key) else {
        return false;
    };
    matches!(sessions.get_metadata(&key).await, Ok(Some(meta)) if visibility::session_visible(&meta))
}

/// Whether the approval raised in `session_key` is addressable by this caller.
///
/// # The short-circuit is on ROLE, and that is deliberate
///
/// It would be natural to write `visibility::visible_owner_filter().is_none()`
/// here, the way `clarification.pending` does. It would also be wrong, and
/// silently: an operator's `CALLER_USER` is `OWNER_USER_ID`, not `None`
/// (`resolve_connection_identity`), so that predicate is `Some(..)` for them and
/// the filter would engage — quietly removing every MEMBER's card from the
/// operator's list. The event plane admits those same frames to an admin
/// (`event_visibility`'s `BySessionKeyOrAdmin`), and the Panel rebuilds
/// `pending_approvals` from THIS method every time such a frame lands, so the
/// two halves disagreeing does not merely hide the card — the operator watches
/// it arrive and then vanish on the refetch it triggered.
///
/// [`caller_is_member`](crate::gateway::caller_identity::caller_is_member) is
/// the same predicate the admin gate enforces and the role half of the event
/// plane's arm, so the RPC face and the delivery face answer this from one
/// derivation. An operator's view is therefore byte-identical to what it was
/// before this method was scoped at all.
///
/// A key that does not parse, or whose session row is not there, answers
/// `false`: this predicate is asked "may I be told this approval exists", and
/// "I could not work out whose it is" must never mean "everyone's".
///
/// ## Why the record, not just its `session_key`
///
/// One family of cards is raised *because* the requester may not decide: the
/// config-tier gate (`ScopedToolService::check_operator_gate`) parks a call
/// after `role_is_operator` says no, and `OperatorApprovalRequester` registers
/// the pending entry under the requester's OWN session — it has to, because the
/// manager matches `record.session_key` when cascading a session grant and when
/// clearing a session's entries. Asking only "is that session yours" therefore
/// answers "yes" to the very member the gate exists to stop, and both methods
/// below are in `MEMBER_CARVE_OUTS`: they could enumerate the escalation and
/// then resolve it. So the fact rides on the record
/// ([`ExecApprovalRecord::operator_only`]) and is asked FIRST — the ownership
/// question is not merely wrong here, it is the wrong question.
async fn approval_addressable_by_caller(
    sessions: &dyn SessionStore,
    record: &crate::exec::manager::ExecApprovalRecord,
) -> bool {
    if !crate::gateway::caller_identity::caller_is_member() {
        return true;
    }
    if record.operator_only {
        return false;
    }
    let Some(key) = SessionKey::from_key_string(&record.session_key) else {
        return false;
    };
    let Ok(Some(meta)) = sessions.get_metadata(&key).await else {
        return false;
    };
    member_can_address_approval(record, &meta)
}

/// Used also by sessions.list, which already has the session row in hand.
pub(crate) fn member_can_address_approval(
    record: &crate::exec::manager::ExecApprovalRecord,
    meta: &crate::gateway::session_store::types::SessionMetadata,
) -> bool {
    if record.operator_only {
        return false;
    }
    if let Some(originator) = originator_narrows_within_room(record, meta) {
        // BOTH facts, not either one. The originator is who the card belongs
        // to; the caller's current visibility of the session is whether that
        // person may still act in this room at all. Asking for only the
        // first let a REMOVED member's card fall through to the
        // roster-wide branch below — i.e. removing the originator WIDENED
        // the card to the whole room, the opposite of what removal means.
        return crate::gateway::caller_identity::current_caller_user().as_deref()
            == Some(originator)
            && visibility::session_visible(meta);
    }
    visibility::session_visible(meta)
}

/// Whether `record`'s `originator_user_id` should REPLACE (not merely add to)
/// the plain roster-wide `session_visible` check above — i.e. whether the
/// value can be trusted as an Aleph principal at all, rather than a raw
/// channel-platform id from a DIFFERENT producer of the same field.
///
/// `ExecApprovalRecord::originator_user_id` has two producers that write two
/// different id namespaces into the same field: `teams::broadcast::member_run_metadata`
/// stamps an Aleph `u-*` user id (the room's speaker), while
/// `inbound_router::executor` stamps a raw, un-normalized channel-platform
/// sender id — and that second producer's value can reach THIS gate too, via
/// `OperatorApprovalRequester`'s fallback leg
/// (`FallbackApprovalRequester`, when a channel-routed run's channel becomes
/// momentarily unregistered). Comparing a raw channel id against
/// `current_caller_user()` (always Aleph `u-*`) can never match, so if this
/// function narrowed on scope alone it would make that fallback card
/// admin-only — a real regression for the (already correct, already tested)
/// case where a paired channel member resolves their own fallback card via
/// plain session ownership.
///
/// So the check is scope-gated AND namespace-gated: `Some(originator)` only
/// when the session is a Project (room) — the ONE case `session_visible` is
/// roster-wide rather than an exact owner match, which is precisely the case
/// D3 ("route to the speaker, not the whole room") needs narrowed — AND the
/// originator is an Aleph principal rather than a raw channel-platform id.
///
/// The namespace is read from the ID ITSELF, never from whether that id
/// happens to be on the room's roster right now. Roster membership is
/// mutable state, and reading it here made the card's audience depend on it:
/// removing the originator from the room flipped the narrowing OFF and the
/// card widened to the whole room — removal handed the card to everyone else
/// instead of taking it away. The id's namespace does not change when a
/// person is removed from a room.
///
/// A raw channel-platform id is never an Aleph principal, so the fallback
/// case above is untouched: `None` here keeps exactly today's
/// `session_visible` behaviour for it.
fn originator_narrows_within_room<'a>(
    record: &'a crate::exec::manager::ExecApprovalRecord,
    meta: &crate::gateway::session_store::types::SessionMetadata,
) -> Option<&'a str> {
    let originator = record.originator_user_id.as_deref()?;
    let scope = meta
        .scope_id
        .as_deref()
        .and_then(crate::scope::ScopeId::parse)?;
    if !matches!(scope, crate::scope::ScopeId::Project(_)) {
        return None;
    }
    if !is_aleph_principal_id(originator) {
        return None;
    }
    Some(originator)
}

/// Is `id` an Aleph principal id (`u-<suffix>`) rather than a raw
/// channel-platform sender id?
///
/// The two producers of `originator_user_id` write two different id
/// namespaces into the same field, and only one of them is an Aleph user:
/// `teams::broadcast` stamps the room speaker's `u-*` id, while
/// `inbound_router::executor` stamps the raw platform sender id. The Aleph
/// user namespace is the `u-` prefix (users are minted as `u-<uuid>`), and
/// `current_caller_user()` is always an Aleph `u-*` id — so an id outside
/// that namespace can never be the caller this gate compares against.
fn is_aleph_principal_id(id: &str) -> bool {
    id.strip_prefix("u-")
        .is_some_and(|suffix| !suffix.is_empty())
}

/// Handle exec.approval.resolve
///
/// Resolves a pending approval with a decision.
///
/// The approval is addressed by an opaque id, so ownership is resolved through
/// it: `get_pending` → the record's own `session_key` → the same visibility
/// predicate every session-addressed RPC uses. An approval belonging to someone
/// else is answered by the SAME arm as an id that was never issued — one
/// message, one code — so a member cannot use this method to learn that another
/// member has a command parked, nor which id it holds.
async fn handle_approval_resolve(
    request: JsonRpcRequest,
    manager: Arc<ExecApprovalManager>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let params: ApprovalResolveParams = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Ownership BEFORE the manager: `resolve_with_reason` unblocks the waiting
    // tool call, and that is not something to do first and check afterwards.
    let addressable = match manager.get_pending(&params.id) {
        Some(p) => {
            guided::legacy_visible(&manager, &p.record.id, p.record.guided_attempt)
                && approval_addressable_by_caller(&*sessions, &p.record).await
        }
        None => false,
    };

    // Never trust a caller-provided display name in the audit record. Internal
    // calls without a Gateway caller retain an empty actor.
    let resolved_by = crate::gateway::caller_identity::current_caller_user()
        .map(|user_id| format!("Panel ({user_id})"));

    // Member ownership is checked asynchronously above, so repeat the
    // operator-only exclusion under the manager lock. Trusted operators keep
    // the by-id path; a member must not resolve an entry replaced while the
    // session metadata lookup was in flight.
    let resolved = addressable
        && if crate::gateway::caller_identity::caller_is_member() {
            manager.resolve_for_channel_with_reason(
                &params.id,
                params.decision,
                resolved_by,
                params.reason,
            )
        } else {
            manager.resolve_with_reason(&params.id, params.decision, resolved_by, params.reason)
        };

    if resolved {
        JsonRpcResponse::success(request.id, json!({ "ok": true }))
    } else {
        JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("Approval not found or already resolved: {}", params.id),
        )
    }
}

/// Handle exec.approvals.pending
///
/// Returns list of pending approvals.
///
/// Each item is filtered by its OWN session's visibility. The list is
/// process-wide and small, so a per-item check is the natural shape (same
/// ruling as `clarification.pending`); an unrestricted caller sees every item,
/// unchanged from before this method was open to members at all.
async fn handle_approvals_pending(
    request: JsonRpcRequest,
    manager: Arc<ExecApprovalManager>,
    sessions: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let mut all = manager.list_pending();
    all.retain(|item| {
        guided::legacy_visible(&manager, &item.record.id, item.record.guided_attempt)
    });

    let pending = if !crate::gateway::caller_identity::caller_is_member() {
        all
    } else {
        let mut visible = Vec::with_capacity(all.len());
        for item in all {
            if approval_addressable_by_caller(&*sessions, &item.record).await {
                visible.push(item);
            }
        }
        visible
    };

    let caller = crate::gateway::caller_identity::current_session_control_user();
    let (cards, native_available) = caller.as_deref().map(native_cards).unwrap_or_default();
    let mut native = Vec::with_capacity(cards.len());
    for card in cards {
        if native_session_visible(&*sessions, &card.session_key).await {
            native.push(card);
        }
    }
    let native_available = native_available.then_some(true);
    let mut result = json!(PendingListResponse {
        pending,
        native,
        native_available
    });
    if guided::requested(&request)
        && guided::snapshot(&request, &*sessions, &mut result)
            .await
            .is_none()
    {
        return guided::unavailable(request);
    }
    JsonRpcResponse::success(request.id, result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::exec::analysis::CommandAnalysis;
    use crate::exec::decision::ExecApprovalRequest;
    use crate::gateway::caller_identity::{CALLER_ROLE, CALLER_USER};
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
    use tempfile::TempDir;

    fn temp_manager() -> Arc<ExecApprovalManager> {
        Arc::new(ExecApprovalManager::new())
    }

    /// A real `SessionStore` — the approval record's `session_key` is a real,
    /// parseable key in production (`turn.session_key.to_string()`), so the
    /// fixtures use that shape rather than an opaque test string.
    fn sessions() -> (TempDir, Arc<dyn SessionStore>) {
        let tmp = TempDir::new().expect("tempdir");
        let store = Arc::new(
            FileSessionStore::new(FileSessionStoreConfig {
                base_dir: tmp.path().to_path_buf(),
                ..Default::default()
            })
            .expect("file session store"),
        );
        (tmp, store)
    }

    async fn create_session(
        sessions: &Arc<dyn SessionStore>,
        session_key: &str,
        owner: Option<&str>,
    ) {
        let key = SessionKey::from_key_string(session_key).expect("valid session_key fixture");
        let attribution = owner.map(crate::scope::ScopeAttribution::personal);
        crate::scope::with_scope(attribution, sessions.get_or_create(&key))
            .await
            .expect("get_or_create");
    }

    /// Like `create_session`, but a Project (room) scope rather than personal
    /// — the ONE case `visibility::session_visible` is roster-wide rather
    /// than an exact owner match, and so the ONE case the originator gate
    /// (Ruling P13/P15) narrows.
    async fn create_project_session(
        sessions: &Arc<dyn SessionStore>,
        session_key: &str,
        creator: &str,
        project_id: &str,
    ) {
        let key = SessionKey::from_key_string(session_key).expect("valid session_key fixture");
        let attribution = crate::scope::ScopeAttribution {
            owner_user_id: creator.to_string(),
            scope: crate::scope::ScopeId::Project(project_id.to_string()),
        };
        crate::scope::with_scope(Some(attribution), sessions.get_or_create(&key))
            .await
            .expect("get_or_create");
    }

    /// Park an approval on `session_key` and return its id. Goes through the
    /// manager's real `create` + `register_pending` pair, so the entry is the
    /// same shape a tool call parks.
    fn park_approval(manager: &Arc<ExecApprovalManager>, session_key: &str) -> String {
        park_command(manager, session_key, "rm -rf ./build".into())
    }

    fn park_command(
        manager: &Arc<ExecApprovalManager>,
        session_key: &str,
        command: String,
    ) -> String {
        let request = ExecApprovalRequest {
            // The id is the CALLER's to mint (`ExecApprovalRecord::from_request`
            // copies it verbatim, and `register_pending` keys the map on it), so
            // reusing one silently collapses two cards into one entry.
            id: uuid::Uuid::new_v4().to_string(),
            command,
            cwd: None,
            // `not_a_command()` mirrors a tool card (file_ops / browser / MCP)
            // — there is no argv to parse, but `ok: true` so the manager's
            // `debug_assert!` (a card the human can only deny is not worth
            // a delivery slot) is happy. The handlers being tested here are
            // about visibility, not parser correctness.
            analysis: CommandAnalysis::not_a_command(),
            agent_id: "main".to_string(),
            session_key: session_key.to_string(),
            reason: Some("non-idempotent".to_string()),
            originator_user_id: None,
            grant_key: None,
            allowed_decisions: crate::exec::allowed_decisions::session_max(),
        };
        let record = manager.create(&request, 120_000);
        let (id, rx, _timeout) = manager.register_pending(record);
        // The waiting tool call is what holds this receiver; leaking it keeps
        // the entry resolvable for the duration of the test.
        std::mem::forget(rx);
        id
    }

    /// Like `park_approval`, but with an explicit originator — the shape
    /// `OperatorApprovalRequester` now produces (Ruling P13/P15's Link 1)
    /// when a run seeded `TURN_ORIGINATOR`.
    fn park_approval_from(
        manager: &Arc<ExecApprovalManager>,
        session_key: &str,
        originator: &str,
    ) -> String {
        let request = ExecApprovalRequest {
            id: uuid::Uuid::new_v4().to_string(),
            command: "rm -rf ./build".to_string(),
            cwd: None,
            analysis: CommandAnalysis::not_a_command(),
            agent_id: "main".to_string(),
            session_key: session_key.to_string(),
            reason: Some("non-idempotent".to_string()),
            originator_user_id: Some(originator.to_string()),
            grant_key: None,
            allowed_decisions: crate::exec::allowed_decisions::session_max(),
        };
        let record = manager.create(&request, 120_000);
        let (id, rx, _timeout) = manager.register_pending(record);
        std::mem::forget(rx);
        id
    }

    /// Drive a handler as a MEMBER connection — both task-locals, because the
    /// scoping keys on the role and the ownership check keys on the user, and a
    /// fixture that sets only one of them would exercise a principal that
    /// cannot exist on the wire.
    async fn as_member<F, T>(user: &str, fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        CALLER_USER
            .scope(
                Some(user.to_string()),
                CALLER_ROLE.scope(Some("member".to_string()), fut),
            )
            .await
    }

    /// Drive a handler as an OPERATOR connection. Note the user id: an operator
    /// carries `OWNER_USER_ID`, not `None` — which is exactly why the filter
    /// below cannot be written against `visible_owner_filter()`.
    async fn as_operator<F, T>(fut: F) -> T
    where
        F: std::future::Future<Output = T>,
    {
        CALLER_USER
            .scope(
                Some(crate::gateway::security::store::OWNER_USER_ID.to_string()),
                CALLER_ROLE.scope(Some("operator".to_string()), fut),
            )
            .await
    }

    fn resolve_request(id: &str) -> JsonRpcRequest {
        JsonRpcRequest::new(
            "exec.approval.resolve",
            Some(json!({ "id": id, "decision": "allow-once" })),
            Some(json!(1)),
        )
    }

    fn pending_ids(response: &JsonRpcResponse) -> Vec<String> {
        response
            .result
            .as_ref()
            .and_then(|r| r.get("pending"))
            .and_then(|p| p.as_array())
            .expect("pending is an array")
            .iter()
            .map(|item| {
                item["record"]["id"]
                    .as_str()
                    .expect("record carries an id")
                    .to_string()
            })
            .collect()
    }

    #[tokio::test]
    async fn test_handle_approvals_pending() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();

        let request = JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1));
        let response = handle_approvals_pending(request, manager, sess).await;

        assert!(response.is_success());
        let result = response.result.unwrap();
        assert!(result.get("pending").is_some());
    }

    #[tokio::test]
    async fn test_handle_approval_resolve_not_found() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();

        let response =
            handle_approval_resolve(resolve_request("non-existent-id"), manager, sess).await;

        assert!(response.is_error());
    }

    // -- Member scoping: the reason `exec.` is carved out of the admin gate --

    /// The whole point of the carve-out. Before it, a member's own parked call
    /// had no principal allowed to release it and died at the approval timeout.
    #[tokio::test]
    async fn a_member_resolves_the_approval_parked_on_their_own_session() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        let id = park_approval(&manager, "agent:main:main");

        let response = as_member(
            "u-alice",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;

        assert!(
            response.is_success(),
            "a member must be able to release their own parked tool call: {:?}",
            response.error
        );
    }

    async fn resolution_for_command(
        rx: &mut tokio::sync::mpsc::Receiver<crate::security::audit::AuditEntry>,
        command: &str,
    ) -> Option<crate::security::audit::AuditEntry> {
        use crate::security::audit::AuditEventType;

        let expected = format!("discord.command.approval.resolved: allow_once {command}");
        while let Some(row) = rx.recv().await {
            if matches!(row.event_type, AuditEventType::AuthorityChange) && row.detail == expected {
                return Some(row);
            }
        }
        None
    }

    #[tokio::test]
    async fn unrelated_approval_cannot_replace_missing_resolution() {
        use crate::security::audit::{AuditEntry, SecurityAuditLog};

        let (log, mut rx) = SecurityAuditLog::new(1);
        log.log(AuditEntry::authority_change(
            Some("Panel (u-alice)".into()),
            "discord.command.approval.resolved: allow_once other",
        ))
        .await;
        drop(log);
        assert!(resolution_for_command(&mut rx, "missing").await.is_none());
    }

    #[tokio::test]
    #[serial_test::serial(global_audit_log)]
    async fn resolution_audit_ignores_a_spoofed_client_actor() {
        use crate::security::audit::{self, SecurityAuditLog};

        let _serial = audit::AUDIT_TEST_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        struct ResetAudit;
        impl Drop for ResetAudit {
            fn drop(&mut self) {
                audit::clear_global_for_test();
            }
        }
        let (log, mut audit_rx) = SecurityAuditLog::new(audit::TEST_LOG_CAPACITY);
        audit::replace_global_for_test(&log);
        let _reset = ResetAudit;

        // Another resolver can publish to the same process-wide sink first.
        log.log(audit::AuditEntry::authority_change(
            None,
            "discord.command.approval.resolved: allow_once unrelated",
        ))
        .await;
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        let command = format!("echo audit-{}", uuid::Uuid::new_v4());
        let id = park_command(&manager, "agent:main:main", command.clone());
        let request = JsonRpcRequest::new(
            "exec.approval.resolve",
            Some(json!({
                "id": id,
                "decision": "allow-once",
                "resolved_by": "spoofed-admin"
            })),
            Some(json!(1)),
        );
        let response = as_member("u-alice", handle_approval_resolve(request, manager, sess)).await;
        assert!(response.is_success(), "{response:?}");
        let row = tokio::time::timeout(
            std::time::Duration::from_secs(2),
            resolution_for_command(&mut audit_rx, &command),
        )
        .await
        .expect("resolution must reach the audit log")
        .expect("audit receiver closed before the matching resolution");
        assert_eq!(row.actor_user.as_deref(), Some("Panel (u-alice)"));
        assert_ne!(row.actor_user.as_deref(), Some("spoofed-admin"));
    }

    /// Park an operator-tier escalation on `session_key` — the shape
    /// `OperatorApprovalRequester::for_config_tier` registers when
    /// `check_operator_gate` refuses a member's `OPERATOR_TOOLS` call. Note the
    /// record is deliberately parked on the MEMBER's own session, because that
    /// is what production does (the manager needs a real key for the
    /// session-grant cascade); the escalation is marked by `operator_only`.
    fn park_operator_escalation(manager: &Arc<ExecApprovalManager>, session_key: &str) -> String {
        let request = ExecApprovalRequest {
            id: uuid::Uuid::new_v4().to_string(),
            command: "loop_graph node kind=root id=root:aleph".to_string(),
            cwd: None,
            // Same `not_a_command()` rationale as `park_approval` above: a
            // fixture for a tool card, not a shell line, with `ok: true` so
            // `ExecApprovalManager::create` does not trip its `debug_assert!`.
            analysis: CommandAnalysis::not_a_command(),
            agent_id: "main".to_string(),
            session_key: session_key.to_string(),
            reason: Some("config tier".to_string()),
            originator_user_id: None,
            grant_key: None,
            allowed_decisions: crate::exec::allowed_decisions::session_max(),
        };
        let mut record = manager.create(&request, 120_000);
        record.operator_only = true;
        let (id, rx, _timeout) = manager.register_pending(record);
        std::mem::forget(rx);
        id
    }

    /// The gate that is not a gate. `check_operator_gate` does not deny a
    /// member's `OPERATOR_TOOLS` call — it escalates to an operator. If the
    /// escalation is addressed to the member's own session (which is where the
    /// manager must key it), then `exec.approval.resolve` — carved open to
    /// members — hands the decision straight back to the principal the gate
    /// exists to stop, and every `OPERATOR_TOOLS` entry becomes member-reachable
    /// in two clicks. `loop_graph` is the sharpest: a `root:` body is injected
    /// verbatim into every governed session's system prompt, every turn.
    #[tokio::test]
    async fn a_member_cannot_resolve_the_operator_escalation_they_raised() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        let id = park_operator_escalation(&manager, "agent:main:main");

        let response = as_member(
            "u-alice",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;

        assert!(
            !response.is_success(),
            "a member must not be able to answer the operator gate they tripped"
        );
    }

    /// The other leg of the same fact: if the card is enumerable it is
    /// resolvable, because the list is where the id comes from. Pinned
    /// separately because the two methods call the predicate from two places
    /// and a fix applied to one of them looks complete.
    #[tokio::test]
    async fn the_pending_list_hides_the_operator_escalation_from_its_own_raiser() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        let own = park_approval(&manager, "agent:main:main");
        let escalation = park_operator_escalation(&manager, "agent:main:main");

        let response = as_member(
            "u-alice",
            handle_approvals_pending(
                JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
                manager,
                sess,
            ),
        )
        .await;

        let ids = pending_ids(&response);
        assert!(
            ids.contains(&own),
            "a member still sees their own parked tool call: {ids:?}"
        );
        assert!(
            !ids.contains(&escalation),
            "the operator escalation must not appear in its raiser's pending list: {ids:?}"
        );
    }

    /// The operator half — the escalation is useless if the person it is FOR
    /// cannot see it. Guards against "fix" by simply dropping the record.
    #[tokio::test]
    async fn an_operator_still_sees_the_escalation() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        let escalation = park_operator_escalation(&manager, "agent:main:main");

        let response = as_operator(handle_approvals_pending(
            JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
            manager,
            sess,
        ))
        .await;

        assert!(
            pending_ids(&response).contains(&escalation),
            "the operator must receive the card raised for them"
        );
    }

    /// The other half. Answered by the SAME arm as an id that was never issued,
    /// so the id space cannot be probed for other people's parked commands.
    #[tokio::test]
    async fn a_foreign_approval_is_refused_exactly_as_an_unknown_id_is() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main:s1", Some("u-bob")).await;
        let bobs = park_approval(&manager, "agent:main:main:s1");

        let foreign = as_member(
            "u-alice",
            handle_approval_resolve(resolve_request(&bobs), manager.clone(), sess.clone()),
        )
        .await;
        let unknown = as_member(
            "u-alice",
            handle_approval_resolve(
                resolve_request("never-issued"),
                manager.clone(),
                sess.clone(),
            ),
        )
        .await;

        assert!(foreign.is_error(), "alice must not resolve bob's approval");
        let (fe, ue) = (
            foreign.error.expect("refusal carries an error"),
            unknown.error.expect("refusal carries an error"),
        );
        assert_eq!(
            fe.code, ue.code,
            "\"not yours\" and \"not there\" must share one code"
        );
        assert!(
            fe.message.contains(&bobs) && ue.message.contains("never-issued"),
            "both echo only the id the caller supplied"
        );

        // And it really was left parked, not silently consumed.
        assert!(
            manager.get_pending(&bobs).is_some(),
            "a refused resolve must not have touched the entry"
        );
    }

    // -- Originator gate within a room (Ruling P13/P15) --
    //
    // A Project-scoped session is visible to its WHOLE roster (地雷 E) — the
    // one case `session_visible` is too coarse for D3's "route to the
    // speaker" requirement. These pin `originator_narrows_within_room`'s
    // three-way split: narrow when the originator is a real Aleph principal
    // on THIS room's roster, leave every other combination exactly as it was.

    /// Roster: alice (creator), bob, carol. Bob's card is stamped with his
    /// own id as originator (what `OperatorApprovalRequester` now does per
    /// Link 1) — he must still be able to resolve it.
    #[tokio::test]
    async fn project_originator_resolves_their_own_card() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
            ("p-room".to_string(), "u-carol".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        let id = park_approval_from(&manager, "agent:main:main", "u-bob");

        let response = as_member(
            "u-bob",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;

        assert!(
            response.is_success(),
            "the originator must resolve their own card: {:?}",
            response.error
        );
        drop(guard);
    }

    /// Same room, same card — carol is a real room member (plain
    /// `session_visible` would admit her, that is the whole D3 defect) but
    /// is NOT the originator, so she must be refused.
    #[tokio::test]
    async fn project_originator_narrows_out_a_different_room_member() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
            ("p-room".to_string(), "u-carol".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        let id = park_approval_from(&manager, "agent:main:main", "u-bob");

        let response = as_member(
            "u-carol",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;

        assert!(
            !response.is_success(),
            "a different room member must not resolve bob's card"
        );
        drop(guard);
    }

    /// Removing the originator from the room must not hand their card to the
    /// rest of the room. The narrowing used to be decided by whether the
    /// originator was still ON the roster, so removing them flipped the card
    /// from "only the speaker" to "everyone in the room" — the opposite of
    /// what removal means.
    #[tokio::test]
    async fn a_removed_originators_card_does_not_widen_to_the_room() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
            ("p-room".to_string(), "u-carol".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        let id = park_approval_from(&manager, "agent:main:main", "u-bob");

        // The room owner removes bob from the roster.
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-carol".to_string()),
        ]));

        let carol = as_member(
            "u-carol",
            handle_approval_resolve(resolve_request(&id), manager.clone(), sess.clone()),
        )
        .await;
        assert!(
            !carol.is_success(),
            "removing the originator must not widen their card to the room"
        );

        let bob = as_member(
            "u-bob",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;
        assert!(
            !bob.is_success(),
            "a removed member must not keep a live card in the room"
        );
        drop(guard);
    }

    /// Same room, same card — an admin bypasses the narrowing entirely, via
    /// the existing role short-circuit at the top of
    /// `approval_addressable_by_caller` (unchanged, checked first).
    #[tokio::test]
    async fn project_originator_admin_still_resolves_regardless() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        let id = park_approval_from(&manager, "agent:main:main", "u-bob");

        let response =
            as_operator(handle_approval_resolve(resolve_request(&id), manager, sess)).await;

        assert!(
            response.is_success(),
            "an admin must resolve regardless of originator: {:?}",
            response.error
        );
        drop(guard);
    }

    /// The namespace-mismatch case Ruling P15 called out explicitly: a raw
    /// channel-platform id (e.g. a Telegram numeric id — never a Project
    /// roster member) landing in `originator_user_id` on a Project-scoped
    /// session must NOT narrow away a legitimate room member. This is the
    /// case a bare `ScopeId::Project` check (without the roster-resolution
    /// inner discriminator) would get wrong.
    #[tokio::test]
    async fn a_raw_channel_id_originator_on_a_project_session_does_not_refuse_a_room_member() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        // "123456789" is a raw channel-platform sender id (the shape
        // `inbound_router::executor` stamps), not an Aleph `u-*` user id —
        // it is not, and cannot be, on any room's roster.
        let id = park_approval_from(&manager, "agent:main:main", "123456789");

        let response = as_member(
            "u-bob",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;

        assert!(
            response.is_success(),
            "a raw, non-roster originator id must not narrow a room's visibility: {:?}",
            response.error
        );
        drop(guard);
    }

    /// Absent originator, Project scope: unchanged from today — plain
    /// roster-wide `session_visible`. `originator_narrows_within_room`
    /// returns `None` on `record.originator_user_id.as_deref()?` and the
    /// caller falls straight through to the pre-existing check.
    #[tokio::test]
    async fn project_session_without_an_originator_keeps_todays_roster_wide_visibility() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        let id = park_approval(&manager, "agent:main:main"); // originator: None

        let response = as_member(
            "u-bob",
            handle_approval_resolve(resolve_request(&id), manager, sess),
        )
        .await;

        assert!(
            response.is_success(),
            "no originator on a room session must keep today's roster-wide visibility: {:?}",
            response.error
        );
        drop(guard);
    }

    /// The list surface shares the same predicate — carol must not see bob's
    /// originator-gated card in her pending list either, the same asymmetric
    /// shape as the operator-escalation pair above (hidden ⇒ also
    /// unresolvable, not merely the other way round).
    #[tokio::test]
    async fn the_pending_list_hides_a_room_members_originator_gated_card_from_a_different_member() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let guard = crate::projects::roster::TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        crate::projects::roster::publish(crate::projects::roster::RosterSnapshot::from_pairs([
            ("p-room".to_string(), "u-alice".to_string()),
            ("p-room".to_string(), "u-bob".to_string()),
            ("p-room".to_string(), "u-carol".to_string()),
        ]));
        create_project_session(&sess, "agent:main:main", "u-alice", "p-room").await;
        let bobs_card = park_approval_from(&manager, "agent:main:main", "u-bob");

        let bobs_view = as_member(
            "u-bob",
            handle_approvals_pending(
                JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
                manager.clone(),
                sess.clone(),
            ),
        )
        .await;
        let carols_view = as_member(
            "u-carol",
            handle_approvals_pending(
                JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
                manager,
                sess,
            ),
        )
        .await;

        assert!(
            pending_ids(&bobs_view).contains(&bobs_card),
            "bob still sees his own originator-gated card"
        );
        assert!(
            !pending_ids(&carols_view).contains(&bobs_card),
            "carol, a different room member, must not see bob's card"
        );
        drop(guard);
    }

    /// A member's list names only their own sessions' cards. Deliberately
    /// asymmetric with the resolve path: this one drops anything it cannot
    /// resolve, because "I could not work out whose this is" must never mean
    /// "everyone's".
    #[tokio::test]
    async fn the_pending_list_names_only_the_callers_own_approvals() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        create_session(&sess, "agent:main:main:s1", Some("u-bob")).await;
        let alices = park_approval(&manager, "agent:main:main");
        let bobs = park_approval(&manager, "agent:main:main:s1");
        // A card whose session row was never written — unresolvable, so hidden.
        let orphan = park_approval(&manager, "agent:main:main:ghost");

        let response = as_member(
            "u-alice",
            handle_approvals_pending(
                JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
                manager.clone(),
                sess.clone(),
            ),
        )
        .await;

        let ids = pending_ids(&response);
        assert!(
            ids.contains(&alices),
            "alice must see her own card: {ids:?}"
        );
        assert!(!ids.contains(&bobs), "bob's card must not appear: {ids:?}");
        assert!(
            !ids.contains(&orphan),
            "an unresolvable card must be dropped, not shown: {ids:?}"
        );
    }

    /// The operator half, and the reason the short-circuit reads the ROLE.
    ///
    /// An operator connection carries `CALLER_USER = OWNER_USER_ID`, so an
    /// owner-keyed filter (`visible_owner_filter().is_none()` — the shape
    /// `clarification.pending` uses) engages for them and silently drops every
    /// member's card. That is not merely a narrower list: the event plane still
    /// delivers those frames to an admin, and the Panel rebuilds this list on
    /// each one, so the operator would see the card appear and then vanish on
    /// the refetch it triggered. This test fails on that mistake.
    #[tokio::test]
    async fn an_operator_still_sees_a_members_parked_approval() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        create_session(&sess, "agent:main:main", Some("u-alice")).await;
        let alices = park_approval(&manager, "agent:main:main");

        let response = as_operator(handle_approvals_pending(
            JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
            manager.clone(),
            sess.clone(),
        ))
        .await;

        assert!(
            pending_ids(&response).contains(&alices),
            "an operator answering on a member's behalf is the one workflow \
             this family exists for; their view must be what it was before \
             this method was scoped at all"
        );

        // ...and they can actually release it, not just look at it.
        let resolved = as_operator(handle_approval_resolve(
            resolve_request(&alices),
            manager,
            sess,
        ))
        .await;
        assert!(resolved.is_success(), "{:?}", resolved.error);
    }

    /// The zero-change guarantee: an unrestricted caller (internal / cron) —
    /// no role scoped at all — short-circuits before the store and sees the
    /// whole list, which is what this method did before it was scoped.
    #[tokio::test]
    async fn an_unrestricted_caller_still_sees_every_pending_approval() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let alices = park_approval(&manager, "agent:main:main");
        let bobs = park_approval(&manager, "agent:main:main:s1");

        let response = handle_approvals_pending(
            JsonRpcRequest::with_id("exec.approvals.pending", None, json!(1)),
            manager,
            sess,
        )
        .await;

        let ids = pending_ids(&response);
        assert_eq!(
            ids.len(),
            2,
            "two distinct cards were parked; a shorter list means they \
             collapsed rather than passed the filter: {ids:?}"
        );
        assert!(
            ids.contains(&alices) && ids.contains(&bobs),
            "no CALLER_USER scope means unrestricted — and note neither \
             session row exists here, so this also pins that the short-circuit \
             happens BEFORE the store lookup: {ids:?}"
        );
    }

    #[tokio::test]
    async fn register_handlers_registers_all_methods() {
        let manager = temp_manager();
        let (_tmp, sess) = sessions();
        let mut registry = HandlerRegistry::empty();
        register_handlers(&mut registry, manager, sess);
        for m in ["exec.approval.resolve", "exec.approvals.pending"] {
            assert!(registry.has_method(m), "method {m} not registered");
        }
    }
}
