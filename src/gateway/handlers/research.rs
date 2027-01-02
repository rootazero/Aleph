//! User commands enter through the authenticated connection, never a model tool.

use crate::capability::{research, workbench};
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
    session_store::{file_backend::ChannelShellSession, types::SessionMetadata, SessionStore},
    visibility,
};
use crate::sandbox::shell_lifecycle::ShellEffectDenied;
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

async fn authorized_owner(
    store: &dyn SessionStore,
    key: &SessionKey,
    capture: bool,
) -> Option<StudySession> {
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
    let session = StudySession::observe(store, key, capture).await?;
    let owner = visibility::effective_owner(&session.meta);
    (visibility::session_visible(&session.meta) && caller == owner).then_some(session)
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

fn selection_guard(origin: &PanelShellOrigin) -> Result<PanelShellGuard<'_>, ShellEffectDenied> {
    let guard = origin.try_effect_guard()?;
    let role = guard.role_at_effect().ok_or(ShellEffectDenied::Stale)?;
    if current_caller_role().as_deref() != Some(role.wire_role()) {
        return Err(ShellEffectDenied::Stale);
    }
    Ok(guard)
}

struct StudySession {
    meta: SessionMetadata,
    witness: Option<ChannelShellSession>,
}

impl StudySession {
    async fn observe(store: &dyn SessionStore, key: &SessionKey, capture: bool) -> Option<Self> {
        // Observe the original authority with its metadata. SQLite has no retirement witness.
        if capture {
            if let Some((meta, witness)) = store.capture_channel_shell_session(key).await {
                return Some(Self {
                    meta,
                    witness: Some(witness),
                });
            }
        }
        Some(Self {
            meta: store.get_metadata(key).await.ok()??,
            witness: None,
        })
    }

    fn disclose(
        &self,
        id: Option<Value>,
        mut value: Value,
        now: &SessionMetadata,
        instance: Option<&str>,
        current_instance: Option<&str>,
        allow_selection: bool,
    ) -> JsonRpcResponse {
        let original = &self.meta;
        let owner = visibility::effective_owner(original);
        if instance != current_instance
            || now.key != original.key
            || now.created_at != original.created_at
            || now.owner_user_id != original.owner_user_id
            || now.scope_id != original.scope_id
            || !visibility::session_visible_to(now, owner)
        {
            return visibility::not_found_response(id);
        }
        // Pin the original authority through response construction. Equal metadata cannot revive it.
        let pin = self
            .witness
            .as_ref()
            .and_then(|witness| witness.try_pin_for_panel(owner));
        if !allow_selection || instance.is_none() || pin.is_none() {
            if let Some(fields) = value.as_object_mut() {
                fields.remove("selection_source_ids");
            }
        }
        JsonRpcResponse::success(id, value)
    }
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
    let workbench = (method == "research.get"
        && current_panel_shell_origin().is_some_and(|peer| peer.admits_selection(4)))
    .then(workbench::acquire)
    .and_then(Result::ok);
    let permit = match &workbench {
        Some(lease) => Some(lease.enter().await),
        None => None,
    };
    let Some(read) = authorized_owner(store.as_ref(), &key, permit.is_some()).await else {
        return visibility::not_found_response(id);
    };
    let actor = visibility::effective_owner(&read.meta).to_owned();
    let origin = selection_origin(&method, &read.meta);
    let instance = if origin.is_some() && permit.is_some() && read.meta.key == key.to_key_string() {
        store.workbench_instance(&key).await.ok()
    } else {
        None
    };
    drop(permit);
    if params["action"]["kind"] == "resume" && runs.is_none() {
        return failure(id, "research run manager unavailable".into());
    }
    params["session_key"] = Value::String(key.to_key_string());
    let project = match origin.as_ref().map(selection_guard) {
        Some(Ok(_guard)) => {
            instance.is_some()
                && read.witness.is_some()
                && workbench
                    .as_ref()
                    .is_some_and(|lease| lease.validate().is_ok())
        }
        None | Some(Err(ShellEffectDenied::Busy)) => false,
        Some(Err(_)) => return visibility::not_found_response(id),
    };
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
            if let Some(origin) = origin {
                let _permit = match &workbench {
                    Some(workbench) => Some(workbench.enter().await),
                    None => None,
                };
                let Some(now) = authorized_owner(store.as_ref(), &key, false).await else {
                    return visibility::not_found_response(id);
                };
                let current_instance = if instance.is_some() {
                    store.workbench_instance(&key).await.ok()
                } else {
                    None
                };
                let guard = match selection_guard(&origin) {
                    Ok(guard) => Some(guard),
                    Err(ShellEffectDenied::Busy) => None,
                    Err(_) => return visibility::not_found_response(id),
                };
                let allow = guard.is_some()
                    && lease.validate().is_ok()
                    && workbench.is_some_and(|lease| lease.validate().is_ok());
                return read.disclose(
                    id,
                    value,
                    &now.meta,
                    instance.as_deref(),
                    current_instance.as_deref(),
                    allow,
                );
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
                authorized_owner(&store, &key, false),
            )
            .await;
            assert_eq!(
                actor
                    .as_ref()
                    .map(|session| visibility::effective_owner(&session.meta)),
                allowed.then_some("alice")
            );
        }
        assert!(authorized_owner(&store, &key, false).await.is_none());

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
            TURN_CONTEXT.scope(turn, authorized_owner(&store, &key, false)),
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
                        assert!(selection_guard(&origin).is_ok());
                        if let Some(table) = table {
                            table.write().await.get_mut("study").unwrap().caller_user =
                                Some("another".into());
                        } else {
                            peer.disconnected.cancel();
                        }
                        assert!(selection_guard(&origin).is_err());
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

#[cfg(test)]
mod session_tests;
