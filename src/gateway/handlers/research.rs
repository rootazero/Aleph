//! User commands enter through the authenticated connection, never a model tool.

use crate::capability::research;
use crate::gateway::{
    caller_identity::{
        current_caller_conn_id, current_caller_role, current_caller_user,
        current_session_control_user,
    },
    protocol::{
        JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS, REVISION_CONFLICT,
    },
    router::SessionKey,
    server::connection::dispatch::{current_panel_shell_origin, PanelShellGuard, PanelShellOrigin},
    session_store::{types::SessionMetadata, SessionStore},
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

async fn authorized_owner(store: &dyn SessionStore, key: &SessionKey) -> Option<SessionMetadata> {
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
    (visibility::session_visible(&meta) && caller == owner).then_some(meta)
}

fn selection_origin(method: &str, meta: &SessionMetadata) -> Option<PanelShellOrigin> {
    if method != "research.get" {
        return None;
    }
    use crate::scope::ScopeId;
    let origin = current_panel_shell_origin()?;
    let actor = origin.user_id();
    if !origin.admits_selection(4)
        || current_session_control_user().as_deref() != Some(actor)
        || current_caller_conn_id().as_deref() != Some(origin.connection_id())
        || meta.owner_user_id.as_deref() != Some(actor)
        || !visibility::session_visible_to(meta, actor)
    {
        return None;
    }
    match ScopeId::parse(meta.scope_id.as_deref()?)? {
        ScopeId::Personal(owner) if owner == actor => (),
        ScopeId::Project(_) => (),
        _ => return None,
    }
    origin.into_catalog_origin()
}

fn selection_guard(origin: &PanelShellOrigin) -> Option<PanelShellGuard<'_>> {
    let guard = origin.try_effect_guard().ok()?;
    (current_caller_role().as_deref() == Some(guard.role_at_effect()?.wire_role())).then_some(guard)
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
    let Some(meta) = authorized_owner(store.as_ref(), &key).await else {
        return visibility::not_found_response(id);
    };
    let actor = visibility::effective_owner(&meta).to_owned();
    let origin = selection_origin(&method, &meta);
    if params["action"]["kind"] == "resume" && runs.is_none() {
        return failure(id, "research run manager unavailable".into());
    }
    params["session_key"] = Value::String(key.to_key_string());
    let project = origin.as_ref().and_then(selection_guard).is_some();
    match tokio::task::spawn_blocking(move || {
        let result = lease.with_current(|| {
            if project {
                crate::research::get_with_selection(&actor, params)
            } else {
                crate::research::rpc(&actor, &method, params)
            }
        });
        (lease, result)
    })
    .await
    {
        Ok((lease, Ok(Ok(mut value)))) => {
            if project {
                // Neither the session nor the authenticated Panel is pinned across the blocking read.
                let current = authorized_owner(store.as_ref(), &key)
                    .await
                    .is_some_and(|now| {
                        now.key == meta.key
                            && now.created_at == meta.created_at
                            && now.owner_user_id == meta.owner_user_id
                            && now.scope_id == meta.scope_id
                            && visibility::session_visible_to(
                                &now,
                                visibility::effective_owner(&meta),
                            )
                    });
                let guard = origin.as_ref().and_then(selection_guard);
                if !current || guard.is_none() || lease.validate().is_err() {
                    if let Some(fields) = value.as_object_mut() {
                        fields.remove("selection_source_ids");
                    }
                }
                return JsonRpcResponse::success(id, value);
            }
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
        Ok((_, Ok(Err(message)))) => failure(id, message),
        Ok((_, Err(_))) | Err(_) => {
            JsonRpcResponse::error(id, INTERNAL_ERROR, "Research unavailable")
        }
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
            assert_eq!(
                actor.as_ref().map(visibility::effective_owner),
                allowed.then_some("alice")
            );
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

    #[cfg(any(unix, windows))]
    #[tokio::test]
    async fn research_selection_needs_a_current_owner_panel_and_v4() {
        use crate::gateway::{
            caller_identity::{with_local_desktop_owner, with_verified_caller_identity},
            security::store::OWNER_USER_ID,
            server::connection::dispatch::{
                device_workbench_test_origin, workbench_test_origin_with_features,
                PANEL_SHELL_ORIGIN,
            },
        };
        use aleph_protocol::system_hello::Feature::*;
        for desktop in [true, false] {
            for negotiated in [false, true] {
                let mut features = vec![
                    WorkspaceV1,
                    WorkspaceCatalogV1,
                    WorkspaceCatalogV2,
                    LiveEvents,
                    ChatTranscript,
                ];
                if negotiated {
                    features.push(WorkspaceSelectionV4);
                }
                let (peer, table) = if desktop {
                    (
                        workbench_test_origin_with_features("study", features.clone()).await,
                        None,
                    )
                } else {
                    let (peer, table) = device_workbench_test_origin(
                        "study",
                        true,
                        features.clone(),
                        "research.get",
                    )
                    .await;
                    (peer, Some(table))
                };
                let check = async {
                    let mut meta = SessionMetadata::default();
                    let owner = crate::scope::ScopeAttribution::personal(OWNER_USER_ID);
                    meta.scope_id = Some(owner.scope.render());
                    assert!(selection_origin("research.get", &meta).is_none());
                    meta.owner_user_id = Some("another".into());
                    assert!(selection_origin("research.get", &meta).is_none());
                    meta.owner_user_id = Some(owner.owner_user_id);
                    assert!(selection_origin("research.list", &meta).is_none());
                    assert!(selection_origin("research.update", &meta).is_none());
                    let origin = selection_origin("research.get", &meta);
                    assert_eq!(origin.is_some(), negotiated);
                    if let Some(origin) = origin {
                        assert!(selection_guard(&origin).is_some());
                        if let Some(table) = table {
                            table.write().await.get_mut("study").unwrap().caller_user =
                                Some("another".into());
                        } else {
                            peer.disconnected.cancel();
                        }
                        assert!(selection_guard(&origin).is_none());
                    }
                };
                let request = PANEL_SHELL_ORIGIN.scope(
                    Some(peer.clone()),
                    with_verified_caller_identity(
                        Some("operator".into()),
                        Some(OWNER_USER_ID.into()),
                        desktop,
                        Some("study".into()),
                        (!desktop).then(|| OWNER_USER_ID.into()),
                        check,
                    ),
                );
                if desktop {
                    with_local_desktop_owner(request).await;
                } else {
                    request.await;
                }
            }
        }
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
