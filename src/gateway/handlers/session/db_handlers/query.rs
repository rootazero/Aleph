//! Query handlers for session database operations.

use crate::sync_primitives::Arc;
use serde_json::{json, Value};

use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::resume_coordinator::recovery_view;
use crate::gateway::router::SessionKey;
use crate::gateway::session_store::types::{MessageRecord, SessionFilter};
use crate::gateway::session_store::SessionStore;
use crate::gateway::visibility;

use super::types::HistoryMessage;
use crate::session::store::MarkerSlice;
use aleph_protocol::SessionListRow;

/// A session's `derived_title` is computed from the first user message's raw
/// content. Sessions seeded before the raw-input persistence fix leaked the
/// ephemeral per-turn `<system-reminder>` working-directory block into that
/// content, so their stored title is a truncated reminder fragment rather than
/// the user's text. Treat such a leaked title as absent so a real title is
/// shown instead.
fn clean_derived_title(title: Option<String>) -> Option<String> {
    title.filter(|t| !t.trim_start().starts_with("<system-reminder>"))
}

/// Resolve a session's sidebar title. The LLM-generated `topic` (auto-named on
/// the first turn, stored top-level or under `identity_meta.custom.topic`) is
/// authoritative; the first-message-derived title is only a fallback — shown as
/// an instant placeholder until the async topic lands, or when topic generation
/// produced nothing. A leaked `<system-reminder>` derived title is scrubbed so
/// it never surfaces even as the fallback.
fn resolve_display_title(
    topic: Option<String>,
    identity_topic: Option<String>,
    derived_title: Option<String>,
) -> Option<String> {
    topic
        .or(identity_topic)
        .or_else(|| clean_derived_title(derived_title))
}

fn visible_markers<'a>(
    rows: Vec<(SessionKey, MarkerSlice)>,
    keys: impl Iterator<Item = &'a str>,
) -> std::collections::HashMap<String, MarkerSlice> {
    let visible: std::collections::HashSet<_> = keys.collect();
    rows.into_iter()
        .map(|(session, slice)| (session.to_key_string(), slice))
        .filter(|(key, _)| visible.contains(key.as_str()))
        .collect()
}

#[test]
fn activity_queries_receipts_only_for_returned_rows() {
    let rows = (0..1024)
        .map(|i| (SessionKey::main(&format!("owner-{i}")), Ok(vec![])))
        .collect();
    let key = SessionKey::main("owner-15").to_key_string();
    let markers = visible_markers(rows, std::iter::once(key.as_str()));
    assert_eq!(markers.len(), 1);
    assert!(markers.contains_key(&key));
}

/// Handle sessions.list RPC request with database backend
pub async fn handle_list_db(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    list(request, manager, None).await
}

pub async fn handle_list_with_activity(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
    sources: Arc<super::ActivitySources>,
) -> JsonRpcResponse {
    list(request, manager, Some(&sources)).await
}

