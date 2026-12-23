use super::*;
use crate::gateway::caller_identity::CALLER_USER;
use crate::gateway::handlers::chat::handle_history;
use crate::gateway::projection_reconciler::ProjectionReconciler;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, RESOURCE_NOT_FOUND};
use crate::gateway::session_manager::{SessionManager, SessionManagerConfig};
use crate::gateway::session_store::file_backend::{FileSessionStore, FileSessionStoreConfig};
use crate::routing::session_key::PeerKind;
use crate::scope::{with_scope, ScopeAttribution, ScopeId};
use crate::session::events::{MessageContent, Retire, TurnId};
use crate::session::store::{migrate_add_session_events, SqliteEventStore};
use serde_json::json;
use tempfile::TempDir;

const AT: i64 = 1_700_000_000_000;

fn stores(temp: &TempDir) -> Vec<(&'static str, Arc<dyn SessionStore>)> {
    vec![
        (
            "file",
            Arc::new(
                FileSessionStore::new(FileSessionStoreConfig {
                    base_dir: temp.path().join("files"),
                    ..Default::default()
                })
                .unwrap(),
            ),
        ),
        (
            "sqlite",
            Arc::new(
                SessionManager::new(SessionManagerConfig {
                    db_path: temp.path().join("sessions.db"),
                    ..Default::default()
                })
                .unwrap(),
            ),
        ),
    ]
}

fn events() -> Arc<SqliteEventStore> {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    Arc::new(SqliteEventStore::new(conn))
}

fn content(text: &str) -> MessageContent {
    MessageContent {
        text: text.into(),
        blocks: vec![],
        thinking: None,
        thinking_signature: None,
    }
}

fn user() -> SessionEvent {
    SessionEvent::UserMessage {
        turn_id: TurnId::nil(),
        content: content("QA-CHILD task"),
        at: AT,
        synthetic: false,
        author_user_id: None,
    }
}

fn assistant() -> SessionEvent {
    SessionEvent::AssistantMessage {
        turn_id: TurnId::nil(),
        content: content("QA-CHILD answer"),
        usage: None,
        at: AT,
        model: None,
        model_provider: None,
        model_generation: None,
    }
}

fn spawn(child: &SessionId, attribution: Option<ScopeAttribution>) -> SessionEvent {
    SessionEvent::SubagentSpawned {
        turn_id: TurnId::nil(),
        child_id: child.clone(),
        flow: "test".into(),
        attribution,
        at: AT,
    }
}

async fn append(
    log: &SqliteEventStore,
    id: &SessionId,
    seq: u64,
    event: SessionEvent,
) -> SessionEventRecord {
    log.append(id, seq, &event, AT).await.unwrap();
    SessionEventRecord {
        seq,
        event,
        created_at_ms: AT,
    }
}

async fn history(store: &Arc<dyn SessionStore>, child: &SessionId, actor: &str) -> JsonRpcResponse {
    CALLER_USER
        .scope(
            Some(actor.into()),
            handle_history(
                JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    method: "chat.history".into(),
                    id: Some(json!(1)),
                    params: Some(json!({"session_key": child.to_key_string()})),
                },
                store.clone(),
                None,
            ),
        )
        .await
}

async fn assert_history(store: &Arc<dyn SessionStore>, child: &SessionId) {
    let response = history(store, child, "u-alice").await;
    let result = response
        .result
        .expect("owner can read projected child history");
    assert_eq!(result["messages"].as_array().unwrap().len(), 2);
    assert_eq!(result["messages"][0]["content"], "QA-CHILD task");
    assert_eq!(result["messages"][1]["content"], "QA-CHILD answer");
    let denied = history(store, child, "u-bob").await;
    assert_eq!(denied.error.unwrap().code, RESOURCE_NOT_FOUND);
    assert!(denied.result.is_none());
    let meta = store.get_metadata(child).await.unwrap().unwrap();
    assert_eq!(meta.message_count, 2);
    assert_eq!(
        meta.session_type,
        crate::gateway::session_manager::session_type_str(child)
    );
    let listed = CALLER_USER
        .scope(
            Some("u-alice".into()),
            crate::gateway::handlers::session::handle_list_db(
                JsonRpcRequest {
                    jsonrpc: "2.0".into(),
                    method: "sessions.list".into(),
                    id: Some(json!(2)),
                    params: None,
                },
                store.clone(),
            ),
        )
        .await;
    let listed = listed
        .result
        .expect("normal session list remains available");
    assert!(
        !listed.to_string().contains(&child.to_key_string()),
        "projected child must stay out of the normal sidebar"
    );
    assert_eq!(meta.derived_title.as_deref(), Some("QA-CHILD task"));
    assert_eq!(
        meta.last_message_preview.as_deref(),
        Some("QA-CHILD answer")
    );
}

