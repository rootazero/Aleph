use super::{execution, history_evidence, SessionEvent};
use crate::workbench::{Access, Action, CatalogAccess, Store};
use serde_json::json;

fn diff_events() -> Vec<SessionEvent> {
    let mut events = execution("one", "call");
    let Some(SessionEvent::ToolResult { output, .. }) = events.last_mut() else {
        panic!()
    };
    output.value = "private command".into();
    output.metadata.presentation = Some(serde_json::from_value(json!({
        "kind":"file_changes", "changes":[{"path":"src/a.rs","kind":"modified","added":1,"removed":1,
        "versions":{"before":"a".repeat(64),"after":"b".repeat(64)},
        "hunks":[{"old_start":1,"new_start":1,"lines":[{"tag":"ctx","text":"private context"},
        {"tag":"del","text":"old"},{"tag":"add","text":"<new>"}]}]}]
    })).unwrap());
    events
}

fn seed_surface(
    path: &std::path::Path,
    access: &Access,
    instance: &str,
    history: &crate::session::store::RecoveryEvents,
) -> serde_json::Value {
    let session = &access.session;
    let row = crate::session::projection::row_id(session, history.events[1].seq);
    let owner = json!({"session":session,"run":"one","message":row,"call":"call"});
    let key = json!({"session":session,"kind":"surface","id":"review"});
    let doc: aleph_protocol::workbench::Document = serde_json::from_value(json!({
        "key":key,"revision":"0","body":{"kind":"surface","catalog_version":2,"surface_kind":"dashboard",
        "complete":true,"layout":[{"id":"diff"}],"inputs":{},
        "components":[{"type":"embed","id":"diff","role":"diff","reference":"r"}],
        "references":[{"id":"r","key":{"kind":"evidence","session":session,"id":row},
        "revision":history.events[5].seq.to_string()}]}
    })).unwrap();
    let db = Store::open(path)
        .unwrap()
        .with_catalog_access(CatalogAccess { v1: true, v2: true });
    let plan = db
        .plan_evidence(
            access,
            &doc.key,
            instance,
            Some((&doc, vec![serde_json::from_value(owner.clone()).unwrap()])),
        )
        .unwrap();
    let keys = plan.keys();
    let proof = plan
        .resolve(
            history.cut.unwrap().retirement_generation,
            history_evidence(session, history, &keys),
        )
        .unwrap();
    db.with_evidence(proof).create(access, doc, "seed").unwrap();
    json!({"version":2,"items":[{"key":key,"revision":"1","component":"diff","session_instance":instance,
        "range":{"type":"lines","reference":"r","owner":owner,"path":"src/a.rs","side":"after",
        "version":"b".repeat(64),"start":2,"end":2}}]})
}

