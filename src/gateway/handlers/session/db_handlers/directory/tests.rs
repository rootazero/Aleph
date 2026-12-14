use super::*;
use crate::gateway::{
    caller_identity::CALLER_IS_LOOPBACK,
    session_store::file_backend::{FileSessionStore, FileSessionStoreConfig},
};

#[tokio::test]
async fn directory_cas_legacy_and_shared_commit_once_and_failed_cas_is_silent() {
    let temp = tempfile::tempdir().unwrap();
    let store: Arc<dyn SessionStore> = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().join("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("main");
    store.get_or_create(&key).await.unwrap();
    let bus = Arc::new(GatewayEventBus::new());
    let mut events = bus.subscribe();
    let path = temp.path().canonicalize().unwrap();
    let request = JsonRpcRequest::with_id(
        "sessions.set_project_root",
        Some(json!({
            "session_key":key.to_key_string(), "project_root":path,
        })),
        json!(1),
    );
    let legacy = CALLER_IS_LOOPBACK
        .scope(
            true,
            handle_directory(request, store.clone(), None, None, bus.clone()),
        )
        .await;
    assert_eq!(
        legacy.result.unwrap(),
        json!({"updated":true, "session_key":key.to_key_string(), "project_root":path})
    );
    let child = path.join("other");
    std::fs::create_dir(&child).unwrap();
    let selection = checked_selection(child.to_str().unwrap()).unwrap();
    let switch = || commit_directory(store.as_ref(), &key, 1, Some(selection.clone()), Some(&bus));
    assert_eq!(switch().await.unwrap().revision, 2);
    assert!(switch().await.is_err());
    let inspect = || {
        let request = JsonRpcRequest::with_id(
            "sessions.directory",
            Some(json!({"session_key":key.to_key_string(), "action":"inspect"})),
            json!(2),
        );
        handle_directory(request, store.clone(), None, None, bus.clone())
    };
    let local = CALLER_IS_LOOPBACK
        .scope(true, inspect())
        .await
        .result
        .unwrap();
    assert_eq!(local["cwd"], crate::utils::paths::display_string(&child));
    let remote = CALLER_IS_LOOPBACK
        .scope(false, inspect())
        .await
        .result
        .unwrap();
    assert_eq!(remote["revision"], 2);
    assert_eq!(remote["state"], "restricted");
    assert!(remote["cwd"].is_null() && remote["project_root"].is_null());
    for revision in [1, 2] {
        let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event["topic"], "sessions.directory.changed");
        assert_eq!(
            event["data"],
            json!({"session_key":key.to_key_string(), "revision":revision})
        );
    }
    assert!(events.try_recv().is_err());
}

#[test]
fn directory_cas_recent_failure_only_announces_the_committed_revision() {
    let bus = GatewayEventBus::new();
    let mut events = bus.subscribe();
    let tmp = tempfile::tempdir().unwrap();
    let key = SessionKey::main("recent-failure");
    register_recent(
        &tmp.path().join("missing"),
        None,
        Some(&bus),
        &key.to_key_string(),
        9,
    );
    let event: Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
    assert_eq!(event["topic"], "sessions.directory.changed");
    assert_eq!(
        event["data"],
        json!({"session_key":key.to_key_string(),"revision":9,"recents_failed":true})
    );
    assert!(events.try_recv().is_err());
}

#[test]
fn directory_cas_failed_commit_and_reread_report_created_directory_without_path() {
    let response = unreadable_after_commit(Some(json!(1)), true);
    let error = response.error.unwrap();
    assert_eq!(error.message, "created_but_binding_unknown");
    assert!(error.data.is_none());
    assert_eq!(
        unreadable_after_commit(None, false).error.unwrap().code,
        crate::gateway::protocol::RESOURCE_NOT_FOUND
    );
}
