//! Shared ordinary JSON-RPC execution; transport control stays with the adapter.

use aleph_protocol::desktop_capability::{
    ACT as DESKTOP_ACT_METHOD, BATCH as DESKTOP_BATCH_METHOD,
};
use aleph_protocol::memory_graph::{
    GraphMutateNoteParams, PartialNoteMutation, GRAPH_MUTATE_NOTE_METHOD,
};
use aleph_protocol::panel_voice::{is_capture_control, VOICE_TURN_CANCEL_METHOD};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{net::IpAddr, sync::Arc, time::Duration};
use tracing::{debug, warn};

use super::dispatch::{self, CallerSnapshot, DispatchPeer};
use crate::gateway::handlers::graph::note_mutation_partition_allowed;
use crate::gateway::idempotency::{AcquireResult, IdempotencyGuard, IdempotencySlot};
use crate::gateway::lane::{ChannelClass, Lane, LaneManager};
use crate::gateway::middleware::MiddlewareChain;
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, IDEMPOTENCY_KEY_REQUIRED, INTERNAL_ERROR, INVALID_PARAMS,
    RATE_LIMITED, RESOURCE_NOT_FOUND,
};
use crate::gateway::rate_limiter::{scope_for_method, RateLimitError, RateLimitKey, RateLimiter};

mod directory;

pub(super) struct RpcPlan {
    lane: Lane,
    pub(super) key: Option<String>,
    note_mutation: Option<NoteMutationReplay>,
    payload_fingerprint: Option<[u8; 32]>,
    chat_recovery: bool,
    selection_source: Option<aleph_protocol::workbench::selection::Selection>,
}

struct NoteMutationReplay {
    partition: String,
    fingerprint: [u8; 32],
}

impl RpcPlan {
    pub(super) fn without_cache(mut self) -> Self {
        self.key = None;
        self
    }
}

#[derive(Clone)]
pub(super) struct RpcExecutor {
    pub(super) middleware: MiddlewareChain,
    pub(super) lanes: Arc<LaneManager>,
    pub(super) idempotency: Arc<IdempotencyGuard>,
    pub(super) class: ChannelClass,
}

pub(super) fn check_origin_rate(
    limiter: &RateLimiter,
    origin: Option<IpAddr>,
    req: &JsonRpcRequest,
) -> Result<(), Box<JsonRpcResponse>> {
    let Some(origin) = origin else {
        return Ok(());
    };
    let key = RateLimitKey::new(&origin.to_string(), scope_for_method(&req.method));
    limiter.check_and_record(&key).map_err(|error| {
        Box::new(match error {
            RateLimitError::Exceeded { retry_after_ms, .. } => JsonRpcResponse::error_with_data(
                req.id.clone(),
                RATE_LIMITED,
                "Rate limit exceeded",
                serde_json::json!({"retry_after_ms": retry_after_ms}),
            ),
            RateLimitError::LockedOut {
                lockout_remaining_ms,
                ..
            } => JsonRpcResponse::error_with_data(
                req.id.clone(),
                RATE_LIMITED,
                "Rate limit lockout",
                serde_json::json!({"lockout_remaining_ms": lockout_remaining_ms}),
            ),
        })
    })
}