async fn list(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
    sources: Option<&super::ActivitySources>,
) -> JsonRpcResponse {
    let agent_id = request
        .params
        .as_ref()
        .and_then(|p| p.get("agent_id"))
        .and_then(|v| v.as_str());

    let owned_only = request
        .params
        .as_ref()
        .and_then(|params| params.get("owned_only"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let owner = if owned_only {
        let Some(owner) = crate::gateway::caller_identity::current_session_control_user() else {
            return JsonRpcResponse::success(request.id, json!({ "sessions": [], "count": 0 }));
        };
        Some(owner)
    } else {
        None
    };
    let filter = SessionFilter {
        agent_id: agent_id.map(|s| s.to_string()),
        owner_visible_to: visibility::visible_owner_filter(),
        ..Default::default()
    };
    match manager.list_sessions(filter).await {
        Ok(mut sessions) => {
            sessions.retain(|m| {
                owner
                    .as_ref()
                    .is_none_or(|id| m.owner_user_id.as_ref() == Some(id))
                    && m.session_type != "task"
                    && m.session_type != "ephemeral"
                    && (m.session_type != "subagent" || m.parent_session_key.is_none())
            });
            // One indexed cross-session query for the whole page, not one per row.
            //
            // `None` — no event store published, or the read failed — leaves every
            // row's `last_run` at `None`, which reads as "we did not find out". The
            // arm that must never exist is one that renders a session as clean because
            // nobody asked: the interrupted rows are exactly the ones this column is
            // for (criterion #8). Per session the value is a `MarkerSlice`: `Err` is
            // a marker row this build could not decode, kept as `Err` all the way to
            // the renderer so it lists as `log_inconsistent`, never as `never_ran`.
            let run_markers: Option<std::collections::HashMap<String, MarkerSlice>> =
                match crate::session::store::global_session_event_store() {
                    Some(events) => match events.load_run_markers().await {
                        Ok(rows) => Some(visible_markers(
                            rows,
                            sessions.iter().map(|m| m.key.as_str()),
                        )),
                        Err(e) => {
                            tracing::warn!(error = %e, "sessions.list could not read run markers");
                            None
                        }
                    },
                    None => None,
                };
            let activity =
                super::activity::Activity::snapshot(sources, &sessions, run_markers.as_ref()).await;
            let mut recovery = std::collections::HashMap::new();
            for row in &sessions {
                if let Some(view) = recovery_view(row).await {
                    recovery.insert(row.key.clone(), view);
                }
            }
            let infos: Vec<SessionListRow> = sessions
                .into_iter()
                .map(|m| {
                    let identity_topic = m.identity_meta.as_ref().and_then(|im| {
                        im.custom
                            .get("topic")
                            .and_then(|v| v.as_str())
                            .map(String::from)
                    });
                    let topic = resolve_display_title(
                        m.topic.clone(),
                        identity_topic,
                        m.derived_title.clone(),
                    );
                    let status = m.status.clone().or_else(|| {
                        m.identity_meta.as_ref().and_then(|im| {
                            im.custom
                                .get("status")
                                .and_then(|v| v.as_str())
                                .map(String::from)
                        })
                    });
                    // Derive origin channel before the struct literal moves m's fields.
                    let channel = m.origin_channel();
                    let updated_at = m.last_active_at;
                    // Every per-session knob, decoded by the one function
                    // `chat.history` also uses. These used to be three inline
                    // `im.custom.get(...)` reads here and zero anywhere else,
                    // which is how `think_level` — persisted since the day it
                    // was added — reached no client surface at all: the shape is
                    // trivial, so it got copied per knob instead of shared, and
                    // the copy nobody wrote is invisible.
                    let snapshot = crate::gateway::session_snapshot::list_snapshot(&m);
                    let project_root = snapshot.project_root;
                    let exec_tier = snapshot.exec_tier;
                    let mode = snapshot.mode;
                    let think_level = snapshot.think_level;
                    let memory_mode = snapshot.memory_mode;
                    let model_pin = snapshot.model_pin;

                    // A session absent from the marker map has no run markers
                    // at all — `never_ran`, which is a different answer from
                    // "its last run finished". A session PRESENT with an `Err`
                    // slice is handed over as `Err`: a row this build could
                    // not decode is not "no markers". Derived through the same
                    // reducer the attach face uses, so the two faces cannot
                    // disagree about the word.
                    let last_run = run_markers.as_ref().map(|by_session| {
                        crate::gateway::session_snapshot::last_run_from_markers(
                            by_session
                                .get(&m.key)
                                .map_or(Ok(&[][..]), |slice| slice.as_deref()),
                        )
                    });

                    let (topic, status, label) = if crate::research::is_private_session(&m.key) {
                        (
                            Some(crate::session::projection::PRIVATE_RESEARCH_PLACEHOLDER.into()),
                            None,
                            None,
                        )
                    } else {
                        (topic, status, m.label)
                    };
                    SessionListRow {
                        recovery: recovery.remove(&m.key),
                        activity: activity.for_row(&m.key),
                        key: m.key,
                        agent_id: m.agent_id,
                        session_type: m.session_type,
                        message_count: m.message_count as u32,
                        created_at: chrono::DateTime::from_timestamp(m.created_at, 0)
                            .map(|dt| dt.to_rfc3339())
                            .unwrap_or_default(),
                        last_active_at: chrono::DateTime::from_timestamp(m.last_active_at, 0)
                            .map(|dt| dt.to_rfc3339())
                            .unwrap_or_default(),
                        topic,
                        status,
                        state: m.state.map(|s| s.to_string()),
                        label,
                        input_tokens: m.input_tokens as u64,
                        output_tokens: m.output_tokens as u64,
                        model: m.model,
                        model_provider: m.model_provider,
                        parent_session_key: m.parent_session_key,
                        compaction_count: m.compaction_count as u64,
                        channel,
                        updated_at,
                        project_root,
                        exec_tier,
                        mode,
                        think_level,
                        memory_mode,
                        model_pin,
                        last_run,
                    }
                })
                .collect();
            let count = infos.len();
            JsonRpcResponse::success(
                request.id,
                json!({
                    "sessions": infos,
                    "count": count,
                }),
            )
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to list sessions: {e}"),
        ),
    }
}

/// Handle sessions.history RPC request with database backend
pub async fn handle_history_db(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let params = match &request.params {
        Some(Value::Object(map)) => map,
        _ => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params object");
        }
    };

    let session_key_str = match params.get("session_key").and_then(|v| v.as_str()) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing session_key");
        }
    };

    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map(|n| n as usize);

    // Parse session key from string
    let session_key = match SessionKey::from_key_string(session_key_str) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Invalid session_key format",
            );
        }
    };

    let meta = match manager.get_metadata(&session_key).await {
        Ok(Some(m)) => m,
        Ok(None) => return visibility::not_found_response(request.id),
        Err(_) => return visibility::not_found_response(request.id), // fail closed (GC 3)
    };
    if !visibility::session_visible(&meta) {
        return visibility::not_found_response(request.id); // same error as missing (GC 4)
    }

    #[cfg(unix)]
    if let Some(owner) = crate::gateway::caller_identity::current_local_desktop_owner() {
        if meta.owner_user_id.as_ref() == Some(&owner)
            && meta.scope_id.as_deref() == Some(format!("personal:{owner}").as_str())
        {
            // The original projector remains the sole writer. Never substitute
            // replica content for the result of the authorized history read.
            if let Some(projector) = crate::gateway::session_projector::global_message_projector() {
                if Arc::ptr_eq(&manager, &projector.projection_store()) {
                    let repair = projector.request_repair(&session_key).await;
                    if repair.errored {
                        tracing::warn!("local history repair deferred");
                    }
                    let Ok(Some(current)) = manager.get_metadata(&session_key).await else {
                        return visibility::not_found_response(request.id);
                    };
                    if !visibility::session_visible(&current)
                        || current.owner_user_id != meta.owner_user_id
                        || current.scope_id != meta.scope_id
                    {
                        return visibility::not_found_response(request.id);
                    }
                }
            }
        }
    }
    match manager.get_history(&session_key, limit).await {
        Ok(messages) => {
            let history: Vec<HistoryMessage> = MessageRecord::for_transfer(
                messages,
                crate::research::is_private_session(&session_key.to_key_string()),
            )
            .into_iter()
            .map(|m| HistoryMessage {
                // Timestamp reads the whole record before its fields move.
                timestamp: m.rfc3339(),
                content: crate::session::projection::redact_projected_tool_request(
                    &m.role,
                    m.tool_name.as_deref(),
                    m.content,
                ),
                role: m.role,
                metadata: m.metadata,
            })
            .collect();
            let count = history.len();
            let mut result =
                json!({"session_key":session_key_str,"messages":history,"count":count});
            if let Some(view) = recovery_view(&meta).await {
                result["recovery"] = json!(view);
            }
            JsonRpcResponse::success(request.id, result)
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to get history: {e}"),
        ),
    }
}

