//! Integration test: simulate actor/Harness crash, verify wake() recovers state.
//!
//! Phase 1 Task 8 of the managed-agents refactor. Exercises the full public
//! `SessionService` surface end-to-end against the real SQLite-backed store.

use std::sync::Arc;

use alephcore::routing::session_key::SessionKey;
use alephcore::session::events::{now_ms, MessageContent, SessionEvent, TurnTrigger};
use alephcore::session::store::{migrate_add_session_events, SqliteEventStore};
use alephcore::session::{InProcessActorSessionService, SessionEventStore, SessionService};

async fn fresh_service() -> InProcessActorSessionService {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store: Arc<dyn SessionEventStore> = Arc::new(SqliteEventStore::new(conn));
    InProcessActorSessionService::new(store)
}

#[tokio::test]
async fn crash_then_wake_then_continue() {
    let svc = fresh_service().await;
    let id = SessionKey::ephemeral("crash-recover");
    let tid = uuid::Uuid::new_v4();

    // 1. Run a few events normally.
    svc.emit_event(
        &id,
        SessionEvent::TurnStarted {
            turn_id: tid,
            trigger: TurnTrigger::UserMessage,
            at: now_ms(),
        },
    )
    .await
    .unwrap();
    svc.emit_event(
        &id,
        SessionEvent::UserMessage {
            turn_id: tid,
            content: MessageContent {
                text: "hi".into(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            at: now_ms(),
            synthetic: false,
            author_user_id: None,
        },
    )
    .await
    .unwrap();

    // 2. Simulate crash: detach forcefully (mimics Harness dropping its sender).
    svc.detach(&id).await.unwrap();

    // 3. Wake should bring the session back — new actor, replay from SQLite.
    let handle = svc.wake(&id).await.unwrap();
    // Two emitted events + SessionWoken marker.
    assert_eq!(handle.head_seq, 3);

    // 4. Post-wake emission continues with correct seq.
    let seq = svc
        .emit_event(
            &id,
            SessionEvent::AssistantMessage {
                turn_id: tid,
                content: MessageContent {
                    text: "hello back".into(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                usage: None,
                at: now_ms(),
                model: None,
                model_provider: None,
                model_generation: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(seq, 4);

    // 5. get_events returns all 4 in order.
    let events = svc.get_events(&id, None, None).await.unwrap();
    assert_eq!(events.len(), 4);
    let types: Vec<_> = events
        .iter()
        .map(|r| match &r.event {
            SessionEvent::TurnStarted { .. } => "turn_started",
            SessionEvent::UserMessage { .. } => "user_message",
            SessionEvent::SessionWoken { .. } => "session_woken",
            SessionEvent::AssistantMessage { .. } => "assistant_message",
            _ => "other",
        })
        .collect();
    assert_eq!(
        types,
        vec![
            "turn_started",
            "user_message",
            "session_woken",
            "assistant_message"
        ]
    );
}

#[tokio::test]
async fn two_sessions_are_independent() {
    let svc = fresh_service().await;
    let s1 = SessionKey::ephemeral("s1");
    let s2 = SessionKey::ephemeral("s2");
    let tid = uuid::Uuid::new_v4();

    let e = |at: i64| SessionEvent::TurnStarted {
        turn_id: tid,
        trigger: TurnTrigger::UserMessage,
        at,
    };

    svc.emit_event(&s1, e(now_ms())).await.unwrap();
    svc.emit_event(&s1, e(now_ms())).await.unwrap();
    svc.emit_event(&s2, e(now_ms())).await.unwrap();

    let h1 = svc.attach(s1.clone()).await.unwrap();
    let h2 = svc.attach(s2.clone()).await.unwrap();
    assert_eq!(h1.head_seq, 2);
    assert_eq!(h2.head_seq, 1);
}

#[tokio::test]
async fn retire_record_uses_full_then_restores_normal_for_the_next_append() {
    use alephcore::session::events::Durability;
    use alephcore::utils::sqlite_open::open_sqlite_safe;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sessions.db");
    let conn = open_sqlite_safe(&path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    conn.execute_batch(
        "CREATE TABLE durability_samples(level INTEGER);
         CREATE TEMP TRIGGER sample_append AFTER INSERT ON session_events BEGIN
            INSERT INTO durability_samples SELECT synchronous FROM pragma_synchronous;
         END;
         CREATE TEMP TRIGGER sample_retirement AFTER UPDATE OF retired_at ON session_events BEGIN
            INSERT INTO durability_samples SELECT synchronous FROM pragma_synchronous;
         END;",
    )
    .unwrap();
    let store = SqliteEventStore::new(conn);
    let id = SessionKey::ephemeral("single-retirement");
    for seq in 1..=2 {
        let at = now_ms();
        let event = SessionEvent::TurnStarted {
            turn_id: uuid::Uuid::new_v4(),
            trigger: TurnTrigger::UserMessage,
            at,
        };
        store
            .append_batch(&id, seq, &[(event, at)], None, Durability::Normal)
            .await
            .unwrap();
        if seq == 1 {
            assert!(store.retire_record(&id, seq).await.unwrap());
        }
    }
    drop(store);
    let conn = open_sqlite_safe(&path).unwrap();
    let levels = conn
        .prepare("SELECT level FROM durability_samples ORDER BY rowid")
        .unwrap()
        .query_map([], |r| r.get::<_, i64>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(levels, [1, 2, 1]);
    assert!(SqliteEventStore::new(conn)
        .is_retired(&id, 1)
        .await
        .unwrap());
}

#[cfg(unix)]
#[test]
fn raw_cleanup_survives_cache_failure_without_replica_registration() {
    run_unregistered_cleanup("cache");
}

#[cfg(unix)]
#[test]
fn raw_cleanup_removes_unreadable_results_on_full_reset() {
    run_unregistered_cleanup("corrupt");
}

#[cfg(unix)]
#[test]
fn raw_cleanup_full_reset_clears_interrupted_structured_output() {
    run_unregistered_cleanup("interrupted");
}

#[cfg(unix)]
fn run_unregistered_cleanup(case: &str) {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path().canonicalize().unwrap();
    let result = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--ignored",
            "--exact",
            "unregistered_cleanup_worker",
            "--nocapture",
        ])
        .env("CLEANUP_CASE", case)
        .env("HOME", &home)
        .env("ALEPH_HOME", &home)
        .output()
        .unwrap();
    assert!(
        result.status.success(),
        "{}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "isolates the process-wide artifact store"]
async fn unregistered_cleanup_worker() {
    use alephcore::{
        session::events::{ToolOutput, ToolOutputMetadata, ToolResultSource},
        tools::result_store::{set_global_tool_result_store, ToolResultStore},
    };
    let home = std::path::PathBuf::from(std::env::var_os("ALEPH_HOME").unwrap());
    let cache = Arc::new(ToolResultStore::with_dir_for_tests(home.join("cache")));
    set_global_tool_result_store(cache.clone());
    let path = home.join("sessions.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    migrate_add_session_events(&conn).unwrap();
    let store = SqliteEventStore::new(conn);
    if std::env::var("CLEANUP_CASE").unwrap() == "interrupted" {
        use alephcore::{
            providers::message::value_as_model_text,
            tools::result_processing::{apply_result_budget, RecoveryTools},
        };
        let id = SessionKey::ephemeral("interrupted");
        let blobs = ToolResultStore::for_session(&cache, id.to_key_string());
        let at = now_ms();
        let event = SessionEvent::ToolCallRequested {
            turn_id: uuid::Uuid::new_v4(),
            at,
            call_id: "call".into(),
            name: "read".into(),
            input: serde_json::json!({}),
            identity: None,
        };
        store.append(&id, 1, &event, at).await.unwrap();
        let value = serde_json::json!({"message":"pendingquartz ".repeat(1800)});
        let raw = value_as_model_text(&value);
        let source = blobs.archive_raw("call", "read", &raw).unwrap();
        let processed = apply_result_budget(
            "call",
            "read",
            &raw,
            Some(&blobs),
            Some(250),
            None,
            RecoveryTools {
                ctx_search: true,
                file_read: true,
            },
        );
        let cached = processed.persisted_path.unwrap();
        assert!(!blobs.search("pendingquartz", 2).is_empty());
        drop(store);
        let reopened = SqliteEventStore::new(rusqlite::Connection::open(&path).unwrap());
        assert_eq!(reopened.retire_from(&id, 1).await.unwrap(), 1);
        assert!(!cached.exists());
        assert_eq!(
            std::fs::read_dir(cached.parent().unwrap()).unwrap().count(),
            0
        );
        assert!(blobs.search("pendingquartz", 2).is_empty());
        assert!(blobs.read_raw(&source).is_err());
        return;
    }
    for full in [false, true] {
        let id = SessionKey::ephemeral("unregistered");
        let blobs = ToolResultStore::for_session(&cache, id.to_key_string());
        let source = blobs.archive_raw("call", "read", "exclusive").unwrap();
        blobs.persist("call", "read", "exclusive").unwrap();
        let cached = blobs.blob_path("call", "read");
        let corrupt = std::env::var("CLEANUP_CASE").unwrap() == "corrupt";
        if !corrupt {
            std::fs::remove_file(&cached).unwrap();
            std::fs::create_dir(&cached).unwrap();
        }
        let at = now_ms();
        let event = SessionEvent::ToolResult {
            turn_id: uuid::Uuid::new_v4(),
            call_id: "call".into(),
            output: ToolOutput {
                value: serde_json::json!("exclusive"),
                metadata: ToolOutputMetadata {
                    source: Some(ToolResultSource::Archived(source.clone())),
                    ..Default::default()
                },
            },
            at,
        };
        store.append(&id, 1, &event, at).await.unwrap();
        if corrupt {
            rusqlite::Connection::open(&path)
                .unwrap()
                .execute(
                    "UPDATE session_events SET payload_json='{}' WHERE seq=1",
                    [],
                )
                .unwrap();
            if !full {
                assert!(store.retire_record(&id, 1).await.unwrap());
                assert!(!cached.exists());
            }
            assert_eq!(store.retire_from(&id, 1).await.unwrap(), usize::from(full));
        } else if full {
            assert_eq!(store.retire_from(&id, 1).await.unwrap(), 1);
        } else {
            assert!(store.retire_record(&id, 1).await.unwrap());
        }
        assert_eq!(cached.is_dir(), !corrupt);
        assert_eq!(
            blobs.read_raw(&source).unwrap_err().kind(),
            std::io::ErrorKind::NotFound
        );
    }
}