pub(super) fn prepare(
    req: &JsonRpcRequest,
    caller: &CallerSnapshot,
    require_key: bool,
) -> Result<RpcPlan, Box<JsonRpcResponse>> {
    const SEP: char = '\u{1f}';
    let is_note_mutation = req.method == GRAPH_MUTATE_NOTE_METHOD;
    let is_roster_creation = req.method == "teams.create_from_roster";
    let is_queue_mutation = matches!(
        req.method.as_str(),
        "chat.queue.withdraw" | "chat.queue.recovery.ack"
    );
    let chat = req.params.as_ref().filter(|_| req.method == "chat.send");
    let catalog = chat.is_some_and(|p| p.get("catalog_submission").is_some());
    let structured_message = chat
        .and_then(|p| p.get("message"))
        .filter(|message| !message.is_string());
    let requires_stable_key = is_note_mutation
        || is_roster_creation
        || is_queue_mutation
        || catalog
        || structured_message.is_some();
    // Core receipts, review pages and app queries require fresh ownership and snapshot checks on every replay.
    let uses_core_receipt = matches!(
        req.method.as_str(),
        DESKTOP_ACT_METHOD
            | DESKTOP_BATCH_METHOD
            | "workflow.confirm"
            | "workflow.control"
            | "swarm.confirm"
            | "swarm.control"
            | "research.update"
            | "worktrees.archive"
            | "worktrees.changes"
            | "worktrees.diff"
            | "worktrees.merge"
            | "worktrees.preview.list"
            | "worktrees.preview.start"
            | "worktrees.preview.stop"
            | "worktrees.preview.viewer"
            | "worktrees.create"
            | "worktrees.reconcile"
            | "worktrees.refresh"
            | "worktrees.rename"
            | "worktrees.remove"
            | "worktrees.restore"
            | "worktrees.reviews"
            | "worktrees.sessions.create"
            | "worktrees.settings.set"
            | "workbench.apply"
            | "workbench.create"
            | "workbench.import"
            | "workbench.export"
            | "workbench.trade"
            | "workbench.application"
            | "pr.delegation.manage"
            | "chat.switch_agent"
    );
    let raw_key = req
        .params
        .as_ref()
        .and_then(|params| params.get("idempotency_key"))
        .and_then(serde_json::Value::as_str)
        .filter(|key| !uses_core_receipt && (!requires_stable_key || !key.trim().is_empty()));
    // Prevent a raw key from forging another principal/method's slot.
    if raw_key.is_some_and(|key| key.contains(SEP)) {
        return Err(Box::new(JsonRpcResponse::error(
            req.id.clone(),
            INVALID_PARAMS,
            "idempotency_key contains a reserved separator character",
        )));
    }
    let key = raw_key.map(|key| {
        let principal = dispatch::idempotency_principal(&req.method, caller);
        let namespaced = format!("{principal}{SEP}{}{SEP}{key}", req.method);
        debug_assert_eq!(namespaced.matches(SEP).count(), 2);
        namespaced
    });
    let lane = Lane::for_method(&req.method);
    let needs_gateway_key = lane.needs_idempotency() && !uses_core_receipt;
    if (requires_stable_key || require_key && needs_gateway_key) && key.is_none() {
        warn!(method = %req.method, %lane, "Rejecting mutating RPC without a required idempotency_key");
        return Err(Box::new(JsonRpcResponse::error_with_data(
            req.id.clone(),
            IDEMPOTENCY_KEY_REQUIRED,
            "idempotency_key required for mutating RPCs",
            serde_json::json!({
                "method": req.method,
                "lane": lane.to_string(),
                "hint": "include a stable per-attempt idempotency_key (UUID v4) in params",
            }),
        )));
    }
    let note_mutation = if is_note_mutation {
        let invalid = || {
            Box::new(JsonRpcResponse::error(
                req.id.clone(),
                INVALID_PARAMS,
                "Invalid note mutation",
            ))
        };
        let params = req.params.as_ref().ok_or_else(invalid)?;
        let parsed = GraphMutateNoteParams::deserialize(params).map_err(|_| invalid())?;
        let canonical = serde_json::to_vec(&(&parsed.address, &parsed.revision, &parsed.action))
            .map_err(|_| invalid())?;
        Some(NoteMutationReplay {
            partition: parsed.address.agent_id,
            fingerprint: Sha256::digest(canonical).into(),
        })
    } else {
        None
    };
    // Unwrap only for hashing. Older gateways must still reject the wire message as a new turn.
    let mut selection_source = None;
    let original = if let (Some(params), Some(message)) = (chat, structured_message) {
        let invalid = || {
            Box::new(JsonRpcResponse::error(
                req.id.clone(),
                INVALID_PARAMS,
                "Invalid structured chat message",
            ))
        };
        let fields = message.as_object().ok_or_else(invalid)?;
        let recovery = if catalog {
            Some(
                fields
                    .get("catalog_recovery")
                    .filter(|value| value.is_string())
                    .ok_or_else(invalid)?,
            )
        } else {
            let recovery = fields.get("workspace_feedback_recovery");
            let feedback = aleph_protocol::workbench::selection::WorkspaceFeedback::deserialize(
                recovery.unwrap_or(message),
            )
            .map_err(|_| invalid())?;
            if matches!(feedback.selection.version, 3 | 4) {
                selection_source = Some(feedback.selection);
            }
            recovery
        };
        if recovery.is_some() && fields.len() != 1 {
            return Err(invalid());
        }
        recovery.map(|body| {
            let mut payload = params.clone();
            payload["message"] = body.clone();
            payload
        })
    } else {
        None
    };
    // Plain text shares the same key namespace with feedback and catalog submissions.
    let payload_fingerprint =
        if is_roster_creation || (key.is_some() && (chat.is_some() || directory::handles(req))) {
            let payload =
                serde_json::to_vec(&original.as_ref().or(req.params.as_ref())).map_err(|_| {
                    Box::new(JsonRpcResponse::error(
                        req.id.clone(),
                        INVALID_PARAMS,
                        "Invalid mutation request",
                    ))
                })?;
            Some(Sha256::digest(payload).into())
        } else {
            None
        };
    Ok(RpcPlan {
        lane,
        // Queue mutations replay inside Core after the live ownership check.
        key: if is_queue_mutation { None } else { key },
        note_mutation,
        payload_fingerprint,
        chat_recovery: original.is_some(),
        selection_source,
    })
}