/// USD cost for a session's token usage, and how much to trust it.
///
/// `accumulated_usd` — `SessionMetadata::estimated_cost_usd` — is authoritative
/// and is returned as-is when present: the projector adds each run's own priced
/// figure, computed from the **full** `TokenBreakdown` at the model that run
/// actually used. Recomputing from the session row instead throws all of that
/// away, because the row keeps only `input_tokens` / `output_tokens`: cached
/// prompt bytes (~0.1x) and cache writes (1.25x) get re-priced as ordinary
/// input, and a multi-model session collapses onto whichever model happened to
/// be stamped last.
///
/// The recompute survives only as a fallback for rows that predate the
/// accumulation (or a run that could not be priced), and it says so — a
/// cache-blind derivation must never come back labelled `"complete"`, because
/// that is exactly the word clients render without a `≈`.
///
/// Pure over its inputs so it stays unit-testable without a SessionStore, and
/// so all pricing lives in core (R4 — the shells own no price table).
fn session_usage_cost(
    accumulated_usd: f64,
    coverage: Option<&aleph_protocol::team_usage::UsageCostTotal>,
    provider: Option<&str>,
    model: Option<&str>,
    input_tokens: u64,
    output_tokens: u64,
) -> (Option<f64>, &'static str) {
    if let Some(coverage) = coverage {
        let amount = (accumulated_usd > 0.0 || coverage.usd.is_some()).then_some(accumulated_usd);
        let status = match amount {
            None => "unknown",
            Some(_) if coverage.partial_calls > 0 || coverage.unpriced_calls > 0 => {
                "partial_missing_price"
            }
            Some(_) => "complete",
        };
        return (amount, status);
    }
    if accumulated_usd > 0.0 {
        return (Some(accumulated_usd), "complete");
    }
    let (Some(provider), Some(model)) = (provider, model) else {
        return (None, "unknown");
    };
    let breakdown = crate::orchestrator::dispatch::TokenBreakdown {
        input: u32::try_from(input_tokens).unwrap_or(u32::MAX),
        output: u32::try_from(output_tokens).unwrap_or(u32::MAX),
        ..Default::default()
    };
    let est = crate::pricing::estimate(provider, model, &breakdown);
    match est.status {
        crate::pricing::CostStatus::Unknown => (None, "unknown"),
        // Priced, but from a breakdown with no cache split — an estimate, and
        // labelled as one so no client renders it as the exact figure.
        crate::pricing::CostStatus::Complete => (Some(est.usd), CACHE_BLIND_ESTIMATE),
        crate::pricing::CostStatus::PartialMissingPrice => (Some(est.usd), "partial_missing_price"),
    }
}

/// `cost_status` for a figure derived from `input`/`output` alone. Any status
/// other than `"complete"` is rendered as an approximation by clients, which is
/// the whole point — see [`session_usage_cost`].
const CACHE_BLIND_ESTIMATE: &str = "estimated_no_cache_split";

