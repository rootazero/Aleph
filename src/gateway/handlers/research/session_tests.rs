use super::*;
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};

#[tokio::test]
async fn research_get_does_not_revive_a_retired_session() {
    let dir = tempfile::tempdir().unwrap();
    let store = FileSessionStore::new(FileSessionStoreConfig {
        base_dir: dir.path().into(),
        ..Default::default()
    })
    .unwrap();
    let key = SessionKey::main("research-pin");
    let name = key.to_key_string();
    let initial = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal("alice")),
        store.get_or_create(&key),
    )
    .await
    .unwrap();
    let legacy = json!({"sources":[{"id":"one"}]});
    let projected = json!({"sources":[{"id":"one"}],"selection_source_ids":["one"]});
    let read = StudySession::observe(&store, &key, true).await.unwrap();
    let instance = store.workbench_instance(&key).await.unwrap();
    let finish = |now: &SessionMetadata, current: &str, allow| {
        read.disclose(
            None,
            projected.clone(),
            now,
            Some(&instance),
            Some(current),
            allow,
        )
        .result
    };
    assert_eq!(finish(&initial, &instance, true), Some(projected.clone()));
    assert_eq!(finish(&initial, &instance, false), Some(legacy.clone()));

    let old = StudySession::observe(&store, &key, false).await.unwrap();
    assert!(old.witness.is_none());
    assert_eq!(
        old.disclose(None, legacy.clone(), &initial, None, None, false)
            .result,
        Some(legacy.clone())
    );

    // Commit both transitions between capture and disclosure, without time-based races.
    let mut writer = store.lock_metadata(&name).await.unwrap();
    let meta = writer.existing_mut().unwrap();
    meta.owner_user_id = Some("bob".into());
    meta.scope_id = Some(
        crate::scope::ScopeAttribution::personal("bob")
            .scope
            .render(),
    );
    let changed = writer.commit().await.unwrap();
    let while_transferred = finish(&changed, &instance, true);
    let mut writer = store.lock_metadata(&name).await.unwrap();
    *writer.existing_mut().unwrap() = initial.clone();
    let restored = writer.commit().await.unwrap();
    assert_eq!(finish(&restored, &instance, true), Some(legacy));
    assert!(while_transferred.is_none());

    let fresh = StudySession::observe(&store, &key, true).await.unwrap();
    assert_eq!(
        fresh
            .disclose(
                None,
                projected.clone(),
                &restored,
                Some(&instance),
                Some(&instance),
                true
            )
            .result,
        Some(projected.clone())
    );
    store.delete_session(&key).await.unwrap();
    store.get_or_create(&key).await.unwrap();
    let mut writer = store.lock_metadata(&name).await.unwrap();
    *writer.existing_mut().unwrap() = initial.clone();
    let rebuilt = writer.commit().await.unwrap();
    let replacement = store.workbench_instance(&key).await.unwrap();
    assert_ne!(instance, replacement);
    let unavailable = StudySession {
        meta: initial.clone(),
        witness: None,
    };
    assert!(unavailable
        .disclose(
            None,
            projected.clone(),
            &rebuilt,
            Some(&instance),
            Some(&replacement),
            false
        )
        .result
        .is_none());
    assert!(fresh
        .disclose(
            None,
            projected,
            &rebuilt,
            Some(&instance),
            Some(&replacement),
            true
        )
        .result
        .is_none());
}

#[tokio::test]
async fn research_sqlite_preserves_details_without_a_retirement_witness() {
    use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
    let dir = tempfile::tempdir().unwrap();
    let store = SessionManager::new(SessionManagerConfig {
        db_path: dir.path().join("sessions.db"),
        ..Default::default()
    })
    .unwrap();
    let key = SessionKey::main("research-sqlite");
    let meta = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal("alice")),
        SessionStore::get_or_create(&store, &key),
    )
    .await
    .unwrap();
    let read = StudySession::observe(&store, &key, true).await.unwrap();
    assert!(read.witness.is_none());
    let instance = store.workbench_instance(&key).await.unwrap();
    let projected = json!({"sources":[{"id":"one"}],"selection_source_ids":["one"]});
    let result = read.disclose(
        None,
        projected,
        &meta,
        Some(&instance),
        Some(&instance),
        true,
    );
    assert_eq!(result.result, Some(json!({"sources":[{"id":"one"}]})));
}
