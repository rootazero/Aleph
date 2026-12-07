//! Scoped continuation credentials for Panel observation reads.

use std::sync::OnceLock;

use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::{json, Value};

use crate::agents::swarm::tasks::{CoordTaskStore, TaskObservation, TaskObservationCut};
use crate::gateway::caller_identity::{current_caller_role, current_caller_user};
use crate::gateway::security::crypto::{generate_secret, hmac_sign, hmac_verify};
use crate::session::events::{RunOutcome, SessionEvent, SessionEventRecord};
use crate::session::service::SessionId;
use crate::session::store::{global_session_event_store, RunObservation, RunObservationCut};

const MAX_CURSOR_BYTES: usize = 256;
static CURSOR_KEY: OnceLock<[u8; 32]> = OnceLock::new();

#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ObservationRequest {
    #[serde(default)]
    pub cursor: Option<String>,
}

struct CursorScope(String);

impl CursorScope {
    fn for_caller(source: &str, target: &str) -> Option<Self> {
        let caller = current_caller_user()?;
        let scope = crate::scope::current_scope()?;
        Some(Self(
            json!([
                "aleph.panel.observation.v1",
                source,
                target,
                caller,
                current_caller_role(),
                scope.owner_user_id,
                scope.scope.render()
            ])
            .to_string(),
        ))
    }

    fn message(&self, payload: &str) -> String {
        format!("{}\0{payload}", self.0)
    }

    fn encode(&self, cut: impl Serialize) -> String {
        let bytes = serde_json::to_vec(&cut).expect("observation positions are serializable");
        let payload = URL_SAFE_NO_PAD.encode(bytes);
        let signature = hmac_sign(
            CURSOR_KEY.get_or_init(generate_secret),
            &self.message(&payload),
        );
        format!("{payload}.{signature}")
    }

    fn decode<T: DeserializeOwned>(&self, cursor: &str) -> Option<T> {
        if cursor.len() > MAX_CURSOR_BYTES {
            return None;
        }
        let (payload, signature) = cursor.split_once('.')?;
        hmac_verify(
            CURSOR_KEY.get_or_init(generate_secret),
            &self.message(payload),
            signature,
        )
        .ok()?;
        serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).ok()?).ok()
    }
}

fn resync_required() -> Value {
    json!({ "status": "resync_required" })
}

pub(super) async fn observe_runs(session: &SessionId, request: ObservationRequest) -> Value {
    let Some(scope) = CursorScope::for_caller("session_runs", &session.to_key_string()) else {
        return json!({ "status": "unavailable" });
    };
    let Some(store) = global_session_event_store() else {
        return json!({ "status": "unavailable" });
    };
    let after = match request.cursor {
        Some(cursor) => match scope.decode::<RunObservationCut>(&cursor) {
            Some(cut) => Some(cut),
            None => return resync_required(),
        },
        None => None,
    };
    match store.read_run_observation(session, after).await {
        Ok(RunObservation::Snapshot {
            cut,
            markers,
            truncated,
        }) => json!({
            "status": "snapshot",
            "cursor": scope.encode(cut),
            "markers": markers.iter().map(marker_view).collect::<Vec<_>>(),
            "truncated": truncated,
        }),
        Ok(RunObservation::Changes { cut, markers }) => json!({
            "status": "changes",
            "cursor": scope.encode(cut),
            "markers": markers.iter().map(marker_view).collect::<Vec<_>>(),
        }),
        Ok(RunObservation::ResyncRequired) => resync_required(),
        Err(error) => {
            tracing::warn!(%error, "could not read the scoped run observation");
            resync_required()
        }
    }
}

#[derive(Serialize)]
#[serde(tag = "phase", rename_all = "snake_case")]
enum RunMarkerView<'a> {
    Started {
        run_id: &'a str,
    },
    Finished {
        run_id: &'a str,
        outcome: RunOutcome,
    },
}

fn marker_view(record: &SessionEventRecord) -> RunMarkerView<'_> {
    match &record.event {
        SessionEvent::RunStarted { run_id, .. } => RunMarkerView::Started { run_id },
        SessionEvent::RunFinished {
            run_id, outcome, ..
        } => RunMarkerView::Finished {
            run_id,
            outcome: *outcome,
        },
        _ => unreachable!("the observation read only returns run markers"),
    }
}

pub(super) async fn observe_tasks(
    store: &dyn CoordTaskStore,
    team_id: &str,
    request: ObservationRequest,
) -> Value {
    let Some(scope) = CursorScope::for_caller("team_tasks", team_id) else {
        return json!({ "status": "unavailable" });
    };
    let after = match request.cursor {
        Some(cursor) => match scope.decode::<TaskObservationCut>(&cursor) {
            Some(cut) => Some(cut),
            None => return resync_required(),
        },
        None => None,
    };
    match store.read_task_observation(team_id, after).await {
        Ok(TaskObservation::Snapshot {
            cut,
            tasks,
            truncated,
            changed_task_ids,
        }) => json!({
            "status": "snapshot",
            "cursor": scope.encode(cut),
            "tasks": tasks.iter().map(|task| json!({
                "id": task.id,
                "subject": task.subject.chars().take(256).collect::<String>(),
                "status": task.status,
                "description": task.description.chars().take(80).collect::<String>(),
                "owner": task.owner.as_deref().map(|owner| owner.chars().take(128).collect::<String>()),
                "priority": task.priority,
                "dependency_count": task.dependencies.len(),
                "dispatcher_managed": crate::teams::dispatcher::is_dispatcher_managed(task),
                "require_grounding": crate::agents::swarm::tasks::acceptance::require_grounding(&task.metadata),
            })).collect::<Vec<_>>(),
            "truncated": truncated,
            "changed_task_ids": changed_task_ids,
        }),
        Ok(TaskObservation::Unchanged { cut }) => json!({
            "status": "unchanged",
            "cursor": scope.encode(cut),
        }),
        Ok(TaskObservation::ResyncRequired) => resync_required(),
        Err(error) => {
            tracing::warn!(%error, "could not read the scoped task observation");
            resync_required()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_is_bound_to_its_scope_and_has_a_size_limit() {
        let scope = CursorScope("source\0session\0caller".into());
        let other = CursorScope("source\0session\0another-caller".into());
        let cut = RunObservationCut {
            head: 12,
            retire_generation: 1,
        };
        let cursor = scope.encode(cut);
        assert_eq!(scope.decode(&cursor), Some(cut));
        assert_eq!(other.decode::<RunObservationCut>(&cursor), None);
        assert_eq!(
            scope.decode::<RunObservationCut>(&format!("a{cursor}")),
            None
        );
        assert_eq!(
            scope.decode::<RunObservationCut>(&"a".repeat(MAX_CURSOR_BYTES + 1)),
            None
        );
    }
}