#[tokio::test]
async fn live_child_history_inherits_acl_and_queued_rows_do_not_duplicate_on_both_backends() {
    let temp = tempfile::tempdir().unwrap();
    for (_, store) in stores(&temp) {
        let log = events();
        let parent = SessionId::main("child-live");
        let child = SessionId::ephemeral("child-live");
        with_scope(
            Some(ScopeAttribution::personal("u-alice")),
            store.get_or_create(&parent),
        )
        .await
        .unwrap();
        let projector = MessageProjector::with_event_store(store.clone(), None, Some(log.clone()));
        let task = append(&log, &child, 1, user()).await;
        // The child seed can reach the projection before the parent relation.
        projector.on_appended(&child, &task);
        projector.flush(Duration::from_secs(5)).await.unwrap();
        assert!(history(&store, &child, "u-alice").await.result.is_none());
        assert!(store.get_metadata(&child).await.unwrap().is_none());
        let relation = append(
            &log,
            &parent,
            1,
            spawn(&child, Some(ScopeAttribution::personal("u-alice"))),
        )
        .await;
        let answer = append(&log, &child, 2, assistant()).await;
        // The repair sees the answer in the durable log before this live
        // notification is drained. Append must converge on one row.
        projector.on_appended(&parent, &relation);
        projector.on_appended(&child, &answer);
        projector.flush(Duration::from_secs(5)).await.unwrap();
        assert_history(&store, &child).await;
        assert_eq!(
            store
                .get_metadata(&child)
                .await
                .unwrap()
                .unwrap()
                .parent_session_key,
            Some(parent.to_key_string())
        );
        for _ in 0..2 {
            assert!(!projector.request_repair(&parent).await.errored);
            assert_history(&store, &child).await;
        }
    }
}

#[tokio::test]
async fn boot_recovers_old_markerless_children_and_orphan_transcripts_on_both_backends() {
    let temp = tempfile::tempdir().unwrap();
    for (backend, store) in stores(&temp) {
        for orphan in [false, true] {
            let log = events();
            let parent = SessionId::main(if orphan {
                "orphan-parent"
            } else {
                "old-parent"
            });
            let child = SessionId::ephemeral(if orphan { "orphan-child" } else { "old-child" });
            with_scope(
                Some(ScopeAttribution::personal("u-alice")),
                store.get_or_create(&parent),
            )
            .await
            .unwrap();
            append(&log, &child, 1, user()).await;
            append(&log, &child, 2, assistant()).await;
            append(&log, &parent, 1, spawn(&child, None)).await;
            if orphan {
                if backend == "sqlite" {
                    // Legacy data can predate foreign-key enforcement. Keep
                    // enforcement enabled on the production store connection.
                    let conn = rusqlite::Connection::open(temp.path().join("sessions.db")).unwrap();
                    conn.pragma_update(None, "foreign_keys", false).unwrap();
                    for (seq, role, text) in [
                        (1, "user", "QA-CHILD task"),
                        (2, "assistant", "QA-CHILD answer"),
                    ] {
                        conn.execute("INSERT INTO messages (session_key, role, content, timestamp, source_seq)
                            VALUES (?1, ?2, ?3, ?4, ?5)",
                            rusqlite::params![child.to_key_string(), role, text, AT, seq]).unwrap();
                    }
                } else {
                    for rec in log.load_all_events(&child).await.unwrap() {
                        project_event(
                            &child,
                            &rec,
                            &ProjectionCtx {
                                store: &store,
                                events: None,
                                present: &|_| false,
                                run_start: 0,
                                run_author: None,
                                bus: None,
                            },
                        )
                        .await;
                    }
                }
            }
            // The relation survives compaction/clear of the parent's transcript.
            log.append_batch(
                &parent,
                2,
                &[],
                Some(Retire::From(1)),
                crate::session::events::Durability::Barrier,
            )
            .await
            .unwrap();
            assert!(store.get_metadata(&child).await.unwrap().is_none());
            for _ in 0..2 {
                let projector =
                    MessageProjector::with_event_store(store.clone(), None, Some(log.clone()));
                let report =
                    ProjectionReconciler::new(log.clone(), store.clone(), projector, 0, None)
                        .reconcile_candidates()
                        .await;
                assert_eq!(report.errored, 0, "{backend}: {report:?}");
                assert_history(&store, &child).await;
            }
        }
    }
}