/// Handle session.usage RPC request with database backend
pub async fn handle_usage_db(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let session_key_str = match request
        .params
        .as_ref()
        .and_then(|p| p.get("session_key"))
        .and_then(|v| v.as_str())
    {
        Some(k) => k.to_string(),
        None => return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing session_key"),
    };

    let session_key = match SessionKey::from_key_string(&session_key_str) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Invalid session_key format",
            );
        }
    };

    // Fetch metadata directly by key rather than scanning every session
    // (the old implementation called `list_sessions(SessionFilter::default())`
    // and linear-searched) — this is also the enforcement point: a session
    // that exists but belongs to someone else must read exactly like one
    // that doesn't exist (GC 4).
    let session_meta = match manager.get_metadata(&session_key).await {
        Ok(Some(m)) => m,
        Ok(None) => return visibility::not_found_response(request.id),
        Err(_) => return visibility::not_found_response(request.id), // fail closed (GC 3)
    };
    if !visibility::session_visible(&session_meta) {
        return visibility::not_found_response(request.id); // same error as missing (GC 4)
    }

    let input_tokens = session_meta.input_tokens as u64;
    let output_tokens = session_meta.output_tokens as u64;
    let total = session_meta.total_tokens as u64;
    let message_count = session_meta.message_count as u64;
    let created_at =
        chrono::DateTime::from_timestamp(session_meta.created_at, 0).map(|dt| dt.to_rfc3339());
    let last_active_at =
        chrono::DateTime::from_timestamp(session_meta.last_active_at, 0).map(|dt| dt.to_rfc3339());

    let (cost_usd, cost_status) = session_usage_cost(
        session_meta.estimated_cost_usd,
        session_meta.usage_cost_coverage.as_ref(),
        session_meta.model_provider.as_deref(),
        session_meta.model.as_deref(),
        input_tokens,
        output_tokens,
    );

    JsonRpcResponse::success(
        request.id,
        json!({
            "session_key": session_key_str,
            "tokens": total,
            "input_tokens": input_tokens,
            "output_tokens": output_tokens,
            "messages": message_count,
            "created_at": created_at,
            "last_active_at": last_active_at,
            "cost_usd": cost_usd,
            "cost_status": cost_status,
            "cost_coverage": session_meta.usage_cost_coverage,
        }),
    )
}