impl RpcExecutor {
    async fn dispatch(
        &self,
        text: &str,
        req: &JsonRpcRequest,
        peer: &DispatchPeer,
        start: &CallerSnapshot,
    ) -> String {
        // Only bound v1 transports schedule this control separately. It
        // still runs the same live authority and middleware checks.
        if (req.method == VOICE_TURN_CANCEL_METHOD && peer.is_voice_bound())
            || (is_capture_control(&req.method) && peer.is_desktop_voice_bound())
        {
            return dispatch::dispatch_for_peer(text, &self.middleware, peer, req, start, None)
                .await;
        }
        match self.lanes.acquire(&req.method, self.class).await {
            // Identity is read again after the permit, not inferred from the request.
            Ok(permit) => {
                dispatch::dispatch_for_peer(text, &self.middleware, peer, req, start, Some(permit))
                    .await
            }
            Err(_) => serde_json::to_string(&JsonRpcResponse::error(
                req.id.clone(),
                INTERNAL_ERROR,
                "Service congested, try again later",
            ))
            .unwrap_or_default(),
        }
    }

    async fn execute_rotation(
        &self,
        text: &str,
        req: &JsonRpcRequest,
        peer: &DispatchPeer,
        start: &CallerSnapshot,
        slot: Option<IdempotencySlot>,
    ) -> String {
        let executor = self.clone();
        let (text, request, peer, start) =
            (text.to_owned(), req.clone(), peer.clone(), start.clone());
        // Rotation can close the socket that requested it. Keep its completion
        // and replay slot in the same task so a disconnect cannot release the key early.
        let task = tokio::spawn(async move {
            let response = executor.dispatch(&text, &request, &peer, &start).await;
            if let Some(slot) = slot {
                if let Ok(parsed) = serde_json::from_str::<JsonRpcResponse>(&response) {
                    if parsed.is_success() {
                        if let Some(result) = parsed.result {
                            slot.complete(result);
                        }
                    }
                }
            }
            response
        });
        match task.await {
            Ok(response) => response,
            Err(error) => serde_json::to_string(&JsonRpcResponse::error(
                req.id.clone(),
                INTERNAL_ERROR,
                format!("Gateway token rotation task failed: {error}"),
            ))
            .unwrap_or_default(),
        }
    }