#[tokio::test]
async fn conflicting_and_missing_parent_relations_never_claim_a_child_on_both_backends() {
    let temp = tempfile::tempdir().unwrap();
    for (_, store) in stores(&temp) {
        let log = events();
        let alice = SessionId::main("alice-parent");
        let bob = SessionId::main("bob-parent");
        let child = SessionId::ephemeral("conflicting-child");
        for (parent, owner) in [(&alice, "u-alice"), (&bob, "u-bob")] {
            with_scope(
                Some(ScopeAttribution::personal(owner)),
                store.get_or_create(parent),
            )
            .await
            .unwrap();
            append(&log, parent, 1, spawn(&child, None)).await;
        }
        append(&log, &child, 1, user()).await;
        let projector = MessageProjector::with_event_store(store.clone(), None, Some(log.clone()));
        assert!(projector.request_repair(&alice).await.errored);
        assert!(store.get_metadata(&child).await.unwrap().is_none());
        assert!(history(&store, &child, "u-alice").await.result.is_none());
        assert!(history(&store, &child, "u-bob").await.result.is_none());
        let orphan = SessionId::ephemeral("missing-parent-child");
        let missing = SessionId::main("missing-parent");
        append(&log, &missing, 1, spawn(&orphan, None)).await;
        assert!(projector.request_repair(&missing).await.errored);
        assert!(store.get_metadata(&orphan).await.unwrap().is_none());
        let unrelated = SessionId::ephemeral("no-parent-child");
        append(&log, &unrelated, 1, user()).await;
        projector.request_repair(&unrelated).await;
        assert!(history(&store, &unrelated, "u-alice")
            .await
            .result
            .is_none());
    }
}

