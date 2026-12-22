use super::*;
use crate::gateway::router::DmScope;
use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use crate::scope::{with_scope, ScopeAttribution, ScopeId};
use std::sync::Arc;
use tempfile::TempDir;

fn file(temp: &TempDir) -> Arc<dyn SessionStore> {
    Arc::new(file_store(temp))
}

fn file_store(temp: &TempDir) -> FileSessionStore {
    FileSessionStore::new(FileSessionStoreConfig {
        base_dir: temp.path().to_owned(),
        ..Default::default()
    })
    .unwrap()
}

fn sqlite(temp: &TempDir) -> Arc<dyn SessionStore> {
    Arc::new(
        SessionManager::new(SessionManagerConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        })
        .unwrap(),
    )
}

#[tokio::test]
async fn generic_patches_cannot_claim_desktop_origin_or_replace_a_binding() {
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = SessionKey::main("main");
        store.get_or_create(&key).await.unwrap();
        let patch = SessionPatch {
            label: Some("forged".into()),
            metadata: Some(
                serde_json::json!({"chat_binding": {"origin":"desktop","agent_id":"other","revision":1}}),
            ),
            ..Default::default()
        };
        let desktop = create(store.as_ref()).await;
        for target in [&key, &desktop] {
            assert!(!store.patch_session(target, &patch).await.unwrap());
            assert!(!store
                .patch_session_if_model_pin_generation_newer(target, &patch, 1)
                .await
                .unwrap());
            assert_eq!(
                store.get_metadata(target).await.unwrap().unwrap().label,
                None
            );
        }
        assert_eq!(store.chat_binding(&key).await.unwrap(), None);
        assert_eq!(
            store.chat_binding(&desktop).await.unwrap(),
            Some(binding("main", 0))
        );
    }
}

async fn create(store: &dyn SessionStore) -> SessionKey {
    with_scope(Some(ScopeAttribution::personal("alice")), async {
        store
            .create_desktop_chat(DesktopChat::new("main").unwrap())
            .await
            .unwrap()
    })
    .await
}

fn switch(key: &SessionKey, agent: &str, revision: u64, id: &str) -> SwitchAgent {
    SwitchAgent {
        session_key: key.to_key_string(),
        agent_id: agent.into(),
        expected_revision: revision,
        request_id: id.into(),
    }
}

fn binding(agent: &str, revision: u64) -> AgentBinding {
    AgentBinding {
        agent_id: agent.into(),
        revision,
        blocked: None,
    }
}

#[test]
fn desktop_keys_round_trip_without_aliasing_reserved_or_legacy_keys() {
    for kind in [
        "desktop",
        "desktop-chat",
        "desktop.old",
        "desktop.abc",
        "desktop.01_A",
    ] {
        let wire = format!("agent:main:{kind}:s2");
        assert!(
            matches!(SessionKey::parse(&wire), Some(SessionKey::Task { task_type, task_id, .. }) if task_type == kind && task_id == "s2")
        );
    }
    let mut keys = std::collections::HashSet::new();
    for id in [
        "main",
        "peer",
        "dm",
        "subagent",
        "ephemeral",
        "s1",
        "a:b",
        "a-b",
        "a/b",
        "a_b",
    ] {
        let key = SessionKey::desktop_chat("main", id);
        let wire = key.to_key_string();
        assert!(keys.insert(wire.clone()));
        assert_eq!(SessionKey::parse(&wire), Some(key.clone()));
        assert_eq!(
            SessionKey::parse(&key.with_epoch(2).to_key_string()),
            Some(key.clone().with_epoch(2))
        );
        assert_eq!(
            serde_json::from_value::<SessionKey>(serde_json::to_value(&key).unwrap()).unwrap(),
            key
        );
        assert_ne!(key, SessionKey::main("main"));
        assert_ne!(
            key,
            SessionKey::project_room("main", wire.split(':').next_back().unwrap())
        );
        assert_ne!(key, SessionKey::peer("main", id));
    }
}