/// Handle sessions.preview RPC request with database backend
pub async fn handle_preview_db(
    request: JsonRpcRequest,
    manager: Arc<dyn SessionStore>,
) -> JsonRpcResponse {
    let params = match &request.params {
        Some(Value::Object(map)) => map,
        _ => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params object");
        }
    };

    let session_key_str = match params.get("session_key").and_then(|v| v.as_str()) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing session_key");
        }
    };

    let limit = params
        .get("limit")
        .and_then(|v| v.as_u64())
        .map_or(10, |n| n as usize);

    let session_key = match SessionKey::from_key_string(session_key_str) {
        Some(k) => k,
        None => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Invalid session_key format",
            );
        }
    };

    let meta = match manager.get_metadata(&session_key).await {
        Ok(Some(m)) => m,
        Ok(None) => return visibility::not_found_response(request.id),
        Err(_) => return visibility::not_found_response(request.id), // fail closed (GC 3)
    };
    if !visibility::session_visible(&meta) {
        return visibility::not_found_response(request.id); // same error as missing (GC 4)
    }

    match manager
        .get_session_preview(&session_key, limit.max(1))
        .await
    {
        Ok(preview) => {
            let private = crate::research::is_private_session(&session_key.to_key_string());
            let mut messages: Vec<Value> = MessageRecord::for_transfer(preview.messages, private)
                .into_iter()
                .map(|m| {
                    let timestamp = m.rfc3339();
                    let content = crate::session::projection::redact_projected_tool_request(
                        &m.role,
                        m.tool_name.as_deref(),
                        m.content,
                    );
                    json!({
                        "role": m.role,
                        "content": content,
                        "timestamp": timestamp,
                        "metadata": m.metadata,
                    })
                })
                .collect();

            // The cached summary can predate request redaction. Derive the
            // preview from the sanitized tail, even when the caller asks for
            // metadata only.
            let last_message_preview = messages.last().and_then(|message| {
                let content = message["content"].as_str()?.trim();
                let mut chars = content.chars();
                let mut preview: String = chars.by_ref().take(120).collect();
                if chars.next().is_some() {
                    preview.push_str("...");
                }
                Some(preview)
            });
            messages.truncate(limit);

            let meta_json = preview.meta.filter(|_| !private).map(|m| {
                json!({
                    "key": m.key,
                    "agent_id": m.agent_id,
                    "session_type": m.session_type,
                    "message_count": m.message_count,
                    "total_tokens": m.total_tokens,
                    "state": m.state.map(|s| s.to_string()),
                    "label": m.label,
                    "input_tokens": m.input_tokens,
                    "output_tokens": m.output_tokens,
                    "model": m.model,
                    "model_provider": m.model_provider,
                    "parent_session_key": m.parent_session_key,
                    "compaction_count": m.compaction_count,
                    "derived_title": m.derived_title,
                    "last_message_preview": last_message_preview,
                    "estimated_cost_usd": m.estimated_cost_usd,
                    "checkpoints": m.checkpoints.into_iter().map(|c| json!({
                        "checkpoint_id": c.checkpoint_id,
                        "created_at": chrono::DateTime::from_timestamp(c.created_at, 0)
                            .map(|dt| dt.to_rfc3339())
                            .unwrap_or_default(),
                        "message_count": c.message_count,
                        "retained_message_count": c.retained_message_count,
                    })).collect::<Vec<_>>(),
                    "created_at": chrono::DateTime::from_timestamp(m.created_at, 0)
                        .map(|dt| dt.to_rfc3339())
                        .unwrap_or_default(),
                    "last_active_at": chrono::DateTime::from_timestamp(m.last_active_at, 0)
                        .map(|dt| dt.to_rfc3339())
                        .unwrap_or_default(),
                })
            });

            JsonRpcResponse::success(
                request.id,
                json!({
                    "session_key": session_key_str,
                    "meta": meta_json,
                    "messages": messages,
                    "message_count": messages.len(),
                }),
            )
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to get session preview: {e}"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        clean_derived_title, handle_list_db, resolve_display_title, session_usage_cost,
        CACHE_BLIND_ESTIMATE,
    };
    use crate::gateway::protocol::JsonRpcRequest;
    use crate::gateway::router::SessionKey;
    use crate::gateway::session_manager::{SessionManager, SessionManagerConfig, SessionPatch};
    use crate::gateway::session_store::SessionStore;
    use crate::sync_primitives::Arc;
    use aleph_protocol::SessionListRow;
    use serde_json::json;

    fn s(v: &str) -> Option<String> {
        Some(v.to_string())
    }

    /// P1 visibility chokepoint — pinned per task-6-brief.md Step 1. Same
    /// discipline as `owner_scope_tests` in `session_store/mod.rs`: dispatch
    /// through the real handler with `CALLER_USER` scoped around the call,
    /// exactly as `process_request` scopes it in production.
    mod visibility_guards {
        use super::super::{handle_history_db, handle_preview_db, handle_usage_db};
        use super::*;
        use crate::gateway::caller_identity::CALLER_USER;
        use crate::gateway::protocol::RESOURCE_NOT_FOUND;
        use crate::scope::{with_scope, ScopeAttribution};

        fn store(temp: &tempfile::TempDir) -> Arc<dyn SessionStore> {
            Arc::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: temp.path().join("visibility.db"),
                    ..Default::default()
                })
                .unwrap(),
            )
        }

        fn list_request() -> JsonRpcRequest {
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: "sessions.list".into(),
                params: None,
                id: Some(json!(1)),
            }
        }

        fn keyed_request(method: &str, session_key: &str) -> JsonRpcRequest {
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: method.into(),
                params: Some(json!({ "session_key": session_key })),
                id: Some(json!(1)),
            }
        }

        async fn seed(store: &Arc<dyn SessionStore>) -> (SessionKey, SessionKey, SessionKey) {
            let alice_1 = SessionKey::from_key_string("agent:alicevis1:main").unwrap();
            let alice_2 = SessionKey::from_key_string("agent:alicevis2:main").unwrap();
            let bob_1 = SessionKey::from_key_string("agent:bobvis1:main").unwrap();
            let legacy = SessionKey::from_key_string("agent:legacyvis1:main").unwrap();

            with_scope(
                Some(ScopeAttribution::personal("u-alice")),
                store.get_or_create(&alice_1),
            )
            .await
            .unwrap();
            with_scope(
                Some(ScopeAttribution::personal("u-alice")),
                store.get_or_create(&alice_2),
            )
            .await
            .unwrap();
            with_scope(
                Some(ScopeAttribution::personal("u-bob")),
                store.get_or_create(&bob_1),
            )
            .await
            .unwrap();
            store.get_or_create(&legacy).await.unwrap();

            (alice_1, bob_1, legacy)
        }

        #[tokio::test]
        async fn activity_receipt_checks_the_viewer_even_for_operators() {
            use crate::gateway::{
                caller_identity::{with_local_desktop_owner, with_verified_caller_identity},
                event_bus::GatewayEventBus,
                handlers::session::handle_acknowledge_db,
                security::store::OWNER_USER_ID,
            };
            use crate::session::{
                events::{RunOutcome, SessionEvent},
                store::{install_test_event_store, SessionEventStore},
            };
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let bus = Arc::new(GatewayEventBus::new());
            let mut events = bus.subscribe();
            let key = SessionKey::from_key_string("agent:receipt-viewer-test:main").unwrap();
            with_scope(
                Some(ScopeAttribution::personal(OWNER_USER_ID)),
                store.get_or_create(&key),
            )
            .await
            .unwrap();
            let log = install_test_event_store();
            let canonical = key.to_key_string();
            log.append(
                &key,
                1,
                &SessionEvent::RunStarted {
                    run_id: "r".into(),
                    at: 1,
                    workspace_evidence: None,
                    project_root: None,
                    envelope: None,
                    telecom_provenance: Default::default(),
                },
                1,
            )
            .await
            .unwrap();
            log.append(
                &key,
                2,
                &SessionEvent::RunFinished {
                    run_id: "r".into(),
                    at: 2,
                    outcome: RunOutcome::Completed,
                },
                2,
            )
            .await
            .unwrap();
            let result = log
                .unread_outcome(OWNER_USER_ID, &canonical)
                .await
                .unwrap()
                .unwrap()
                .result;
            let history = with_verified_caller_identity(
                Some("operator".into()),
                Some(OWNER_USER_ID.into()),
                false,
                None,
                Some(OWNER_USER_ID.into()),
                crate::gateway::handlers::chat::handle_history(
                    keyed_request("chat.history", &canonical),
                    store.clone(),
                    None,
                ),
            )
            .await
            .result
            .unwrap();
            assert_eq!(history["outcome"]["result"], json!(result));
            assert_eq!(history["outcome_without_reply"], true);
            let ack = || {
                let mut req = keyed_request("sessions.acknowledge", &canonical);
                req.params.as_mut().unwrap()["result"] = json!(result);
                handle_acknowledge_db(req, store.clone(), bus.clone())
            };
            for (role, user, proof) in [
                ("operator", OWNER_USER_ID, None),
                ("member", "u-other", Some("u-other")),
            ] {
                let reply = with_verified_caller_identity(
                    Some(role.into()),
                    Some(user.into()),
                    false,
                    None,
                    proof.map(str::to_owned),
                    ack(),
                )
                .await;
                assert_eq!(reply.error.unwrap().code, RESOURCE_NOT_FOUND);
            }
            assert!(events.try_recv().is_err());
            let desktop = with_verified_caller_identity(
                Some("operator".into()),
                Some(OWNER_USER_ID.into()),
                false,
                None,
                None,
                with_local_desktop_owner(ack()),
            )
            .await;
            assert_eq!(desktop.result.unwrap()["changed"], true);
            assert!(events
                .try_recv()
                .unwrap()
                .contains("stream.session_receipt_changed"));
            let paired = with_verified_caller_identity(
                Some("operator".into()),
                Some(OWNER_USER_ID.into()),
                false,
                None,
                Some(OWNER_USER_ID.into()),
                ack(),
            )
            .await;
            assert_eq!(paired.result.unwrap()["changed"], false);
            assert!(events.try_recv().is_err());
            assert_eq!(
                log.unread_outcome("u-other", &canonical)
                    .await
                    .unwrap()
                    .unwrap()
                    .result,
                result
            );
        }

        /// spec §9-1 shape: alice creates 2, bob creates 1, one legacy row.
        /// Dispatching `sessions.list` under each caller's scope must return
        /// exactly that caller's own sessions.
        #[tokio::test]
        async fn sessions_list_is_scoped_to_the_caller() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            seed(&store).await;

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_list_db(list_request(), store.clone()),
                )
                .await;
            let bob_sessions = as_bob.result.unwrap()["sessions"].as_array().unwrap().len();
            assert_eq!(bob_sessions, 1, "bob sees only his own session");

            let as_owner = CALLER_USER
                .scope(
                    Some(crate::gateway::security::store::OWNER_USER_ID.to_string()),
                    handle_list_db(list_request(), store.clone()),
                )
                .await;
            let owner_keys: Vec<String> = as_owner.result.unwrap()["sessions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| s["key"].as_str().unwrap().to_string())
                .collect();
            assert!(
                !owner_keys.iter().any(|k| k.contains("bobvis1")),
                "owner must not see bob's session"
            );
            assert!(
                owner_keys.iter().any(|k| k.contains("legacyvis1")),
                "owner must see the legacy (unscoped) row — legacy = owner"
            );

            let unrestricted = handle_list_db(list_request(), store.clone()).await;
            let all = unrestricted.result.unwrap()["sessions"]
                .as_array()
                .unwrap()
                .len();
            assert_eq!(all, 4, "no CALLER_USER scope = every owner");
        }

        #[tokio::test]
        async fn owned_only_session_choices_require_raw_ownership_and_a_verified_caller() {
            use crate::gateway::caller_identity::{CALLER_ROLE, CALLER_VERIFIED_USER};

            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let (_, bob_key, _) = seed(&store).await;
            let owned_request = || {
                let mut request = list_request();
                request.params = Some(json!({ "owned_only": true }));
                request
            };
            let bob = CALLER_USER
                .scope(
                    Some("u-bob".into()),
                    CALLER_VERIFIED_USER.scope(
                        Some("u-bob".into()),
                        CALLER_ROLE.scope(
                            Some("member".into()),
                            handle_list_db(owned_request(), store.clone()),
                        ),
                    ),
                )
                .await;
            let sessions = bob.result.unwrap()["sessions"].as_array().unwrap().clone();
            assert_eq!(sessions.len(), 1);
            assert_eq!(sessions[0]["key"], bob_key.to_key_string());

            let owner = crate::gateway::security::store::OWNER_USER_ID.to_string();
            for verified in [Some(owner.clone()), None] {
                let response = CALLER_USER
                    .scope(
                        Some(owner.clone()),
                        CALLER_VERIFIED_USER.scope(
                            verified,
                            CALLER_ROLE.scope(
                                Some("operator".into()),
                                handle_list_db(owned_request(), store.clone()),
                            ),
                        ),
                    )
                    .await;
                assert_eq!(response.result.unwrap()["sessions"], json!([]));
            }
        }

        #[tokio::test]
        async fn sessions_history_denies_cross_user_as_not_found() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let (alice_key, _bob_key, _legacy) = seed(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_history_db(
                        keyed_request("sessions.history", &alice_key_str),
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );

            // Byte-identical to a genuinely nonexistent key (no existence oracle).
            let never_existed = "agent:nosuchsession999:main";
            let as_bob_missing = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_history_db(
                        keyed_request("sessions.history", never_existed),
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                serde_json::to_string(&as_bob.error).unwrap(),
                serde_json::to_string(&as_bob_missing.error).unwrap(),
            );

            // alice herself, and an unrestricted (internal/no-scope) caller,
            // may still read it. Note OWNER_USER_ID is NOT special here — a
            // stamped session belongs exclusively to its stamped owner, not
            // to the org-era owner id; only a legacy (never-stamped) row
            // reads as OWNER_USER_ID's.
            let as_alice = CALLER_USER
                .scope(
                    Some("u-alice".to_string()),
                    handle_history_db(
                        keyed_request("sessions.history", &alice_key_str),
                        store.clone(),
                    ),
                )
                .await;
            assert!(as_alice.error.is_none());

            let unrestricted = handle_history_db(
                keyed_request("sessions.history", &alice_key_str),
                store.clone(),
            )
            .await;
            assert!(unrestricted.error.is_none());
        }

        #[tokio::test]
        async fn sessions_preview_denies_cross_user_as_not_found() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let (alice_key, _bob_key, _legacy) = seed(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_preview_db(
                        keyed_request("sessions.preview", &alice_key_str),
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
        }

        #[tokio::test]
        async fn session_usage_denies_cross_user_as_not_found() {
            let temp = tempfile::tempdir().unwrap();
            let store = store(&temp);
            let (alice_key, _bob_key, _legacy) = seed(&store).await;
            let alice_key_str = alice_key.to_key_string();

            let as_bob = CALLER_USER
                .scope(
                    Some("u-bob".to_string()),
                    handle_usage_db(
                        keyed_request("session.usage", &alice_key_str),
                        store.clone(),
                    ),
                )
                .await;
            assert_eq!(
                as_bob.error.as_ref().map(|e| e.code),
                Some(RESOURCE_NOT_FOUND)
            );
        }
    }

    /// The run loop resolves a stored `exec_tier` on every turn, so the Panel
    /// must be able to read it back after a reload. Without this projection the
    /// tier pill reports "follow global" for a session the server is still
    /// gating at the pinned tier — the UI under-reporting a live security
    /// control, in the permissive direction.
    #[tokio::test]
    async fn list_projects_the_session_exec_tier_override() {
        let temp = tempfile::tempdir().unwrap();
        let manager = SessionManager::new(SessionManagerConfig {
            db_path: temp.path().join("tier_list.db"),
            ..Default::default()
        })
        .unwrap();

        let pinned = SessionKey::from_key_string("agent:tierpinned:main").unwrap();
        let plain = SessionKey::from_key_string("agent:tierplain:main").unwrap();
        manager.get_or_create(&pinned).await.unwrap();
        manager.get_or_create(&plain).await.unwrap();
        manager
            .patch_session(
                &pinned,
                &SessionPatch {
                    metadata: Some(json!({ "exec_tier": "full" })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let store: Arc<dyn SessionStore> = Arc::new(manager);
        let response = handle_list_db(
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: "sessions.list".into(),
                params: None,
                id: Some(json!(1)),
            },
            store,
        )
        .await;
        let result = response.result.expect("result");
        let sessions: Vec<SessionListRow> =
            serde_json::from_value(result["sessions"].clone()).expect("sessions");

        let tier_of = |agent: &str| -> Option<String> {
            sessions
                .iter()
                .find(|s| s.agent_id == agent)
                .expect("session listed")
                .exec_tier
                .clone()
        };
        assert_eq!(tier_of("tierpinned"), s("full"));
        assert_eq!(
            tier_of("tierplain"),
            None,
            "a session with no override must follow the global tier"
        );
    }

    /// What `sessions.list` emits is what [`SessionListRow`] declares — the
    /// server constructs the shared type, so a client parsing it cannot be
    /// reading a different shape.
    ///
    /// `topic` and `label` are asserted by name because a client used to look
    /// for a key called `name`, found nothing, and fell back to the session key
    /// — every conversation in that picker was titled by its key while the two
    /// real titles rode the wire unread. Parsing alone would not have caught
    /// it: a partial reader always parses (criterion #10).
    #[tokio::test]
    async fn a_listed_session_is_the_protocol_row_with_its_title_on_it() {
        let temp = tempfile::tempdir().unwrap();
        let manager = SessionManager::new(SessionManagerConfig {
            db_path: temp.path().join("row_shape.db"),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::from_key_string("agent:rowshape:main").unwrap();
        manager.get_or_create(&key).await.unwrap();
        manager
            .patch_session(
                &key,
                &SessionPatch {
                    label: Some("r2".to_string()),
                    metadata: Some(json!({ "topic": "crash recovery" })),
                    ..Default::default()
                },
            )
            .await
            .unwrap();

        let store: Arc<dyn SessionStore> = Arc::new(manager);
        let response = handle_list_db(
            JsonRpcRequest {
                jsonrpc: "2.0".into(),
                method: "sessions.list".into(),
                params: None,
                id: Some(json!(1)),
            },
            store,
        )
        .await;
        let result = response.result.expect("result");
        let raw = result["sessions"][0].clone();
        assert_eq!(
            raw["topic"], "crash recovery",
            "the display title must reach the wire under the key clients read"
        );
        assert_eq!(raw["label"], "r2");

        let rows: Vec<SessionListRow> =
            serde_json::from_value(result["sessions"].clone()).expect("the shared row type");
        assert_eq!(rows[0].topic.as_deref(), Some("crash recovery"));
        assert_eq!(rows[0].label.as_deref(), Some("r2"));
        assert_eq!(rows[0].key, "agent:rowshape:main");
    }

    #[test]
    fn llm_topic_wins_over_derived_first_message() {
        // The core fix: once the async LLM topic lands, it takes precedence over
        // the raw first-message title so the sidebar shows the concise name.
        assert_eq!(
            resolve_display_title(
                s("冒烟工作目录"),
                None,
                s("冒烟测试：你的当前工作目录是什么？")
            ),
            s("冒烟工作目录")
        );
    }

    #[test]
    fn identity_topic_wins_over_derived_first_message() {
        // File backend stores the auto-topic under identity_meta.custom.topic.
        assert_eq!(
            resolve_display_title(None, s("MOA状态查询"), s("请查询一下 MOA 的当前状态好吗")),
            s("MOA状态查询")
        );
    }

    #[test]
    fn derived_title_is_the_placeholder_until_topic_lands() {
        // No topic yet (generation still async / not run) → show the raw message.
        assert_eq!(
            resolve_display_title(None, None, s("你当前的工作目录是什么？")),
            s("你当前的工作目录是什么？")
        );
    }

    #[test]
    fn leaked_derived_title_scrubbed_when_no_topic() {
        assert_eq!(
            resolve_display_title(
                None,
                None,
                s("<system-reminder>\nWorking directory: `/Users/x/.aleph`")
            ),
            None
        );
    }

    #[test]
    fn topic_shown_even_when_derived_title_is_leaked() {
        // Old polluted sessions that already have an LLM topic still render it.
        assert_eq!(
            resolve_display_title(
                None,
                s("创建MOA预设"),
                s("<system-reminder>\nWorking directory")
            ),
            s("创建MOA预设")
        );
    }

    #[test]
    fn all_absent_resolves_to_none() {
        assert_eq!(resolve_display_title(None, None, None), None);
    }

    #[test]
    fn leaked_system_reminder_title_is_dropped() {
        // The pre-fix leak: title truncated mid-reminder, no user text survives.
        let leaked =
            Some("<system-reminder>\nWorking directory: `/Users/x/.aleph/workspaces".to_string());
        assert_eq!(clean_derived_title(leaked), None);
    }

    #[test]
    fn leaked_title_with_leading_whitespace_is_dropped() {
        let leaked = Some("  \n<system-reminder>\nWorking directory: `/tmp`".to_string());
        assert_eq!(clean_derived_title(leaked), None);
    }

    #[test]
    fn clean_user_title_passes_through() {
        let ok = Some("帮我做一个发布会 PPT".to_string());
        assert_eq!(clean_derived_title(ok.clone()), ok);
    }

    #[test]
    fn none_stays_none() {
        assert_eq!(clean_derived_title(None), None);
    }

    #[test]
    fn session_usage_cost_prefers_the_accumulated_figure() {
        // The projector already added each run's cache-aware price. That figure
        // wins outright — it is the only one that ever saw `cache_read` /
        // `cache_creation`, and it is the only one entitled to "complete".
        let (usd, status) = session_usage_cost(
            4.25,
            None,
            Some("anthropic"),
            Some("claude-sonnet-4-6"),
            1_000_000,
            1_000_000,
        );
        assert_eq!(status, "complete");
        assert_eq!(usd, Some(4.25));
    }

    #[test]
    fn a_cache_blind_recompute_never_claims_to_be_complete() {
        // No accumulated cost (a pre-accumulation row): the fallback may still
        // price the tokens, but it priced cached bytes as full-rate input, so
        // it must not come back wearing the word clients render without a `≈`.
        let (usd, status) = session_usage_cost(
            0.0,
            None,
            Some("anthropic"),
            Some("claude-sonnet-4-6"),
            1_000_000,
            1_000_000,
        );
        assert!(usd.unwrap() > 0.0);
        assert_ne!(status, "complete");
        assert_eq!(status, CACHE_BLIND_ESTIMATE);
    }

    #[test]
    fn session_usage_cost_distinguishes_zero_from_unknown_and_partial() {
        use aleph_protocol::team_usage::UsageCostTotal;

        let mut coverage = UsageCostTotal {
            unpriced_calls: 1,
            ..Default::default()
        };
        let read_cost = |usd, coverage: &UsageCostTotal| {
            session_usage_cost(usd, Some(coverage), Some("openai"), Some("gpt-4o"), 10, 10)
        };
        assert_eq!(read_cost(0.0, &coverage), (None, "unknown"));
        coverage.merge(&UsageCostTotal {
            usd: Some(0.0),
            complete_calls: 1,
            ..Default::default()
        });
        assert_eq!(
            read_cost(0.0, &coverage),
            (Some(0.0), "partial_missing_price")
        );
        assert_eq!(
            read_cost(0.25, &coverage),
            (Some(0.25), "partial_missing_price")
        );
        coverage.unpriced_calls = 0;
        assert_eq!(read_cost(0.0, &coverage), (Some(0.0), "complete"));
    }

    #[test]
    fn session_usage_cost_unknown_without_price() {
        assert_eq!(
            session_usage_cost(0.0, None, None, None, 100, 100),
            (None, "unknown")
        );
        assert_eq!(
            session_usage_cost(
                0.0,
                None,
                Some("anthropic"),
                Some("no-such-model"),
                100,
                100
            )
            .1,
            "unknown"
        );
    }
}