#[tokio::test]
async fn group_creation_acl_survives_parent_move_and_roster_removal_on_both_backends() {
    let _guard = crate::projects::roster::TEST_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let projects =
        crate::projects::ProjectStore::new(rusqlite::Connection::open_in_memory().unwrap());
    projects.create_schema().unwrap();
    let old = projects.create("old room", Some("u-alice"), None).unwrap();
    let new = projects.create("new room", Some("u-carol"), None).unwrap();
    projects.add_member(&old.id, "u-bob").unwrap();
    let temp = tempfile::tempdir().unwrap();
    for (_, store) in stores(&temp) {
        let log = events();
        let parent = SessionId::group("child-group", "telegram", PeerKind::Group, "C1");
        let child = SessionId::ephemeral("group-child");
        let attr = ScopeAttribution {
            owner_user_id: "u-alice".into(),
            scope: ScopeId::Project(old.id.clone()),
        };
        with_scope(Some(attr.clone()), store.get_or_create(&parent))
            .await
            .unwrap();
        let shared = SessionId::main("shared-project-parent");
        with_scope(Some(attr.clone()), store.get_or_create(&shared))
            .await
            .unwrap();
        let member_child = SessionId::ephemeral("project-member-child");
        let member_attr = ScopeAttribution {
            owner_user_id: "u-bob".into(),
            scope: attr.scope.clone(),
        };
        append(&log, &shared, 1, spawn(&member_child, Some(member_attr))).await;
        append(&log, &member_child, 1, user()).await;
        append(&log, &member_child, 2, assistant()).await;
        let projector = MessageProjector::with_event_store(store.clone(), None, Some(log.clone()));
        assert!(!projector.request_repair(&shared).await.errored);
        assert!(history(&store, &member_child, "u-bob")
            .await
            .result
            .is_some());
        assert!(history(&store, &member_child, "u-carol")
            .await
            .result
            .is_none());
        append(&log, &parent, 1, spawn(&child, Some(attr))).await;
        append(&log, &child, 1, user()).await;
        append(&log, &child, 2, assistant()).await;
        store.rescope_attribution(&parent, &new.id).await.unwrap();
        assert!(!projector.request_repair(&parent).await.errored);
        assert!(history(&store, &child, "u-bob").await.result.is_some());
        assert!(history(&store, &child, "u-carol").await.result.is_none());
        projects.remove_member(&old.id, "u-bob").unwrap();
        assert!(history(&store, &child, "u-bob").await.result.is_none());
        projects.add_member(&old.id, "u-bob").unwrap();
        let historic = SessionId::ephemeral("ambiguous-group-child");
        append(&log, &parent, 2, spawn(&historic, None)).await;
        assert!(projector.request_repair(&parent).await.errored);
        assert!(store.get_metadata(&historic).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn child_identity_creation_and_live_append_share_one_atomic_boundary() {
    use crate::gateway::session_store::error::SessionStoreError;
    use crate::session::store::SubagentRelation;
    let temp = tempfile::tempdir().unwrap();
    for (_, store) in stores(&temp) {
        let parent = SessionId::main("atomic-parent");
        let child = SessionId::ephemeral("atomic-child");
        with_scope(
            Some(ScopeAttribution::personal("u-alice")),
            store.get_or_create(&parent),
        )
        .await
        .unwrap();
        let relation = SubagentRelation {
            cursor: 1,
            parent: parent.clone(),
            child: child.clone(),
            attribution: None,
            created_at_ms: AT,
        };
        let row = MessageRecord {
            id: row_id(&child.to_key_string(), 1),
            role: "user".into(),
            content: "QA-CHILD task".into(),
            timestamp: AT,
            metadata: None,
            input_tokens: 0,
            output_tokens: 0,
            tool_call_id: None,
            tool_name: None,
        };
        // An append that loses the race to publish the child must be retryable.
        let (created, appended) = tokio::join!(
            store.ensure_child_session(&relation),
            store.append_message(&child, row.clone())
        );
        created.unwrap();
        if appended.is_err() {
            store.append_message(&child, row.clone()).await.unwrap();
        }
        store.append_message(&child, row).await.unwrap();
        let before = store.get_metadata(&child).await.unwrap().unwrap();
        assert_eq!(before.message_count, 1);
        assert_eq!(store.get_history(&child, None).await.unwrap().len(), 1);
        let bob = SessionId::main("atomic-bob");
        with_scope(
            Some(ScopeAttribution::personal("u-bob")),
            store.get_or_create(&bob),
        )
        .await
        .unwrap();
        let conflict = SubagentRelation {
            parent: bob,
            ..relation
        };
        assert!(matches!(
            store.ensure_child_session(&conflict).await,
            Err(SessionStoreError::ChildIdentityConflict(_))
        ));
        let after = store.get_metadata(&child).await.unwrap().unwrap();
        assert_eq!(after.owner_user_id, before.owner_user_id);
        assert_eq!(after.scope_id, before.scope_id);
        assert_eq!(after.parent_session_key, before.parent_session_key);
        assert_eq!(after.message_count, 1);
    }
}

#[tokio::test]
async fn indexed_relations_read_legacy_json_order_and_page_retired_facts() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    migrate_add_session_events(&conn).unwrap();
    let parent = SessionId::main("legacy-order");
    let child = SessionId::ephemeral("legacy-order");
    let unrelated = SessionId::ephemeral("unrelated-order");
    for (seq, target) in [(1, &child), (2, &unrelated), (3, &child)] {
        // The old encoder serialized the enum directly, preserving struct
        // field order. The current envelope sorts the JSON object's keys.
        let raw = serde_json::to_string(&spawn(target, None)).unwrap();
        conn.execute("INSERT INTO session_events (session_id, seq, event_type, payload_json, created_at, retired_at)
            VALUES (?1, ?2, 'subagent_spawned', ?3, ?4, ?4)",
            rusqlite::params![serde_json::to_string(&parent).unwrap(), seq, raw, AT]).unwrap();
    }
    let log = SqliteEventStore::new(conn);
    let first = log
        .load_subagent_relations(Some(&child), 0, 1)
        .await
        .unwrap();
    assert_eq!(first.len(), 1);
    assert_eq!(first[0].parent, parent);
    assert_eq!(first[0].child, child);
    let next = log
        .load_subagent_relations(Some(&child), first[0].cursor, 1)
        .await
        .unwrap();
    assert_eq!(next.len(), 1);
    assert!(next[0].cursor > first[0].cursor);
    assert_eq!(next[0].child, child);
    assert!(log
        .load_subagent_relations(Some(&child), next[0].cursor, 1)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        log.load_subagent_relations(None, 0, 256)
            .await
            .unwrap()
            .len(),
        3
    );
}

#[tokio::test]
async fn legacy_subagent_history_recovers_without_adding_internal_sidebar_rows() {
    let temp = tempfile::tempdir().unwrap();
    for (_, store) in stores(&temp) {
        let log = events();
        let parent = SessionId::main("legacy-subagent");
        let child = SessionId::subagent(parent.clone(), "linked");
        let standalone = SessionId::subagent(parent.clone(), "standalone");
        with_scope(Some(ScopeAttribution::personal("u-alice")), async {
            store.get_or_create(&parent).await.unwrap();
            store.get_or_create(&standalone).await.unwrap();
        })
        .await;
        let projector = MessageProjector::with_event_store(store.clone(), None, Some(log.clone()));
        let task = append(&log, &child, 1, user()).await;
        projector.on_appended(&child, &task);
        projector.flush(Duration::from_secs(5)).await.unwrap();
        assert!(store.get_metadata(&child).await.unwrap().is_none());
        append(&log, &parent, 1, spawn(&child, None)).await;
        append(&log, &child, 2, assistant()).await;
        assert!(!projector.request_repair(&parent).await.errored);
        assert_history(&store, &child).await;
        let listed = CALLER_USER
            .scope(
                Some("u-alice".into()),
                crate::gateway::handlers::session::handle_list_db(
                    JsonRpcRequest {
                        jsonrpc: "2.0".into(),
                        method: "sessions.list".into(),
                        id: Some(json!(3)),
                        params: None,
                    },
                    store.clone(),
                ),
            )
            .await
            .result
            .unwrap();
        assert!(
            listed.to_string().contains(&standalone.to_key_string()),
            "a pre-existing Subagent row without a parent link keeps its list behavior"
        );
        let forged = SessionId::subagent(parent.clone(), "wrong-parent");
        let other = SessionId::main("other-parent");
        with_scope(
            Some(ScopeAttribution::personal("u-alice")),
            store.get_or_create(&other),
        )
        .await
        .unwrap();
        append(&log, &other, 1, spawn(&forged, None)).await;
        assert!(projector.request_repair(&other).await.errored);
        assert!(store.get_metadata(&forged).await.unwrap().is_none());
    }
}

#[tokio::test]
async fn indexed_relations_match_nested_serde_defaults_past_colliding_pages() {
    for raw_parent in [
        json!({"type":"main", "agent_id":"legacy-defaults"}),
        json!({"type":"direct_message", "agent_id":"legacy-defaults", "channel":"telegram", "peer_id":"alice"}),
    ] {
        let temp = tempfile::tempdir().unwrap();
        for (_, store) in stores(&temp) {
            let conn = rusqlite::Connection::open_in_memory().unwrap();
            migrate_add_session_events(&conn).unwrap();
            let raw_parent =
                json!({"type":"subagent", "parent_key":raw_parent, "subagent_id":"nested-parent"});
            let parent: SessionId = serde_json::from_value(raw_parent.clone()).unwrap();
            let raw_child =
                json!({"type":"subagent", "parent_key":raw_parent, "subagent_id":"shared-suffix"});
            let child: SessionId = serde_json::from_value(raw_child.clone()).unwrap();
            let other = SessionId::subagent(SessionId::main("other-defaults"), "shared-suffix");
            for seq in 1..=263i64 {
                let mut raw = serde_json::to_value(spawn(&other, None)).unwrap();
                if matches!(seq, 261 | 263) {
                    raw["child_id"] = raw_child.clone();
                }
                conn.execute(
                    "INSERT INTO session_events (session_id, seq, event_type, payload_json, created_at, retired_at)
                     VALUES (?1, ?2, 'subagent_spawned', ?3, ?4, ?4)",
                    rusqlite::params![serde_json::to_string(&parent).unwrap(), seq, raw.to_string(), AT],
                ).unwrap();
            }
            let log = Arc::new(SqliteEventStore::new(conn));
            let first = log
                .load_subagent_relations(Some(&child), 0, 1)
                .await
                .unwrap();
            assert_eq!(first.len(), 1);
            assert_eq!(first[0].cursor, 261);
            assert_eq!(first[0].child, child);
            let next = log
                .load_subagent_relations(Some(&child), first[0].cursor, 1)
                .await
                .unwrap();
            assert_eq!(next.len(), 1);
            assert_eq!(next[0].cursor, 263);
            assert_eq!(next[0].child, child);
            assert!(log
                .load_subagent_relations(Some(&child), next[0].cursor, 1)
                .await
                .unwrap()
                .is_empty());
            assert_eq!(
                log.load_subagent_relations(Some(&child), 0, 2)
                    .await
                    .unwrap()
                    .len(),
                2
            );
            assert!(log
                .load_subagent_relations(Some(&child), 0, 0)
                .await
                .unwrap()
                .is_empty());
            with_scope(
                Some(ScopeAttribution::personal("u-alice")),
                store.get_or_create(&parent),
            )
            .await
            .unwrap();
            append(&log, &child, 1, user()).await;
            append(&log, &child, 2, assistant()).await;
            let projector = MessageProjector::with_event_store(store.clone(), None, Some(log));
            assert!(!projector.request_repair(&child).await.errored);
            assert_history(&store, &child).await;
        }
    }
}