#[test]
fn desktop_epochs_leave_hex_task_keys_unchanged() {
    for kind in ["desktop.61", "desktop.30313233343536373839616263646566"] {
        for task_id in ["s0", "s02", "s2"] {
            let wire = format!("agent:main:{kind}:{task_id}");
            let task = SessionKey::parse(&wire).unwrap();
            assert!(matches!(&task, SessionKey::Task { .. }), "{wire}");
            assert_eq!(task.to_key_string(), wire);
        }
    }
    for suffix in ["s0", "s02", "s+2", "s4294967296"] {
        assert!(SessionKey::parse(&format!("agent:main:desktop:chat:61:{suffix}")).is_none());
    }
}

#[tokio::test]
async fn desktop_epoch_lookup_ignores_legacy_tasks_and_never_grants_origin() {
    let key = SessionKey::desktop_chat("main", "a");
    let next = key.with_epoch(2);
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let legacy = SessionKey::parse("agent:main:desktop.61:s7").unwrap();
        store.get_or_create(&legacy).await.unwrap();
        store.get_or_create(&next).await.unwrap();
        assert_eq!(
            store
                .get_current_epoch(&key.base_key_pattern())
                .await
                .unwrap(),
            2
        );
        assert_eq!(key.to_key_string(), "agent:main:desktop.61");
        assert_eq!(next.to_key_string(), "agent:main:desktop:chat:61:s2");
        assert_eq!(SessionKey::parse(&next.to_key_string()), Some(next.clone()));
        assert_eq!(store.chat_binding(&next).await.unwrap(), None);
        assert!(matches!(
            store
                .switch_chat_agent(&switch(&next, "work", 0, "x"))
                .await,
            Err(SessionStoreError::Unsupported)
        ));
    }
}

#[tokio::test]
async fn aliased_metadata_patch_cannot_revert_a_confirmed_switch() {
    let temp = TempDir::new().unwrap();
    let store = file_store(&temp);
    let key = create(&store).await;
    let wire = key.to_key_string();
    let alias = wire.replace("desktop.", "DESKTOP.");
    // Model case-insensitive resolution on every platform using the same physical file.
    let path = file_backend::session_dir_for(temp.path(), &wire).join("metadata.json");
    let locks = file_backend::meta::MetaLocks::new();
    let stale = locks.lock(&alias, path).await;
    let first = switch(&key, "work", 0, "first");
    assert_eq!(
        store.switch_chat_agent(&first).await.unwrap(),
        binding("work", 1)
    );
    if let Ok(mut guard) = stale {
        guard.existing_mut().unwrap().label = Some("stale".into());
        guard.commit().await.unwrap();
    }
    drop(store);
    let reopened = file(&temp);
    assert_eq!(
        reopened.chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
    assert_eq!(
        reopened.get_metadata(&key).await.unwrap().unwrap().label,
        None
    );
    assert_eq!(
        reopened.switch_chat_agent(&first).await.unwrap(),
        binding("work", 1)
    );
}

#[tokio::test]
async fn sqlite_export_leaves_unclaimed_messages_in_the_source_and_continues() {
    let temp = TempDir::new().unwrap();
    let db = temp.path().join("sessions.db");
    let source = sqlite(&temp);
    let first = SessionKey::main("first");
    let last = SessionKey::main("last");
    let orphan = SessionKey::ephemeral("child");
    let unrelated = SessionKey::main("file-only");
    source.get_or_create(&first).await.unwrap();
    source.get_or_create(&last).await.unwrap();
    drop(source);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.pragma_update(None, "foreign_keys", false).unwrap();
    for (key, text) in [
        (&first, "before"),
        (&orphan, "unclaimed"),
        (&unrelated, "no source identity"),
        (&last, "after"),
    ] {
        conn.execute(
            "INSERT INTO messages (session_key, role, content, timestamp) VALUES (?1, 'user', ?2, 1700000000)",
            rusqlite::params![key.to_key_string(), text],
        ).unwrap();
    }
    let dest = file_store(&temp);
    dest.get_or_create(&unrelated).await.unwrap();
    assert_eq!(
        migration::export_legacy_messages_from(&db, &dest)
            .await
            .unwrap(),
        2
    );
    assert!(temp.path().join(".migrated_from_sqlite").is_file());
    let reopened = file(&temp);
    for (key, text) in [(&first, "before"), (&last, "after")] {
        let history = reopened.get_history(key, None).await.unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].content, text);
    }
    assert!(reopened.get_metadata(&orphan).await.unwrap().is_none());
    assert!(reopened
        .get_history(&unrelated, None)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        conn.query_row(
            "SELECT content FROM messages WHERE session_key = ?1",
            [orphan.to_key_string()],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        "unclaimed"
    );
}