    pub(super) async fn execute(
        &self,
        text: &str,
        req: &JsonRpcRequest,
        plan: RpcPlan,
        peer: &DispatchPeer,
        start: &CallerSnapshot,
    ) -> String {
        // Replays bypass the handler, so check the receiving connection before joining a slot.
        if let Some(selection) = &plan.selection_source {
            if !peer
                .admits_selection_source(start, &self.middleware, selection)
                .await
            {
                return dispatch::viewer_denied_response(req.id.clone());
            }
        }
        let rotation = req.method == "gateway.token.rotate";
        // Selection re-applies a process-local assignment even if the same key
        // was used before an intervening switch.
        let Some(key) = plan.key.filter(|_| {
            plan.lane.needs_idempotency()
                && req.method != aleph_protocol::panel::PANEL_PROJECT_SELECT_METHOD
        }) else {
            return if rotation {
                self.execute_rotation(text, req, peer, start, None).await
            } else {
                self.dispatch(text, req, peer, start).await
            };
        };
        if plan.payload_fingerprint.is_some()
            && dispatch::revalidate_peer(peer, &req.method, start)
                .await
                .is_none()
        {
            return dispatch::viewer_denied_response(req.id.clone());
        }
        let fingerprint = plan
            .note_mutation
            .as_ref()
            .map(|operation| operation.fingerprint)
            .or(plan.payload_fingerprint);
        let acquisition = match (plan.chat_recovery, fingerprint) {
            (true, fingerprint) => {
                let Some(receipt) =
                    fingerprint.and_then(|fp| self.idempotency.recover_payload(&key, fp))
                else {
                    return serde_json::to_string(&JsonRpcResponse::error(req.id.clone(), INVALID_PARAMS,
                        "Original chat receipt unavailable. Check conversation history before submitting again."))
                        .unwrap_or_default();
                };
                receipt
            }
            (false, Some(fingerprint)) => {
                self.idempotency.try_acquire_for_payload(&key, fingerprint)
            }
            (false, None) => self.idempotency.try_acquire(&key),
        };
        let value = match acquisition {
            AcquireResult::PayloadMismatch => {
                return serde_json::to_string(&JsonRpcResponse::error(
                    req.id.clone(),
                    INVALID_PARAMS,
                    "idempotency_key already belongs to a different request",
                ))
                .unwrap_or_default();
            }
            AcquireResult::Proceed(slot) if rotation => {
                return self
                    .execute_rotation(text, req, peer, start, Some(slot))
                    .await;
            }
            AcquireResult::Proceed(slot) => {
                let response = self.dispatch(text, req, peer, start).await;
                if let Ok(mut parsed) = serde_json::from_str::<JsonRpcResponse>(&response) {
                    if directory::handles(req) {
                        if let Some(receipt) = directory::receipt(&parsed) {
                            slot.complete(receipt);
                        }
                    } else if let Some(operation) = &plan.note_mutation {
                        let applied_partial = parsed
                            .error
                            .as_ref()
                            .filter(|error| error.code == INTERNAL_ERROR)
                            .and_then(|error| error.data.as_ref())
                            .and_then(|data| PartialNoteMutation::deserialize(data).ok())
                            .is_some_and(|partial| {
                                partial.reconciliation_required
                                    && partial.address.agent_id == operation.partition
                            });
                        if parsed.is_success() || applied_partial {
                            // A partial note mutation has already changed the file.
                            // Preserve its structured outcome for same-key retries.
                            parsed.id = None;
                            if let Ok(receipt) = serde_json::to_value(parsed) {
                                slot.complete(receipt);
                            }
                        }
                    } else if parsed.is_success() {
                        if let Some(result) = parsed.result {
                            slot.complete(result);
                        }
                    }
                }
                return response;
            }
            AcquireResult::Cached(value) => {
                debug!(method = %req.method, "Idempotency hit");
                value
            }
            AcquireResult::Waiting(mut receiver) => {
                debug!(method = %req.method, "Awaiting in-flight duplicate");
                match tokio::time::timeout(Duration::from_secs(30), async {
                    let _ = receiver.changed().await;
                    receiver.borrow().clone()
                })
                .await
                {
                    Ok(Some(value)) => value,
                    _ => {
                        return serde_json::to_string(&JsonRpcResponse::error(
                            req.id.clone(),
                            INTERNAL_ERROR,
                            "Request timed out waiting for in-flight duplicate",
                        ))
                        .unwrap_or_default();
                    }
                }
            }
        };
        // Both cache hits and joined results bypass middleware; the live gate
        // must succeed after obtaining either result, before returning it.
        let Some(live) = dispatch::revalidate_peer(peer, &req.method, start).await else {
            return dispatch::viewer_denied_response(req.id.clone());
        };
        if plan.note_mutation.as_ref().is_some_and(|operation| {
            !note_mutation_partition_allowed(&operation.partition, live.user.as_deref())
        }) {
            return serde_json::to_string(&JsonRpcResponse::error(
                req.id.clone(),
                RESOURCE_NOT_FOUND,
                "Note not found",
            ))
            .unwrap_or_default();
        }
        if directory::handles(req) {
            let inspect = directory::inspect(req);
            let text = serde_json::to_string(&inspect).unwrap_or_default();
            let current = self.dispatch(&text, &inspect, peer, start).await;
            return directory::project(req, value, current);
        }
        if plan.note_mutation.is_none() {
            return serde_json::to_string(&JsonRpcResponse::success(req.id.clone(), value))
                .unwrap_or_default();
        }
        match serde_json::from_value::<JsonRpcResponse>(value) {
            Ok(mut receipt) => {
                receipt.id = req.id.clone();
                serde_json::to_string(&receipt).unwrap_or_default()
            }
            Err(_) => serde_json::to_string(&JsonRpcResponse::error(
                req.id.clone(),
                INTERNAL_ERROR,
                "Invalid mutation receipt",
            ))
            .unwrap_or_default(),
        }
    }
}

#[cfg(test)]
#[test]
fn workbench_writes_skip_transport_response_caching_and_application_reads_stay_fresh() {
    let caller = crate::gateway::server::connection::dispatch::CallerSnapshot {
        role: Some("member".into()),
        user: Some("alice".into()),
        verified_user: Some("alice".into()),
        device_id: Some("device".into()),
        remote_workspace: Default::default(),
    };
    for method in [
        "workbench.application",
        "workbench.create",
        "workbench.apply",
        "workbench.import",
        "workbench.export",
        "workbench.trade",
    ] {
        for params in [
            serde_json::json!({}),
            serde_json::json!({"idempotency_key":"old"}),
        ] {
            let req = crate::gateway::protocol::JsonRpcRequest::with_id(
                method,
                Some(params),
                serde_json::json!(1),
            );
            let plan = prepare(&req, &caller, true).unwrap();
            assert!(plan.key.is_none());
            assert_eq!(
                plan.lane,
                if method == "workbench.application" {
                    Lane::Query
                } else {
                    Lane::Mutate
                }
            );
        }
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
#[path = "rpc/skills_tests.rs"]
mod skills_tests;
