//! User commands enter through the authenticated connection, never a model tool.

use crate::capability::research;
use crate::gateway::{
    caller_identity::{current_caller_conn_id, current_caller_role, current_caller_user},
    protocol::{
        JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, REVISION_CONFLICT,
    },
    router::SessionKey,
    session_store::SessionStore,
    visibility,
};
use crate::sync_primitives::Arc;
use serde_json::{json, Value};

fn request_key(method: &str, params: &Value) -> Option<SessionKey> {
    let fields = params.as_object()?;
    let allowed: &[&str] = match method {
        "research.list" => &["session_key"],
        "research.get" => &["session_key", "study_id"],
        "research.update" => {
            let revision = fields.get("expected_revision")?.as_str()?;
            if revision.is_empty() || !revision.bytes().all(|digit| digit.is_ascii_digit()) {
                return None;
            }
            &[
                "session_key",
                "study_id",
                "expected_revision",
                "command_id",
                "action",
            ]
        }
        _ => return None,
    };
    if fields.len() != allowed.len() || !allowed.iter().all(|key| fields.contains_key(*key)) {
        return None;
    }
    SessionKey::from_key_string(fields.get("session_key")?.as_str()?)
}

async fn authorized_owner(store: &dyn SessionStore, key: &SessionKey) -> Option<String> {
    let caller = current_caller_user()?;
    if crate::tools::turn_context::TURN_CONTEXT
        .try_with(|_| ())
        .is_ok()
        || caller.trim().is_empty()
        || current_caller_conn_id()?.trim().is_empty()
        || !matches!(
            current_caller_role().as_deref(),
            Some("member" | "operator")
        )
    {
        return None;
    }
    let meta = store.get_metadata(key).await.ok()??;
    let owner = visibility::effective_owner(&meta);
    (visibility::session_visible(&meta) && caller == owner).then(|| owner.to_owned())
}

fn failure(id: Option<Value>, message: String) -> JsonRpcResponse {
    if let Some(revision) = message.strip_prefix("revision conflict: ") {
        return JsonRpcResponse::error_with_data(
            id,
            REVISION_CONFLICT,
            &message,
            json!({"revision": revision}),
        );
    }
    let code = if message == "command conflict" {
        REVISION_CONFLICT
    } else {
        INVALID_PARAMS
    };
    JsonRpcResponse::error(id, code, message)
}

pub async fn handle(request: JsonRpcRequest, store: Arc<dyn SessionStore>) -> JsonRpcResponse {
    execute(request, store, None).await
}

pub async fn update(
    request: JsonRpcRequest,
    store: Arc<dyn SessionStore>,
    runs: Arc<super::agent::AgentRunManager>,
) -> JsonRpcResponse {
    execute(request, store, Some(runs)).await
}

async fn execute(
    request: JsonRpcRequest,
    store: Arc<dyn SessionStore>,
    runs: Option<Arc<super::agent::AgentRunManager>>,
) -> JsonRpcResponse {
    let JsonRpcRequest {
        id, method, params, ..
    } = request;
    let mut params = params.unwrap_or_default();
    let Some(key) = request_key(&method, &params) else {
        return JsonRpcResponse::error(id, INVALID_PARAMS, "Invalid research parameters");
    };
    let Ok(lease) = research::acquire() else {
        return JsonRpcResponse::error(id, INTERNAL_ERROR, "Research unavailable");
    };
    let Some(actor) = authorized_owner(store.as_ref(), &key).await else {
        return visibility::not_found_response(id);
    };
    if params["action"]["kind"] == "resume" && runs.is_none() {
        return failure(id, "research run manager unavailable".into());
    }
    params["session_key"] = Value::String(key.to_key_string());
    match tokio::task::spawn_blocking(move || {
        lease.with_current(|| crate::research::rpc(&actor, &method, params))
    })
    .await
    {
        Ok(Ok(Ok(mut value))) => {
            if let Some(message) = value
                .as_object_mut()
                .and_then(|map| map.remove("resume_message"))
            {
                let Some(runs) = runs else {
                    return failure(id, "research execution unavailable".into());
                };
                let ticket = crate::research::runtime::Continuation {
                    session: key.to_key_string(),
                    study: value["study_id"].as_str().unwrap_or_default().into(),
                    token: message.as_str().unwrap_or_default().into(),
                };
                let params = json!({"input":"Continue the selected research study. Inspect the current questions, sources and decisions first.","session_key":key.to_key_string(),"stream":true});
                let Ok(params) = serde_json::from_value(params) else {
                    return failure(id, "invalid research continuation".into());
                };
                if runs.resume_research(params, ticket).await.is_err() {
                    return failure(
                        id,
                        "Unable to resume. Wait for the previous turn to finish, then retry."
                            .into(),
                    );
                }
            }
            JsonRpcResponse::success(id, value)
        }
        Ok(Ok(Err(message))) => failure(id, message),
        Ok(Err(_)) | Err(_) => JsonRpcResponse::error(id, INTERNAL_ERROR, "Research unavailable"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::caller_identity::with_caller_identity;
    use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};

    #[tokio::test]
    async fn research_only_the_connected_session_owner_can_authorize_a_command() {
        let dir = tempfile::tempdir().unwrap();
        let store = FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap();
        let key = SessionKey::main("research");
        crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("alice")),
            store.get_or_create(&key),
        )
        .await
        .unwrap();
        for (role, caller, connection, allowed) in [
            ("member", "alice", Some("web"), true),
            ("operator", "alice", Some("desktop"), true),
            ("operator", "bob", Some("desktop"), false),
            ("member", "bob", Some("web"), false),
            ("guest", "alice", Some("web"), false),
            ("operator", "alice", None, false),
        ] {
            let actor = with_caller_identity(
                Some(role.into()),
                Some(caller.into()),
                false,
                connection.map(str::to_owned),
                authorized_owner(&store, &key),
            )
            .await;
            assert_eq!(actor.as_deref(), allowed.then_some("alice"));
        }
        assert!(authorized_owner(&store, &key).await.is_none());

        // A tool turn cannot reuse an inherited operator connection for approvals.
        use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
        let turn = TurnContext {
            session_key: key.clone(),
            run_id: "model".into(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: Some("operator".into()),
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let actor = with_caller_identity(
            Some("operator".into()),
            Some("alice".into()),
            true,
            Some("desktop".into()),
            TURN_CONTEXT.scope(turn, authorized_owner(&store, &key)),
        )
        .await;
        assert!(actor.is_none());
    }

    #[test]
    fn research_wire_rejects_actor_injection_and_numeric_revisions() {
        let mut params = json!({
            "session_key": "agent:main:main", "study_id": "study", "command_id": "first",
            "expected_revision": "9007199254740993", "action": {"kind": "pause"}
        });
        assert!(request_key("research.update", &params).is_some());
        assert!(request_key("research.get", &params).is_none());
        params["actor"] = json!("other");
        assert!(request_key("research.update", &params).is_none());
        params.as_object_mut().unwrap().remove("actor");
        for revision in [json!(9007199254740993_u64), json!("-1"), json!("")] {
            params["expected_revision"] = revision;
            assert!(request_key("research.update", &params).is_none());
        }
    }

    #[test]
    fn research_revision_conflict_preserves_decimal_precision() {
        let response = failure(None, "revision conflict: 9007199254740993".into());
        let error = response.error.unwrap();
        assert_eq!(error.code, REVISION_CONFLICT);
        assert_eq!(error.data.unwrap()["revision"], "9007199254740993");
    }
}
