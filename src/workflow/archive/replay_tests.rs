use super::*;
use crate::memory::store::markdown::MarkdownSessionStore;
use crate::session::events::{MessageContent, ToolOutput};
use crate::session::in_process::InProcessActorSessionService;
use crate::session::store::{migrate_add_session_events, SqliteEventStore};
use serde_json::Value;
use std::sync::atomic::{AtomicBool, Ordering};

fn message(text: &str) -> MessageContent {
    MessageContent {
        text: text.into(),
        blocks: vec![json!({"thinking":"PRIVATE"})],
        thinking: Some("PRIVATE".into()),
        thinking_signature: None,
    }
}

#[tokio::test]
async fn archive_recovery_retries_storage_without_repeating_dispatch() {
    let dir = tempfile::tempdir().unwrap();
    let coord_path = dir.path().join("coord.db");
    let db = Connection::open(&coord_path).unwrap();
    store::migrate(&db).unwrap();
    let dispatch = uuid::Uuid::new_v4().to_string();
    ArchiveTarget::admit(&db, "run", "root", "owner", true).unwrap();
    bind_dispatch(&db, "run", "step", 1, &dispatch).unwrap();
    let events = Connection::open(dir.path().join("events.db")).unwrap();
    migrate_add_session_events(&events).unwrap();
    let events = Arc::new(SqliteEventStore::new(events));
    let child = SessionId::ephemeral("reviewer");
    let turn = uuid::Uuid::new_v4();
    let registry = Arc::new(MemoryExtensionRegistry::new());
    {
        let service: Arc<dyn SessionService> =
            Arc::new(InProcessActorSessionService::new(events.clone()));
        let db = Arc::new(AsyncMutex::new(db));
        WorkflowArchive::start(
            &service,
            db.clone(),
            Arc::new(|| Box::pin(async { true })),
            registry.clone(),
            None,
        )
        .await
        .unwrap();
        let archive = WorkflowArchive::get(service.as_ref()).unwrap();
        assert!(archive
            .register("root", Some(&dispatch), None, &child, &turn)
            .await
            .unwrap());
        archive.task_range(&child, 0, 4).await.unwrap();
        service.attach(child.clone()).await.unwrap();
        for event in SessionEvent::user_turn(turn, message("task"), None, 1) {
            service.emit_event(&child, event).await.unwrap();
        }
        assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Failed);
        assert_eq!(
            run_state(&*db.lock().await, "run").unwrap(),
            ArchiveState::Failed
        );
    }
    let raw = Arc::new(MarkdownSessionStore::new(dir.path()).await.unwrap());
    let service: Arc<dyn SessionService> =
        Arc::new(InProcessActorSessionService::new(events).with_raw_memory_writer(raw.clone()));
    let db = Arc::new(AsyncMutex::new(Connection::open(coord_path).unwrap()));
    WorkflowArchive::start(
        &service,
        db.clone(),
        Arc::new(|| Box::pin(async { true })),
        registry,
        None,
    )
    .await
    .unwrap();
    let archive = WorkflowArchive::get(service.as_ref()).unwrap();
    assert!(archive.contains(&child));
    assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Saved);
    assert_eq!(
        raw.get_raw_ids_by_session("owner", "root", 10)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        service.get_events(&child, None, None).await.unwrap().len(),
        2
    );
    assert_eq!(
        run_state(&*db.lock().await, "run").unwrap(),
        ArchiveState::Saved
    );
}

