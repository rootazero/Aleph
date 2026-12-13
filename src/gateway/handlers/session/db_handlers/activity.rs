//! Join existing registration and actionable request snapshots with durable results.
use crate::{
    clarification::ClarificationManager,
    exec::ExecApprovalManager,
    gateway::{
        caller_identity::{caller_is_member, current_session_control_user},
        event_bus::GatewayEventBus,
        handlers::{agent::AgentRunManager, exec_approvals::member_can_address_approval},
        protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS},
        router::SessionKey,
        session_store::{types::SessionMetadata, SessionStore},
        visibility,
    },
    session::store::{global_session_event_store, MarkerSlice},
    sync_primitives::Arc,
};
use aleph_protocol::{
    metrics::{RunPhase, RunRegistration},
    sessions::{OutcomeKind, OutcomeRef, SessionActivity, SessionOutcome},
};
use serde::Deserialize;
use serde_json::json;
use std::collections::{HashMap, HashSet};

pub struct ActivitySources {
    pub runs: Option<Arc<AgentRunManager>>,
    pub approvals: Arc<ExecApprovalManager>,
    pub questions: Arc<ClarificationManager>,
}

#[derive(Default)]
pub(super) struct Activity {
    waiting: HashSet<String>,
    registrations: HashMap<String, RunRegistration>,
    unread: HashMap<String, SessionOutcome>,
}

impl Activity {
    pub(super) async fn snapshot(
        sources: Option<&ActivitySources>,
        sessions: &[SessionMetadata],
        markers: Option<&HashMap<String, MarkerSlice>>,
    ) -> Self {
        let mut view = Self::default();
        if let (Some(user), Some(events), Some(markers)) = (
            current_session_control_user(),
            global_session_event_store(),
            markers,
        ) {
            match events.unread_outcomes(&user, markers).await {
                Ok(outcomes) => view.unread = outcomes,
                Err(error) => tracing::warn!(%error,"could not read session outcomes"),
            }
        }
        let Some(sources) = sources else { return view };
        view.waiting.extend(
            sources
                .questions
                .list_pending()
                .await
                .into_iter()
                .map(|item| item.session_key),
        );
        let pending = sources.approvals.list_pending();
        if !pending.is_empty() {
            let member = caller_is_member();
            let visible: HashMap<_, _> =
                sessions.iter().map(|row| (row.key.as_str(), row)).collect();
            for item in pending {
                let record = &item.record;
                if visible
                    .get(record.session_key.as_str())
                    .is_some_and(|meta| !member || member_can_address_approval(record, meta))
                {
                    view.waiting.insert(record.session_key.clone());
                }
            }
        }
        if let Some(runs) = &sources.runs {
            view.registrations = runs.running_registrations();
        }
        view
    }

    pub(super) fn for_row(&self, key: &str) -> Option<SessionActivity> {
        if self.waiting.contains(key) {
            return Some(SessionActivity::Waiting);
        }
        if let Some(registration) = self.registrations.get(key) {
            return Some(match registration.phase {
                RunPhase::Queued => SessionActivity::Queued,
                RunPhase::Running => SessionActivity::Running,
            });
        }
        let unread = self.unread.get(key)?;
        let result = unread.result.clone();
        Some(match unread.kind {
            OutcomeKind::Completed => SessionActivity::Completed { result },
            OutcomeKind::Failed => SessionActivity::Failed { result },
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Acknowledge {
    session_key: String,
    result: OutcomeRef,
}

pub async fn handle_acknowledge_db(
    request: JsonRpcRequest,
    sessions: Arc<dyn SessionStore>,
    bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let Some(user) = current_session_control_user() else {
        return visibility::not_found_response(request.id);
    };
    let Ok(params) = serde_json::from_value::<Acknowledge>(request.params.unwrap_or_default())
    else {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Expected session_key and result",
        );
    };
    let Some(key) = SessionKey::from_key_string(&params.session_key) else {
        return visibility::not_found_response(request.id);
    };
    if !matches!(sessions.get_metadata(&key).await, Ok(Some(meta)) if visibility::session_visible(&meta))
    {
        return visibility::not_found_response(request.id);
    }
    let Some(events) = global_session_event_store() else {
        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, "Session events unavailable");
    };
    let key = key.to_key_string();
    match events
        .acknowledge_outcome(&user, &key, &params.result)
        .await
    {
        Ok(changed) => {
            if changed {
                if let Err(error) = bus.publish_session_receipt(key, &user) {
                    tracing::warn!(%error,"could not notify other views of receipt");
                }
            }
            JsonRpcResponse::success(request.id, json!({"changed":changed}))
        }
        Err(error) => {
            tracing::warn!(%error,"could not store session receipt");
            JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                "Could not store session receipt",
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn activity_receipt_identity_and_visibility() {
        let mut view = Activity::default();
        let result = OutcomeRef {
            generation: "g".into(),
            run_id: "r".into(),
            seq: "9007199254740993".into(),
        };
        view.unread.insert(
            "a".into(),
            SessionOutcome {
                kind: OutcomeKind::Failed,
                result: result.clone(),
            },
        );
        assert!(serde_json::from_value::<Acknowledge>(
            json!({"session_key":"a","result":result,"user":"victim"})
        )
        .is_err());
        assert_eq!(view.for_row("b"), None);
        assert_eq!(
            json!(view.for_row("a")),
            json!({"kind":"failed","result":result})
        );
        view.registrations.insert(
            "a".into(),
            RunRegistration {
                run_id: "next".into(),
                phase: RunPhase::Queued,
            },
        );
        assert_eq!(view.for_row("a"), Some(SessionActivity::Queued));
        view.registrations.get_mut("a").unwrap().phase = RunPhase::Running;
        assert_eq!(view.for_row("a"), Some(SessionActivity::Running));
        view.waiting.insert("a".into());
        assert_eq!(json!(view.for_row("a")), json!({"kind":"waiting"}));
    }
}