#[tokio::test]
async fn sqlite_export_preserves_personal_binding_and_receipts_across_retries() {
    let temp = TempDir::new().unwrap();
    let db = temp.path().join("sessions.db");
    let source = sqlite(&temp);
    let key = create(source.as_ref()).await;
    let first = switch(&key, "work", 0, "first");
    source.switch_chat_agent(&first).await.unwrap();
    let other = create(source.as_ref()).await;
    let ownerless = create(source.as_ref()).await;
    drop(source);
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute(
        "UPDATE sessions SET chat_binding=(SELECT chat_binding FROM sessions WHERE key=?1) WHERE key=?2",
        [key.to_key_string(), other.to_key_string()],
    ).unwrap();
    conn.execute(
        "UPDATE sessions SET owner_user_id=NULL WHERE key=?1",
        [ownerless.to_key_string()],
    )
    .unwrap();
    drop(conn);
    // Interrupt after the records land but before migration can be marked complete.
    let marker = temp.path().join(".migrated_from_sqlite");
    std::fs::create_dir(&marker).unwrap();
    assert!(
        migration::export_legacy_messages_from(&db, &file_store(&temp))
            .await
            .is_err()
    );
    std::fs::remove_dir(marker).unwrap();
    let reopened = file(&temp);
    let meta = reopened.get_metadata(&key).await.unwrap().unwrap();
    assert_eq!(meta.owner_user_id.as_deref(), Some("alice"));
    assert_eq!(meta.scope_id.as_deref(), Some("personal:alice"));
    assert_eq!(reopened.chat_binding(&other).await.unwrap(), None);
    assert_eq!(reopened.chat_binding(&ownerless).await.unwrap(), None);
    assert_eq!(
        reopened.chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
    assert_eq!(
        reopened.switch_chat_agent(&first).await.unwrap(),
        binding("work", 1)
    );
    let second = switch(&key, "next", 1, "second");
    reopened.switch_chat_agent(&second).await.unwrap();
    drop(reopened);
    migration::export_legacy_messages_from(&db, &file_store(&temp))
        .await
        .unwrap();
    let retried = file(&temp);
    assert_eq!(
        retried.switch_chat_agent(&first).await.unwrap(),
        binding("work", 1)
    );
    assert_eq!(
        retried.switch_chat_agent(&second).await.unwrap(),
        binding("next", 2)
    );
    assert_eq!(
        retried.chat_binding(&key).await.unwrap(),
        Some(binding("next", 2))
    );
}

async fn interrupted_export(temp: &TempDir) -> SessionKey {
    let source = sqlite(temp);
    let key = create(source.as_ref()).await;
    source
        .switch_chat_agent(&switch(&key, "work", 0, "first"))
        .await
        .unwrap();
    drop(source);
    let marker = temp.path().join(".migrated_from_sqlite");
    std::fs::create_dir(&marker).unwrap();
    assert!(migration::export_legacy_messages_from(
        &temp.path().join("sessions.db"),
        &file_store(temp)
    )
    .await
    .is_err());
    std::fs::remove_dir(marker).unwrap();
    assert_eq!(
        file(temp).chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
    key
}

#[tokio::test]
async fn sqlite_retry_cannot_publish_an_interrupted_marker() {
    let temp = TempDir::new().unwrap();
    let key = interrupted_export(&temp).await;
    let marker = temp.path().join(".migrated_from_sqlite");
    let result = crate::utils::atomic_write::INTERRUPT_BEFORE_RENAME
        .scope(
            marker.clone(),
            migration::export_legacy_messages_from(
                &temp.path().join("sessions.db"),
                &file_store(&temp),
            ),
        )
        .await;
    assert!(result.is_err());
    assert!(!marker.exists());
    assert_eq!(
        file(&temp).chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
}

#[tokio::test]
async fn sqlite_retry_refuses_incomplete_history_or_another_owner() {
    for change in [
        "UPDATE sessions SET chat_binding=json_set(chat_binding, '$.receipts', json('[]'))",
        "UPDATE sessions SET owner_user_id='bob', scope_id='personal:bob'",
        "UPDATE sessions SET chat_binding=NULL",
    ] {
        let temp = TempDir::new().unwrap();
        let key = interrupted_export(&temp).await;
        let db = temp.path().join("sessions.db");
        rusqlite::Connection::open(&db)
            .unwrap()
            .execute_batch(change)
            .unwrap();
        assert!(
            migration::export_legacy_messages_from(&db, &file_store(&temp))
                .await
                .is_err(),
            "{change}"
        );
        assert!(!temp.path().join(".migrated_from_sqlite").exists());
        assert_eq!(
            file(&temp)
                .switch_chat_agent(&switch(&key, "work", 0, "first"))
                .await
                .unwrap(),
            binding("work", 1)
        );
    }
}

#[tokio::test]
async fn timestamp_repair_preserves_the_binding_and_receipts() {
    let temp = TempDir::new().unwrap();
    let key = interrupted_export(&temp).await;
    let path =
        file_backend::session_dir_for(temp.path(), &key.to_key_string()).join("metadata.json");
    let mut doc: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    doc["last_active_at"] = 1_785_082_006_020_i64.into();
    std::fs::write(path, serde_json::to_vec(&doc).unwrap()).unwrap();
    assert_eq!(
        migration::repair_session_metadata(temp.path())
            .await
            .timestamps_normalized,
        1
    );
    let store = file(&temp);
    assert_eq!(
        store.chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
    assert_eq!(
        store
            .switch_chat_agent(&switch(&key, "work", 0, "first"))
            .await
            .unwrap(),
        binding("work", 1)
    );
}

#[tokio::test]
async fn sqlite_retry_imports_newer_receipts_atomically_without_replacing_file_metadata() {
    let temp = TempDir::new().unwrap();
    let key = interrupted_export(&temp).await;
    let db = temp.path().join("sessions.db");
    let first = switch(&key, "work", 0, "first");
    let second = switch(&key, "next", 1, "second");
    sqlite(&temp).switch_chat_agent(&second).await.unwrap();
    file(&temp)
        .patch_session(
            &key,
            &SessionPatch {
                label: Some("local".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let dir = file_backend::session_dir_for(temp.path(), &key.to_key_string());
    let store = file_store(&temp);
    let result = crate::utils::atomic_write::INTERRUPT_BEFORE_RENAME
        .scope(
            dir.join("metadata.json"),
            migration::export_legacy_messages_from(&db, &store),
        )
        .await;
    assert!(result.is_err(), "interrupted binding import must fail");
    assert!(!temp.path().join(".migrated_from_sqlite").exists());
    assert_eq!(
        file(&temp).chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
    migration::export_legacy_messages_from(&db, &file_store(&temp))
        .await
        .unwrap();
    let reopened = file(&temp);
    assert_eq!(
        reopened.chat_binding(&key).await.unwrap(),
        Some(binding("next", 2))
    );
    assert_eq!(
        reopened.switch_chat_agent(&first).await.unwrap(),
        binding("work", 1)
    );
    assert_eq!(
        reopened.switch_chat_agent(&second).await.unwrap(),
        binding("next", 2)
    );
    assert_eq!(
        reopened
            .get_metadata(&key)
            .await
            .unwrap()
            .unwrap()
            .label
            .as_deref(),
        Some("local")
    );
    assert!(temp.path().join(".migrated_from_sqlite").is_file());
}

#[tokio::test]
async fn sqlite_retry_rejects_divergent_receipts_even_when_both_agents_match() {
    for advance_source in [false, true] {
        let temp = TempDir::new().unwrap();
        let key = interrupted_export(&temp).await;
        let a = switch(&key, "same", 1, "source");
        let b = switch(&key, "same", 1, "file");
        sqlite(&temp).switch_chat_agent(&a).await.unwrap();
        file(&temp).switch_chat_agent(&b).await.unwrap();
        if advance_source {
            sqlite(&temp)
                .switch_chat_agent(&switch(&key, "later", 2, "more"))
                .await
                .unwrap();
        }
        let err = migration::export_legacy_messages_from(
            &temp.path().join("sessions.db"),
            &file_store(&temp),
        )
        .await
        .unwrap_err();
        assert!(err
            .to_string()
            .contains("divergent or non-overlapping chat binding receipts"));
        assert!(!temp.path().join(".migrated_from_sqlite").exists());
        assert_eq!(
            file(&temp).switch_chat_agent(&b).await.unwrap(),
            binding("same", 2)
        );
        assert_eq!(
            sqlite(&temp).switch_chat_agent(&a).await.unwrap(),
            binding("same", 2)
        );
    }
}

#[tokio::test]
async fn sqlite_retry_requires_an_overlap_in_bounded_receipts() {
    let temp = TempDir::new().unwrap();
    let key = interrupted_export(&temp).await;
    let source = sqlite(&temp);
    for rev in 1..=32 {
        source
            .switch_chat_agent(&switch(&key, "next", rev, &format!("id-{rev}")))
            .await
            .unwrap();
    }
    drop(source);
    assert!(migration::export_legacy_messages_from(
        &temp.path().join("sessions.db"),
        &file_store(&temp)
    )
    .await
    .is_err());
    assert!(!temp.path().join(".migrated_from_sqlite").exists());
    assert_eq!(
        file(&temp).chat_binding(&key).await.unwrap(),
        Some(binding("work", 1))
    );
    assert_eq!(
        sqlite(&temp).chat_binding(&key).await.unwrap(),
        Some(binding("next", 33))
    );
}

#[tokio::test]
async fn legacy_export_without_binding_columns_never_infers_origin() {
    let temp = TempDir::new().unwrap();
    let db = temp.path().join("sessions.db");
    let source = sqlite(&temp);
    let key = create(source.as_ref()).await;
    drop(source);
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "ALTER TABLE sessions DROP COLUMN chat_binding;
         ALTER TABLE sessions DROP COLUMN scope_id;
         ALTER TABLE sessions DROP COLUMN owner_user_id;",
        )
        .unwrap();
    migration::export_legacy_messages_from(&db, &file_store(&temp))
        .await
        .unwrap();
    let reopened = file(&temp);
    let meta = reopened.get_metadata(&key).await.unwrap().unwrap();
    assert_eq!(meta.owner_user_id, None);
    assert_eq!(meta.scope_id, None);
    assert_eq!(reopened.chat_binding(&key).await.unwrap(), None);
    assert!(matches!(
        reopened
            .switch_chat_agent(&switch(&key, "work", 0, "x"))
            .await,
        Err(SessionStoreError::Unsupported)
    ));
}

#[tokio::test]
async fn only_personal_core_creation_can_establish_origin() {
    assert!(DesktopChat::new("main").is_err());
    with_scope(
        Some(ScopeAttribution {
            owner_user_id: "alice".into(),
            scope: ScopeId::Project("p-x".into()),
        }),
        async {
            assert!(DesktopChat::new("main").is_err());
        },
    )
    .await;
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        for key in [
            SessionKey::main("main"),
            SessionKey::main("main").with_epoch(5),
            SessionKey::project_room("main", "p-x"),
            SessionKey::desktop_chat("main", "untrusted"),
        ] {
            store.get_or_create(&key).await.unwrap();
            store
                .set_source_channel(&key, "gui:chat", None)
                .await
                .unwrap();
            assert_eq!(store.chat_binding(&key).await.unwrap(), None);
            assert!(matches!(
                store.switch_chat_agent(&switch(&key, "work", 0, "x")).await,
                Err(SessionStoreError::Unsupported)
            ));
            assert_eq!(store.chat_binding(&key).await.unwrap(), None);
        }
        let channel = SessionKey::dm("main", "telegram", "alice", DmScope::Main);
        let current = || async {
            channel.with_epoch(
                store
                    .get_current_epoch(&channel.base_key_pattern())
                    .await
                    .unwrap(),
            )
        };
        let channel_key_before = current().await;
        let key = create(store.as_ref()).await;
        assert_ne!(key, create(store.as_ref()).await);
        assert_eq!(
            store.chat_binding(&key).await.unwrap(),
            Some(binding("main", 0))
        );
        assert_eq!(
            store
                .switch_chat_agent(&switch(&key, "work", 0, "first"))
                .await
                .unwrap(),
            binding("work", 1)
        );
        let channel_key_after = current().await;
        assert_eq!(channel_key_after, channel_key_before);
        assert_eq!(channel_key_after, SessionKey::main("main").with_epoch(5));
        assert_eq!(store.chat_binding(&channel_key_after).await.unwrap(), None);
        let rows = store
            .list_sessions(SessionFilter {
                owner_visible_to: Some("alice".into()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(rows.len(), 2);
        assert!(rows.iter().any(|row| row.key == key.to_key_string()
            && row.agent_id == "main"
            && row.owner_user_id.as_deref() == Some("alice")));
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 3)]
async fn concurrent_switches_have_one_winner_and_preserve_metadata_across_reopen() {
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = create(store.as_ref()).await;
        let barrier = Arc::new(tokio::sync::Barrier::new(3));
        let compete = |agent| {
            let change = switch(&key, agent, 0, agent);
            let barrier = barrier.clone();
            let store = store.clone();
            tokio::spawn(async move {
                barrier.wait().await;
                let result = store.switch_chat_agent(&change).await;
                (change, result)
            })
        };
        let left = compete("left");
        let right = compete("right");
        barrier.wait().await;
        assert!(store
            .patch_session(
                &key,
                &SessionPatch {
                    label: Some("kept".into()),
                    metadata: Some(serde_json::json!({"unrelated":true})),
                    ..Default::default()
                }
            )
            .await
            .unwrap());
        let results = [left.await.unwrap(), right.await.unwrap()];
        assert_eq!(results.iter().filter(|(_, r)| r.is_ok()).count(), 1);
        assert!(results.iter().any(|(_, r)| matches!(
            r,
            Err(SessionStoreError::ChatBindingConflict { current: 1 })
        )));
        let (winner, first_receipt) = results
            .into_iter()
            .find_map(|(req, res)| res.ok().map(|r| (req, r)))
            .unwrap();
        assert_eq!(first_receipt, binding(&winner.agent_id, 1));
        drop(store);
        let reopened = open(&temp);
        let meta = reopened.get_metadata(&key).await.unwrap().unwrap();
        assert_eq!(meta.label.as_deref(), Some("kept"));
        assert_eq!(meta.identity_meta.unwrap().custom["unrelated"], true);
        assert_eq!(
            reopened.chat_binding(&key).await.unwrap(),
            Some(first_receipt.clone())
        );
        assert_eq!(
            reopened.switch_chat_agent(&winner).await.unwrap(),
            first_receipt
        );
        for change in [
            switch(&key, "other", 0, &winner.request_id),
            switch(&key, &winner.agent_id, 1, &winner.request_id),
        ] {
            assert!(matches!(
                reopened.switch_chat_agent(&change).await,
                Err(SessionStoreError::ChatBindingConflict { current: 1 })
            ));
            assert_eq!(
                reopened.chat_binding(&key).await.unwrap(),
                Some(first_receipt.clone())
            );
        }
        reopened
            .switch_chat_agent(&switch(&key, "third", 1, "next"))
            .await
            .unwrap();
        assert_eq!(
            reopened.switch_chat_agent(&winner).await.unwrap(),
            first_receipt
        );
        assert_eq!(
            reopened.chat_binding(&key).await.unwrap(),
            Some(binding("third", 2))
        );
    }
}

#[tokio::test]
async fn expired_replay_must_reread_instead_of_switching_again() {
    for open in [file, sqlite] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = create(store.as_ref()).await;
        for rev in 0..=32 {
            let agent = if rev % 2 == 0 { "work" } else { "main" };
            store
                .switch_chat_agent(&switch(&key, agent, rev, &rev.to_string()))
                .await
                .unwrap();
        }
        assert!(matches!(
            store.switch_chat_agent(&switch(&key, "work", 0, "0")).await,
            Err(SessionStoreError::ChatBindingConflict { current: 33 })
        ));
        assert_eq!(
            store.chat_binding(&key).await.unwrap(),
            Some(binding("work", 33))
        );
    }
}

#[tokio::test]
async fn failed_write_leaves_the_previous_binding_and_replay_log_intact() {
    for (open, is_file) in [
        (file as fn(&TempDir) -> Arc<dyn SessionStore>, true),
        (sqlite, false),
    ] {
        let temp = TempDir::new().unwrap();
        let store = open(&temp);
        let key = create(store.as_ref()).await;
        let first = switch(&key, "one", 0, "first");
        store.switch_chat_agent(&first).await.unwrap();
        let second = switch(&key, "two", 1, "second");
        let result = if is_file {
            let dir = file_backend::session_dir_for(temp.path(), &key.to_key_string());
            crate::utils::atomic_write::INTERRUPT_BEFORE_RENAME
                .scope(dir.join("metadata.json"), store.switch_chat_agent(&second))
                .await
        } else {
            let conn = rusqlite::Connection::open(temp.path().join("sessions.db")).unwrap();
            conn.execute_batch("CREATE TRIGGER interrupt_switch AFTER UPDATE ON sessions BEGIN SELECT RAISE(FAIL, 'interrupted'); END;").unwrap();
            store.switch_chat_agent(&second).await
        };
        assert!(matches!(result, Err(SessionStoreError::DatabaseError(_))));
        drop(store);
        let reopened = open(&temp);
        assert_eq!(
            reopened.chat_binding(&key).await.unwrap(),
            Some(binding("one", 1))
        );
        assert_eq!(
            reopened.switch_chat_agent(&first).await.unwrap(),
            binding("one", 1)
        );
        if !is_file {
            let conn = rusqlite::Connection::open(temp.path().join("sessions.db")).unwrap();
            conn.execute_batch("DROP TRIGGER interrupt_switch").unwrap();
        }
        assert_eq!(
            reopened.switch_chat_agent(&second).await.unwrap(),
            binding("two", 2)
        );
        drop(reopened);
        let committed = open(&temp);
        assert_eq!(
            committed.chat_binding(&key).await.unwrap(),
            Some(binding("two", 2))
        );
        assert_eq!(
            committed.switch_chat_agent(&second).await.unwrap(),
            binding("two", 2)
        );
    }
}
