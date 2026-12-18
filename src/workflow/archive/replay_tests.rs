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
    check_archive_recovery(false).await;
}

#[tokio::test]
async fn terminal_journal_gap_survives_storage_recovery_and_restart() {
    check_archive_recovery(true).await;
}

async fn check_archive_recovery(journal_gap: bool) {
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
        if journal_gap {
            db.lock()
                .await
                .execute_batch(
                    "CREATE TRIGGER reject_gap BEFORE UPDATE ON workflow_archive_children
                 WHEN NEW.state='journal_failed' BEGIN SELECT RAISE(ABORT, 'busy'); END;",
                )
                .unwrap();
            archive.journal_failed(&child).await;
            assert!(archive.flush(&child).await.is_err());
            db.lock()
                .await
                .execute_batch("DROP TRIGGER reject_gap")
                .unwrap();
        }
        // No memory writer yet. Both paths must still retry the available rows.
        assert_eq!(archive.flush_once(&child).await.unwrap(), None);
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
    let expected = if journal_gap {
        ArchiveState::Failed
    } else {
        ArchiveState::Saved
    };
    assert_eq!(archive.flush_once(&child).await.unwrap(), Some(expected));
    assert_eq!(archive.flush(&child).await.unwrap(), expected);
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
    assert_eq!(run_state(&*db.lock().await, "run").unwrap(), expected);
    for state in [ArchiveState::Disabled, ArchiveState::Deleted] {
        store::stop(&*db.lock().await, "run", state).unwrap();
        archive.journal_failed(&child).await;
        assert_eq!(archive.flush(&child).await.unwrap(), state);
        assert_eq!(run_state(&*db.lock().await, "run").unwrap(), state);
    }
}

#[tokio::test]
async fn archive_legacy_prefix_cannot_mix_or_resurrect_after_delete() {
    let dir = tempfile::tempdir().unwrap();
    let raw = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let db = Connection::open_in_memory().unwrap();
    store::migrate(&db).unwrap();
    ArchiveTarget::admit(&db, "run", "root", "owner", true).unwrap();
    let dispatch = uuid::Uuid::new_v4().to_string();
    bind_dispatch(&db, "run", "step", 1, &dispatch).unwrap();
    store::register(&db, "root", Some(&dispatch), None, "child", "turn").unwrap();
    let info = store::lineage(&db, "child").unwrap().unwrap();
    let chunk = |part| {
        let content = json!({"run":info.run,"step":info.step,"attempt":info.attempt,
            "dispatch":info.dispatch,"parent":info.parent,"child":info.child,"seq":12,
            "kind":"reply","part":part,"last":part>=2,"body":"old"});
        let mut row = RawMemory::new(
            content.to_string(),
            RawMemorySource::Delegation {
                child_agent_id: "child".into(),
            },
        )
        .with_agent(&info.write_id)
        .with_session(&info.root);
        row.id = info.chunk_id(12, part);
        row
    };
    let chunks: Vec<_> = (0..3).map(&chunk).collect();
    for row in &chunks[..2] {
        raw.insert_raw_memory(row).await.unwrap();
    }
    assert!(raw.insert_workflow_event(chunks.clone()).await.is_err());
    let mut changed = chunks.clone();
    changed[0].content = "different filter".into();
    assert!(raw.insert_workflow_event(changed).await.is_err());
    assert!(!raw.workflow_event_recorded(&chunks[0].id).await.unwrap());
    assert!(raw.raw_owner(&chunks[2].id).await.unwrap().is_none());
    raw.insert_raw_memory(&chunks[2]).await.unwrap();
    raw.insert_raw_memory(&chunk(3)).await.unwrap();
    assert!(raw.insert_workflow_event(chunks.clone()).await.is_err());
    assert!(!raw.workflow_event_recorded(&chunks[0].id).await.unwrap());
    assert!(raw.remove_raw(&chunks[1].id, "owner").await.unwrap());
    assert!(raw.workflow_event_recorded(&chunks[0].id).await.unwrap());
    raw.insert_workflow_event(chunks).await.unwrap();
    assert!(raw
        .get_raw_ids_by_session("owner", "root", 10)
        .await
        .unwrap()
        .is_empty());
    assert!(!raw.workflow_deleted(&info.generation).await.unwrap());
}

struct RewriteOnRetry;

#[async_trait::async_trait]
impl crate::memory::extensions::MemoryExtension for RewriteOnRetry {
    fn name(&self) -> &str {
        "test.rewrite"
    }

    async fn on_capture(&self, _: &CaptureCtx, raw: &mut RawMemory) -> Result<CaptureDecision> {
        raw.content = "changed".repeat(CHUNK_BYTES);
        Ok(CaptureDecision::Allow)
    }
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
    let result_ids: Vec<_> = rows
        .iter()
        .filter(|row| serde_json::from_str::<Value>(&row.content).unwrap()["kind"] == "result")
        .map(|row| row.id.clone())
        .collect();
    assert!(result_ids.len() > 2);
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
    // A changed capture filter must never append a new tail after a lost checkpoint.
    archive.registry.register(Arc::new(RewriteOnRetry)).unwrap();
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
    assert!(archive.registry.unregister("test.rewrite"));
    let identity = crate::approval::CallIdentity {
        turn_id: turn,
        call_id: "nested".into(),
    };
    let denied = crate::approval::with_call_identity(
        Some(identity.clone()),
        crate::context::fabric::tool_admission::with_tool_admission(
            None,
            String::new(),
            tokio_util::sync::CancellationToken::new(),
            async { archive.caller() },
        ),
    )
    .await;
    assert!(
        denied.is_none(),
        "invalid admission must not inherit a turn"
    );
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
    assert!(!raw.remove_raw(&result_ids[1], "reviewer").await.unwrap());
    assert!(raw
        .remove_raw(&result_ids[1], "owner@project")
        .await
        .unwrap());
    assert_eq!(
        run_state(&*db.lock().await, "run").unwrap(),
        ArchiveState::Saved
    );
    db.lock()
        .await
        .execute("UPDATE workflow_archive_children SET next_seq=0", [])
        .unwrap();
    service
        .emit_event(
            &child,
            SessionEvent::AssistantMessage {
                turn_id: turn,
                content: message("after deletion"),
                at: 8,
                usage: None,
                model: None,
                model_provider: None,
                model_generation: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(archive.flush(&child).await.unwrap(), ArchiveState::Saved);
    assert_eq!(
        archive.flush(&grandchild).await.unwrap(),
        ArchiveState::Saved
    );
    let reopened = MarkdownSessionStore::new(dir.path()).await.unwrap();
    let remaining = reopened
        .get_raw_ids_by_session("owner@project", "root", 100)
        .await
        .unwrap();
    assert_eq!(remaining.len(), after_nested.len() - result_ids.len() + 1);
    for id in &after_nested {
        assert_eq!(remaining.contains(id), !result_ids.contains(id));
    }
    let saved = reopened
        .get_raws_by_ids("owner@project", &remaining)
        .await
        .unwrap();
    assert!(saved
        .iter()
        .any(|row| row.content.contains("after deletion")));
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