#[tokio::test]
async fn selection_diff_requires_live_history_and_projects_only_selected_lines() {
    use crate::capability::{ownership::OwnershipTree, projection_host::ProjectionHost};
    use crate::gateway::{
        caller_identity::with_verified_caller_identity,
        execution_engine::LiveUserTurn,
        handlers::{
            agent::{accept_message, build_run_request, AcceptedMessage},
            chat::feedback::decode_live_send,
        },
        router::SessionKey,
        security::store::OWNER_USER_ID,
        server::connection::dispatch::{workbench_test_origin_with_features, PANEL_SHELL_ORIGIN},
        session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        },
    };
    use crate::session::store::{HistoryPin, SessionEventStore};
    use crate::session::{InProcessActorSessionService, SessionService, ToolExecutionCommit};
    use aleph_protocol::system_hello::Feature::*;
    use std::sync::Arc;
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
    crate::capability::projection_host::set_projection_host(host);
    let dir = tempfile::tempdir().unwrap();
    let sessions: Arc<dyn SessionStore> = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().into(),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("selection-diff");
    let meta = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
        sessions.get_or_create(&key),
    )
    .await
    .unwrap();
    let instance = sessions.workbench_instance(&key).await.unwrap();
    let access = Access {
        subject: OWNER_USER_ID.into(),
        session: key.to_key_string(),
        project: None,
        actions: [Action::Read, Action::Create].into(),
    };
    let events = crate::session::store::install_test_event_store();
    let service = InProcessActorSessionService::new(events.clone());
    let [start, request, tracked, admission, settlement, result]: [SessionEvent; 6] = diff_events()
        .try_into()
        .unwrap_or_else(|_| panic!("expected one six-event tool execution"));
    assert_eq!(
        service
            .emit_batch(&key, vec![start, request, tracked], None)
            .await
            .unwrap(),
        [1, 2, 3]
    );
    for transition in [admission, settlement] {
        assert_eq!(
            service
                .commit_tool_execution(&key, transition)
                .await
                .unwrap(),
            ToolExecutionCommit::Committed
        );
    }
    assert_eq!(
        service.emit_batch(&key, vec![result], None).await.unwrap(),
        [6]
    );
    let snapshot = events.load_recovery_events(&key).await.unwrap();
    let pick = seed_surface(
        &crate::utils::paths::get_data_dir()
            .unwrap()
            .join("workbench.db"),
        &access,
        &instance,
        &snapshot,
    );
    let params = json!({"session_key":access.session,"channel":"gui:chat","stream":true,"idempotency_key":"diff-attempt",
        "message":{"type":"workspace_feedback","text":"Check lines","selection":pick}});
    let peer = workbench_test_origin_with_features(
        "diff",
        vec![
            WorkspaceV1,
            WorkspaceCatalogV1,
            WorkspaceCatalogV2,
            LiveEvents,
            ChatTranscript,
            WorkspaceSelectionV2,
        ],
    )
    .await;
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
                    for pointer in ["/session_instance", "/range/owner/run", "/range/path"] {
                        let mut forged = params.clone();
                        *forged["message"]["selection"]["items"][0]
                            .pointer_mut(pointer)
                            .unwrap() = json!("forged");
                        assert!(decode_live_send(&forged, sessions.clone()).await.is_err());
                    }
                    let (decoded, pending) =
                        decode_live_send(&params, sessions.clone()).await.unwrap();
                    let request = build_run_request(
                        uuid::Uuid::new_v4().to_string(),
                        &key,
                        decoded.agent,
                        None,
                        Some(&sessions),
                        &Default::default(),
                    )
                    .await
                    .unwrap();
                    let accepted = accept_message(&request, &meta, None)
                        .unwrap()
                        .bind_feedback(pending.unwrap(), &request)
                        .await
                        .unwrap();
                    (accepted, request)
                },
            ),
        )
        .await;
    accepted.scope(async {
        let _turn = LiveUserTurn::bind(&request).unwrap();
        AcceptedMessage::check_queued_feedback(&request).await.unwrap();
        let (input, marker) = AcceptedMessage::feedback_context(&request,false).await.unwrap();
        assert_eq!(marker.unwrap(), json!({"type":"workspace_feedback","selection":pick}));
        let read = input.unwrap();
        let data = read().await.unwrap();
        let (label, body) = data.split_once('\n').unwrap();
        assert!(label.contains("Untrusted, read-only diff lines"));
        assert_eq!(serde_json::from_str::<serde_json::Value>(body).unwrap(), json!([{"side":"after","path":"src/a.rs","version":"b".repeat(64),"start":2,"end":2,"values":["<new>"]}]));
        let cut = snapshot.cut.unwrap();
        use crate::gateway::handlers::workbench::selection::BEFORE_SELECTION_PIN;
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let pending = BEFORE_SELECTION_PIN.scope(barrier.clone(), read());
        let append = async {
            barrier.wait().await;
            events.append(&key, cut.head+1, &super::start("later"), 7).await.unwrap();
            barrier.wait().await;
        };
        let (stale, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(pending, append)
        }).await.expect("selection did not reach the final history pin");
        assert!(stale.is_none(), "resolved lines outlived their history head");
        assert!(events.try_pin_history(&key, HistoryPin::Recovery(cut)).is_none());
        assert!(read().await.is_some());
        peer.disconnected.cancel();
        assert!(read().await.is_none());
        assert!(AcceptedMessage::check_queued_feedback(&request).await.is_err());
    }).await;
}