#[tokio::test]
async fn archive_replays_persisted_visible_events_only() {
    let dir = tempfile::tempdir().unwrap();
    let raw = Arc::new(MarkdownSessionStore::new(dir.path()).await.unwrap());
    let events = Connection::open_in_memory().unwrap();
    migrate_add_session_events(&events).unwrap();
    let service: Arc<dyn SessionService> = Arc::new(
        InProcessActorSessionService::new(Arc::new(SqliteEventStore::new(events)))
            .with_raw_memory_writer(raw.clone()),
    );
    let db = Connection::open_in_memory().unwrap();
    store::migrate(&db).unwrap();
    let dispatch = uuid::Uuid::new_v4().to_string();
    ArchiveTarget::admit(&db, "run", "root", "owner@project", true).unwrap();
    bind_dispatch(&db, "run", "step", 2, &dispatch).unwrap();
    let db = Arc::new(AsyncMutex::new(db));
    let enabled = Arc::new(AtomicBool::new(true));
    let policy = enabled.clone();
    WorkflowArchive::start(
        &service,
        db.clone(),
        Arc::new(move || Box::pin(std::future::ready(policy.load(Ordering::SeqCst)))),
        Arc::new(MemoryExtensionRegistry::new()),
        None,
    )
    .await
    .unwrap();
    let archive = WorkflowArchive::get(service.as_ref()).unwrap();
    let child = SessionId::ephemeral("reviewer");
    let turn = uuid::Uuid::new_v4();
    assert!(archive
        .register("root", Some(&dispatch), None, &child, &turn)
        .await
        .unwrap());
    archive.task_range(&child, 7, 4).await.unwrap();
    service.attach(child.clone()).await.unwrap();
    let mut stream =
        SessionEvent::user_turn(uuid::Uuid::new_v4(), message("PRIVATE"), None, 0).to_vec();
    stream.extend(SessionEvent::user_turn(
        turn,
        message("PRIVATEtask"),
        None,
        1,
    ));
    let long = format!("{}🚀", "字".repeat(CHUNK_BYTES));
    stream.extend([
        SessionEvent::SystemMessage{turn_id:turn,content:"PRIVATE".into(),at:2},
        SessionEvent::synthetic_user(turn,"PRIVATE".into()),
        SessionEvent::AssistantMessage{turn_id:turn,content:message("partial before cancel"),at:3,usage:None,model:None,model_provider:None,model_generation:None},
        SessionEvent::ToolCallRequested{turn_id:turn,call_id:"call".into(),name:"tool".into(),input:json!({"arg":"token=PRIVATE", "api_key":"PRIVATE", "nested":{"thinking":"PRIVATE"}}),identity:None,at:4},
        SessionEvent::ToolResult{turn_id:turn,call_id:"call".into(),output:ToolOutput{value:json!(long),metadata:Default::default()},at:5},
        SessionEvent::ToolError{turn_id:turn,call_id:"second".into(),error:"cancelled".into(),delivery_unavailable:false,at:6},
    ]);
    for event in stream {
        service.emit_event(&child, event).await.unwrap();
    }
    assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Saved);
    let ids = raw
        .get_raw_ids_by_session("owner@project", "root", 100)
        .await
        .unwrap();
    let mut rows = raw.get_raws_by_ids("owner@project", &ids).await.unwrap();
    let mut records: Vec<Value> = rows
        .drain(..)
        .map(|row| {
            assert!(!row.content.contains("PRIVATE"));
            serde_json::from_str(&row.content).unwrap()
        })
        .collect();
    records.sort_by_key(|r| (r["seq"].as_u64(), r["part"].as_u64()));
    let kinds: Vec<_> = records
        .iter()
        .filter(|r| r["part"] == 0)
        .map(|r| r["kind"].as_str().unwrap())
        .collect();
    assert_eq!(kinds, ["delegation", "reply", "call", "result", "error"]);
    assert_eq!(records[0]["body"], "task");
    let joined: String = records
        .iter()
        .filter(|r| r["kind"] == "result")
        .map(|r| r["body"].as_str().unwrap())
        .collect();
    assert_eq!(
        serde_json::from_str::<Value>(&joined).unwrap()["output"],
        long
    );
    assert!(raw
        .get_raw_ids_by_session("reviewer", "root", 100)
        .await
        .unwrap()
        .is_empty());
    // Replay all rows after an interrupted checkpoint, including the long result.
    db.lock()
        .await
        .execute("UPDATE workflow_archive_children SET next_seq=0", [])
        .unwrap();
    assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Saved);
    assert_eq!(
        raw.get_raw_ids_by_session("owner@project", "root", 100)
            .await
            .unwrap()
            .len(),
        ids.len()
    );
    let identity = crate::approval::CallIdentity {
        turn_id: turn,
        call_id: "nested".into(),
    };
    let inherited = crate::approval::with_call_identity(Some(identity), async { archive.caller() })
        .await
        .unwrap();
    assert_eq!(inherited, child.to_key_string());
    let grandchild = SessionId::ephemeral("reviewer");
    let nested_turn = uuid::Uuid::new_v4();
    assert!(archive
        .register("root", None, Some(&inherited), &grandchild, &nested_turn)
        .await
        .unwrap());
    archive.task_range(&grandchild, 0, 6).await.unwrap();
    service.attach(grandchild.clone()).await.unwrap();
    for event in SessionEvent::user_turn(nested_turn, message("nested"), None, 7) {
        service.emit_event(&grandchild, event).await.unwrap();
    }
    assert_eq!(
        archive.flush(&grandchild).await.unwrap(),
        ArchiveState::Saved
    );
    let after_nested = raw
        .get_raw_ids_by_session("owner@project", "root", 100)
        .await
        .unwrap();
    assert_eq!(after_nested.len(), ids.len() + 1);
    let nested_id = after_nested.iter().find(|id| !ids.contains(id)).unwrap();
    let nested = raw
        .get_raws_by_ids("owner@project", std::slice::from_ref(nested_id))
        .await
        .unwrap();
    let row: Value = serde_json::from_str(&nested[0].content).unwrap();
    assert_eq!(row["parent"], child.to_key_string());
    assert_eq!(row["body"], "nested");
    assert!(raw.remove_raw(&ids[0], "owner@project").await.unwrap());
    assert_eq!(
        run_state(&*db.lock().await, "run").unwrap(),
        ArchiveState::Deleted
    );
    db.lock()
        .await
        .execute("UPDATE workflow_archive_children SET next_seq=0", [])
        .unwrap();
    assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Deleted);
    let reopened = MarkdownSessionStore::new(dir.path()).await.unwrap();
    assert_eq!(
        reopened
            .get_raw_ids_by_session("owner@project", "root", 100)
            .await
            .unwrap()
            .len(),
        after_nested.len() - 1
    );
    let other_id = uuid::Uuid::new_v4().to_string();
    ArchiveTarget::admit(
        &*db.lock().await,
        "other",
        "other-root",
        "owner@personal",
        true,
    )
    .unwrap();
    bind_dispatch(&*db.lock().await, "other", "step", 1, &other_id).unwrap();
    let other = SessionId::ephemeral("reviewer");
    let other_turn = uuid::Uuid::new_v4();
    enabled.store(false, Ordering::SeqCst);
    archive
        .register("other-root", Some(&other_id), None, &other, &other_turn)
        .await
        .unwrap();
    archive.task_range(&other, 0, 4).await.unwrap();
    service.attach(other.clone()).await.unwrap();
    for event in SessionEvent::user_turn(other_turn, message("task"), None, 1) {
        service.emit_event(&other, event).await.unwrap();
    }
    assert_eq!(archive.flush(&other).await.unwrap(), ArchiveState::Disabled);
    enabled.store(true, Ordering::SeqCst);
    assert_eq!(archive.flush(&other).await.unwrap(), ArchiveState::Disabled);
    assert!(raw
        .get_raw_ids_by_session("owner@personal", "other-root", 100)
        .await
        .unwrap()
        .is_empty());
}
