//! Resolve references only for the current authenticated chat request.
use super::*;
use aleph_protocol::workbench::selection::Selection;

/// Persist only `source`. The rendered cells belong to this authorized read.
pub(in crate::gateway::handlers) struct ResolvedSelection {
    pub(in crate::gateway::handlers) source: Selection,
    pub(in crate::gateway::handlers) model_input: String,
}

/// A live queue entry retains the original connection and capability generation,
/// never the cells returned by an earlier read.
pub(in crate::gateway::handlers) struct SelectionGrant {
    store: Arc<dyn SessionStore>,
    key: SessionKey,
    origin: PanelShellOrigin,
    lease: workbench::Lease,
    source: Selection,
    project: Option<String>,
}

impl SelectionGrant {
    pub(in crate::gateway::handlers) async fn resolve(
        &self,
        key: &SessionKey,
        principal: &str,
    ) -> Result<ResolvedSelection, Error> {
        if key != &self.key || self.origin.user_id() != principal {
            return Err(Error::Denied);
        }
        read_from(
            self.store.as_ref(),
            key,
            self.source.clone(),
            &self.origin,
            &self.lease,
            self.project.as_deref(),
        )
        .await
    }
}

pub(in crate::gateway::handlers) async fn read_selection(
    store: Arc<dyn SessionStore>,
    key: SessionKey,
    selection: Selection,
    project: Option<String>,
) -> Result<SelectionGrant, Error> {
    let origin = crate::gateway::server::connection::dispatch::current_panel_shell_origin()
        .ok_or(Error::Denied)?;
    if crate::gateway::caller_identity::current_session_control_user().as_deref()
        != Some(origin.user_id())
        || !matches!(
            current_caller_role().as_deref(),
            Some("operator" | "member")
        )
        || crate::tools::turn_context::current_turn_context().is_some()
    {
        return Err(Error::Denied);
    }
    let origin = answer_sheet_origin(origin)?;
    let lease = workbench::acquire().map_err(unavailable)?;
    let source = read_from(
        store.as_ref(),
        &key,
        selection,
        &origin,
        &lease,
        project.as_deref(),
    )
    .await?
    .source;
    Ok(SelectionGrant {
        store,
        key,
        origin,
        lease,
        source,
        project,
    })
}

async fn read_from(
    store: &dyn SessionStore,
    key: &SessionKey,
    selection: Selection,
    origin: &PanelShellOrigin,
    lease: &workbench::Lease,
    project: Option<&str>,
) -> Result<ResolvedSelection, Error> {
    if !key.is_interactive() || key.is_tool_operation() {
        return Err(Error::Denied);
    }
    let instance = selection
        .items
        .first()
        .ok_or(Error::Invalid)?
        .session_instance
        .clone();
    let _permit = lease.enter().await;
    let session = key.to_key_string();
    let meta = store
        .get_metadata(key)
        .await
        .map_err(unavailable)?
        .ok_or(Error::Denied)?;
    if meta.key != session {
        return Err(Error::Denied);
    }
    let mut access = authorize(&meta, origin.user_id().into(), session)?;
    if access.project.as_deref() != project {
        return Err(Error::Denied);
    }
    access.actions = [Action::Read].into();
    let (_, _, witness) = answer_guard(
        store,
        key,
        origin,
        lease,
        InstanceCheck::VerifySheet(&instance, &access),
    )
    .await?;
    let witness = witness.ok_or(Error::Denied)?;
    let sources = origin.source_access();
    let resolved = tokio::task::spawn_blocking(move || -> Result<_, Error> {
        let path = crate::utils::paths::get_data_dir()
            .map_err(unavailable)?
            .join("workbench.db");
        let model_input = Store::open_selection(&path, sources)?
            .read_selection(&access, &instance, &selection)?;
        Ok(ResolvedSelection {
            source: selection,
            model_input,
        })
    })
    .await
    .map_err(unavailable)??;
    // SQLite may have waited. Pin the original session and membership at disclosure.
    lease.validate().map_err(unavailable)?;
    let _authority = origin.try_effect_guard().map_err(|_| Error::Denied)?;
    let _live = witness
        .try_pin_for_panel(origin.user_id())
        .ok_or(Error::Denied)?;
    Ok(resolved)
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn selection_requires_live_session_instance_and_workbench_lease() {
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::{
        security::store::OWNER_USER_ID,
        server::connection::dispatch::workbench_test_origin_with_features,
        session_manager::SessionState,
        session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
    };
    use aleph_protocol::system_hello::Feature;
    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let tree = Arc::new(OwnershipTree::new());
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        tree.clone(),
    );
    host.mount_gateway_resources().unwrap();
    crate::capability::projection_host::set_projection_host(host.clone());
    let dir = tempfile::tempdir().unwrap();
    let sessions = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: dir.path().into(),
        ..Default::default()
    })
    .unwrap();
    let key = SessionKey::main("selection");
    let session = key.to_key_string();
    let meta = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
        sessions.get_or_create(&key),
    )
    .await
    .unwrap();
    let access = authorize(&meta, OWNER_USER_ID.into(), session.clone()).unwrap();
    let instance = sessions.workbench_instance(&key).await.unwrap();
    let peer = workbench_test_origin_with_features(
        "selection",
        vec![
            Feature::LiveEvents,
            Feature::ChatTranscript,
            Feature::WorkspaceV1,
            Feature::WorkspaceCatalogV1,
            Feature::WorkspaceCatalogV2,
            Feature::WorkspaceSheetV1,
        ],
    )
    .await;

    let source = json!({"session":session,"kind":"sheet","id":"qa-sheet"});
    let doc = serde_json::from_value(json!({
        "key": source, "revision":"0", "body":{
            "kind":"sheet", "rows":["r1"], "columns":["c1"], "cells":{"r1":{"c1":"chosen"}}
        }
    }))
    .unwrap();
    Store::open(
        crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db"),
    )
    .unwrap()
    .create(&access, doc, "seed")
    .unwrap();
    let pick: Selection = serde_json::from_value(json!({"version":1,"items":[{
        "key":source, "revision":"1", "session_instance":instance,
        "component":"grid", "range":{"type":"cells","rows":["r1"],"columns":["c1"]}
    }]}))
    .unwrap();
    use crate::gateway::{
        caller_identity::{CALLER_ROLE, CALLER_USER, CALLER_VERIFIED_USER},
        server::connection::dispatch::PANEL_SHELL_ORIGIN,
    };
    let sessions = Arc::new(sessions);
    let read = |s| read_selection(sessions.clone(), key.clone(), s, None);
    assert!(read(pick.clone()).await.is_err());
    let scoped = |id: &str, s| {
        let user = Some(id.to_owned());
        PANEL_SHELL_ORIGIN.scope(
            Some(peer.clone()),
            CALLER_ROLE.scope(
                Some("operator".into()),
                CALLER_USER.scope(user.clone(), CALLER_VERIFIED_USER.scope(user, read(s))),
            ),
        )
    };
    assert!(scoped("another", pick.clone()).await.is_err());
    let grant = scoped(OWNER_USER_ID, pick.clone()).await.unwrap();
    let resolved = grant.resolve(&key, OWNER_USER_ID).await.unwrap();
    assert_eq!(resolved.source, pick);
    assert!(resolved.model_input.contains("chosen"));
    assert!(grant.resolve(&key, "another").await.is_err());
    assert!(grant
        .resolve(&SessionKey::main("other"), OWNER_USER_ID)
        .await
        .is_err());
    use crate::gateway::{
        caller_identity::with_verified_caller_identity,
        execution_engine::LiveUserTurn,
        handlers::{
            agent::{accept_message, build_run_request, AcceptedMessage},
            chat::feedback::decode_live_send,
        },
    };
    let params = json!({"session_key":session, "channel":"gui:chat", "stream":true,
        "idempotency_key":"selection-attempt", "message":{"type":"workspace_feedback",
        "text":"Check A1", "selection":pick}});
    let (accepted, request) = PANEL_SHELL_ORIGIN
        .scope(
            Some(peer.clone()),
            with_verified_caller_identity(
                Some("operator".into()),
                Some(OWNER_USER_ID.into()),
                false,
                None,
                Some(OWNER_USER_ID.into()),
                async {
                    let mut foreign = params.clone();
                    foreign["project_id"] = json!("foreign");
                    assert!(decode_live_send(&foreign, sessions.clone()).await.is_err());
                    let (decoded, pending) =
                        decode_live_send(&params, sessions.clone()).await.unwrap();
                    let store: Arc<dyn SessionStore> = sessions.clone();
                    let request = build_run_request(
                        uuid::Uuid::new_v4().to_string(),
                        &key,
                        decoded.agent,
                        None,
                        Some(&store),
                        &Default::default(),
                    )
                    .await
                    .unwrap();
                    let accepted = accept_message(&request, &meta, None).unwrap();
                    assert!(accepted.message_id().is_some());
                    let pending = pending.unwrap();
                    assert!(AcceptedMessage::default()
                        .bind_feedback(pending, &request)
                        .await
                        .is_err());
                    let (_, pending) = decode_live_send(&params, sessions.clone()).await.unwrap();
                    let accepted = accepted
                        .bind_feedback(pending.unwrap(), &request)
                        .await
                        .unwrap();
                    assert!(accepted.message_id().is_none());
                    (accepted, request)
                },
            ),
        )
        .await;
    // The worker has no caller scope. Only this exact accepted turn can disclose cells.
    let marker = accepted
        .scope(async {
            let live = LiveUserTurn::bind(&request).unwrap();
            let mut changed = request.clone();
            changed.input.push('!');
            assert!(AcceptedMessage::check_queued_feedback(&changed)
                .await
                .is_err());
            assert!(AcceptedMessage::feedback_context(&changed, false)
                .await
                .is_err());
            assert!(AcceptedMessage::feedback_context(&request, true)
                .await
                .is_err());
            let (context, marker) = AcceptedMessage::feedback_context(&request, false)
                .await
                .unwrap();
            let read = context.unwrap();
            assert!(read().await.unwrap().contains("chosen"));
            let marker = marker.unwrap();
            assert_eq!(
                marker,
                json!({"type":"workspace_feedback", "selection":pick})
            );
            assert!(!marker.to_string().contains("chosen"));
            assert_eq!(request.input, "Check A1");
            assert!(!serde_json::to_string(&request.metadata)
                .unwrap()
                .contains("chosen"));
            assert!(AcceptedMessage::feedback_context(&request, false)
                .await
                .is_err());
            sessions
                .set_state(&key, SessionState::Stopped)
                .await
                .unwrap();
            assert!(read().await.is_none());
            sessions
                .set_state(&key, SessionState::Active)
                .await
                .unwrap();
            drop(live);
            assert!(read().await.is_none());
            marker
        })
        .await;
    assert!(matches!(
        AcceptedMessage::feedback_context(&request, false)
            .await
            .unwrap(),
        (None, None)
    ));
    for with_media in [false, true] {
        use crate::session::reduction::{reduce_recovery_run, RunDisposition};
        let path = dir.path().join(format!("seed-{with_media}.sqlite"));
        let snapshot = crate::orchestrator::harness_bridge::seed_selection_for_test(
            &path,
            &key,
            &request.run_id,
            &request.input,
            marker.clone(),
            with_media,
        )
        .await;
        let RunDisposition::Unanswered { user_seq, .. } =
            reduce_recovery_run(&snapshot).unwrap().disposition
        else {
            panic!("expected one unanswered turn");
        };
        assert_eq!(
            crate::gateway::resume_coordinator::selection_refusal(&snapshot.events, user_seq)
                .unwrap()
                .reason(),
            "workspace_feedback_requires_resubmission"
        );
    }
    let mut stale = pick.clone();
    stale.items[0].session_instance = "other".into();
    assert!(scoped(OWNER_USER_ID, stale).await.is_err());
    let mut partial = pick.clone();
    let mut invalid = pick.items[0].clone();
    invalid.revision = serde_json::from_value(json!("2")).unwrap();
    partial.items.push(invalid);
    assert!(scoped(OWNER_USER_ID, partial).await.is_err());
    sessions
        .set_state(&key, SessionState::Stopped)
        .await
        .unwrap();
    assert!(grant.lease.validate().is_ok());
    assert!(scoped(OWNER_USER_ID, pick.clone()).await.is_err());
    assert!(grant.resolve(&key, OWNER_USER_ID).await.is_err());
    sessions
        .set_state(&key, SessionState::Active)
        .await
        .unwrap();
    let active = scoped(OWNER_USER_ID, pick.clone()).await.unwrap();
    assert!(tree.revoke(&workbench::id()));
    assert!(active.resolve(&key, OWNER_USER_ID).await.is_err());
    assert!(scoped(OWNER_USER_ID, pick).await.is_err());
    host.close_and_await().await;
}
