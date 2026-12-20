use super::helpers::now_epoch;
use super::*;
use crate::tasks::coordination::{CoordTaskStatus, Priority, TaskMetadataUpdate};
use rusqlite::params;
use serde_json::json;

async fn setup_store() -> SqliteCoordTaskStore {
    let conn = Connection::open_in_memory().expect("open in-memory db");
    let store = SqliteCoordTaskStore::new(conn);
    store.migrate().await.expect("migrate");
    store
}

fn scoped_input() -> NewCoordTask {
    NewCoordTask {
        team_id: None,
        subject: "private".into(),
        description: String::new(),
        owner: Some("same-role".into()),
        priority: Priority::Normal,
        blocked_by: vec![],
        metadata: json!({"managed_by":"dispatcher", "workflow_run_id":"forged", "origin_session":"other"}),
    }
}

fn step_scope(run: &str, step: &str) -> TaskScope {
    TaskScope::Workflow {
        root: "root".into(),
        run: run.into(),
        step: step.into(),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn scope_race() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("race.sqlite");
    let first = Arc::new(SqliteCoordTaskStore::new(Connection::open(&db).unwrap()));
    first.migrate().await.unwrap();
    let second = Arc::new(SqliteCoordTaskStore::new(Connection::open(&db).unwrap()));
    let scope = step_scope("run", "step");
    let task = first.create_scoped(&scope, scoped_input()).await.unwrap();
    let barrier = Arc::new(tokio::sync::Barrier::new(4));
    let worker = |store: Arc<SqliteCoordTaskStore>, scope: TaskScope| {
        let mut selected = task.clone();
        selected.scope = scope.clone(); // A forged selection must not authorize its own claim.
        let barrier = barrier.clone();
        tokio::spawn(async move {
            barrier.wait().await;
            usize::from(
                store
                    .claim_scoped(&scope, &selected, ScheduledClaim::Run)
                    .await
                    .unwrap()
                    .is_some(),
            )
        })
    };
    let team = worker(
        first.clone(),
        TaskScope::Team {
            team: "team".into(),
        },
    );
    let session = worker(
        second.clone(),
        TaskScope::Session {
            root: "root".into(),
        },
    );
    let one = worker(first.clone(), scope.clone());
    let two = worker(second.clone(), scope.clone());
    let team_claims = team.await.unwrap();
    let workflow_claims = one.await.unwrap() + two.await.unwrap();
    let session_claims = session.await.unwrap();
    assert_eq!((team_claims, workflow_claims, session_claims), (0, 1, 0));
    assert_eq!(first.abandon_orphaned_runs(&[]).await.unwrap(), 0);
    let running = first.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(running.scope, scope);
    assert!(first
        .list_team_tasks(Default::default())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        first
            .list_workflow_tasks("root", "run")
            .await
            .unwrap()
            .len(),
        1
    );
    assert!(second
        .list_workflow_tasks("other", "run")
        .await
        .unwrap()
        .is_empty());
}

fn seed_legacy_tasks(conn: &Connection) {
    conn.execute_batch(r#"
        CREATE TABLE coord_tasks (id TEXT PRIMARY KEY, team_id TEXT, subject TEXT, description TEXT DEFAULT '',
            status TEXT DEFAULT 'pending', owner TEXT DEFAULT 'same-role', priority TEXT DEFAULT 'normal',
            result TEXT, metadata TEXT DEFAULT '{"origin_session":"forged"}', created_at INTEGER DEFAULT 1,
            started_at INTEGER, completed_at INTEGER);
        CREATE TABLE coord_task_runs(id TEXT PRIMARY KEY, task_id TEXT NOT NULL, agent_id TEXT NOT NULL,
            started_at INTEGER NOT NULL, ended_at INTEGER, status TEXT NOT NULL, summary TEXT, error TEXT);
        INSERT INTO coord_task_runs(id,task_id,agent_id,started_at,status) VALUES ('attempt','team-step','same-role',1,'completed');
        INSERT INTO coord_tasks(id,team_id,subject) VALUES ('original',NULL,'old'), ('team-step','team','old');
    "#).unwrap();
}

#[tokio::test]
async fn scope_legacy_foreign_parent_cannot_notify_or_release_child() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("legacy-edge.sqlite");
    let conn = Connection::open(&db).unwrap();
    seed_legacy_tasks(&conn);
    conn.execute_batch(
        "CREATE TABLE coord_task_dependencies (
            task_id TEXT NOT NULL REFERENCES coord_tasks(id) ON DELETE CASCADE,
            depends_on TEXT NOT NULL REFERENCES coord_tasks(id) ON DELETE CASCADE,
            PRIMARY KEY (task_id, depends_on));
         INSERT INTO coord_tasks(id,team_id,subject) VALUES ('parent','foreign','old');
         INSERT INTO coord_task_dependencies VALUES ('team-step','parent');",
    )
    .unwrap();
    let store = SqliteCoordTaskStore::new(conn);
    store.migrate().await.unwrap();
    assert!(store
        .conn
        .lock()
        .await
        .execute(
            "UPDATE coord_task_dependencies SET depends_on = 'original'",
            []
        )
        .is_err());
    let TaskObservation::Snapshot { cut, .. } =
        store.read_task_observation("team", None).await.unwrap()
    else {
        panic!("expected team snapshot")
    };
    store
        .update_task(
            "parent",
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(matches!(
        store
            .read_task_observation("team", Some(cut))
            .await
            .unwrap(),
        TaskObservation::Unchanged { .. }
    ));
    assert_eq!(store.delete_team_tasks("foreign").await.unwrap(), 1);
    let child = store.get_task("team-step").await.unwrap().unwrap();
    assert!(store
        .claim_scoped(&child.scope, &child, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    assert!(matches!(
        store
            .read_task_observation("team", Some(cut))
            .await
            .unwrap(),
        TaskObservation::Unchanged { .. }
    ));
    drop(store);

    let reopened = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    reopened.migrate().await.unwrap();
    let child = reopened.get_task("team-step").await.unwrap().unwrap();
    assert!(child.dependencies.is_empty());
    assert_eq!(child.status, CoordTaskStatus::Blocked);
    assert!(reopened
        .claim_scoped(&child.scope, &child, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn scope_migration_twice() {
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("old.sqlite");
    seed_legacy_tasks(&Connection::open(&db).unwrap());
    for _ in 0..2 {
        let store = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
        store.migrate().await.unwrap();
        let old = store.get_task("original").await.unwrap().unwrap();
        assert_eq!(old.id, "original");
        assert_eq!(old.scope, TaskScope::Unattributed);
        let diagnostic = store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT unattributed_tasks, quarantined_edges FROM coord_scope_diagnostics",
                [],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap();
        assert_eq!(diagnostic, (1, 0));
        let unattributed_claims = usize::from(
            store
                .claim_scoped(&old.scope, &old, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_some(),
        );
        assert_eq!(unattributed_claims, 0);
        assert!(store
            .claim_scheduled_task(&old, ScheduledClaim::Run)
            .await
            .unwrap()
            .is_none());
        let team = store.get_task("team-step").await.unwrap().unwrap();
        assert_eq!(team.id, "team-step");
        assert_eq!(
            store.list_task_runs(&team.id).await.unwrap()[0].id,
            "attempt"
        );
        assert_eq!(
            team.scope,
            TaskScope::Team {
                team: "team".into()
            }
        );
        let conn = store.conn.lock().await;
        assert!(conn
            .execute(
                "UPDATE coord_tasks SET scope_root = 'new' WHERE id = 'original'",
                []
            )
            .is_err());
        assert!(conn
            .execute(
                "INSERT INTO coord_tasks (id, subject, scope_run) VALUES ('bad', 'x', 'run')",
                []
            )
            .is_err());
    }
}

#[tokio::test]
async fn scope_visibility() {
    let bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
    let mut receiver = bus.subscribe();
    let store = setup_store().await.with_event_bus(bus);
    let scope = TaskScope::Session {
        root: "root".into(),
    };
    let other = TaskScope::Session {
        root: "other".into(),
    };
    let task = store.create_scoped(&scope, scoped_input()).await.unwrap();
    let updated = store
        .edit_task(
            &task.id,
            CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(
                    json!({"team_id":"fake", "scope_root":"other"}),
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(updated.scope, scope);
    assert!(store
        .claim_scoped(&scope, &updated, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    let foreign_rows = store.list_scoped(&other, Default::default()).await.unwrap();
    let foreign_events: Vec<_> = std::iter::from_fn(|| receiver.try_recv().ok()).collect();
    assert!(foreign_rows.is_empty() && foreign_events.is_empty());
    assert_eq!(
        store
            .list_scoped(&scope, Default::default())
            .await
            .unwrap()
            .len(),
        1
    );
    let child = |id: String| NewCoordTask {
        blocked_by: vec![id],
        ..scoped_input()
    };
    assert!(store.create_scoped(&other, child(task.id)).await.is_err());
    let parent = store
        .create_scoped(&step_scope("one", "a"), scoped_input())
        .await
        .unwrap();
    assert!(store
        .create_scoped(&step_scope("two", "b"), child(parent.id.clone()))
        .await
        .is_err());
    let dep = store
        .create_scoped(&step_scope("one", "b"), child(parent.id.clone()))
        .await
        .unwrap();
    assert_eq!(dep.status, CoordTaskStatus::Blocked);
    assert!(store
        .claim_scoped(&dep.scope, &dep, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    let mut foreign = parent.clone();
    foreign.scope = step_scope("two", "a");
    let complete = || CoordTaskUpdate {
        status: Some(CoordTaskStatus::Completed),
        ..Default::default()
    };
    assert!(store
        .update_task_if_current(&foreign, complete())
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        store.get_task(&dep.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Blocked
    );
    store
        .update_task_if_current(&parent, complete())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store.get_task(&dep.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Pending
    );
}

#[tokio::test]
async fn execution_mode_is_validated_before_writes_and_patched_atomically() {
    let store = setup_store().await;
    let input = NewCoordTask {
        team_id: None,
        subject: "Independent task".into(),
        description: String::new(),
        owner: None,
        priority: Priority::Normal,
        blocked_by: vec![],
        metadata: json!({"execution_mode": "code", "note": 1}),
    };
    let task = store.create_task(input.clone()).await.unwrap();
    let patch = |metadata| CoordTaskUpdate {
        metadata: Some(TaskMetadataUpdate(metadata)),
        ..Default::default()
    };
    for invalid in [json!("auto"), json!("unknown"), json!(false)] {
        let metadata = json!({"execution_mode": invalid, "note": 2});
        assert!(store
            .create_task(NewCoordTask {
                metadata: metadata.clone(),
                ..input.clone()
            })
            .await
            .is_err());
        assert!(store.edit_task(&task.id, patch(metadata)).await.is_err());
        assert_eq!(
            store.get_task(&task.id).await.unwrap().unwrap().metadata,
            task.metadata
        );
    }
    store
        .edit_task(&task.id, patch(json!({"note": 3})))
        .await
        .unwrap();
    let saved = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(saved.metadata["execution_mode"], "code");
    store
        .edit_task(&task.id, patch(json!({"execution_mode": "design"})))
        .await
        .unwrap();
    let saved = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(saved.metadata["execution_mode"], "design");
    store
        .edit_task(&task.id, patch(json!({"execution_mode": null})))
        .await
        .unwrap();
    let saved = store.get_task(&task.id).await.unwrap().unwrap();
    assert!(saved.metadata.get("execution_mode").is_none());
    assert_eq!(saved.metadata["note"], 3);
}

#[tokio::test]
async fn independent_metadata_edits_merge_and_pin_the_first_author() {
    use crate::gateway::{caller_identity::CALLER_USER, execution_engine::AUTHOR_USER_KEY};
    use crate::tasks::coordination::TaskMetadataUpdate;

    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("shared.sqlite");
    let first = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    first.migrate().await.unwrap();
    let second = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    let task = first
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Legacy task".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({ "old_marker": true, "untouched": 42 }),
        })
        .await
        .unwrap();
    let delivered = json!({ "delivered": true });

    for (store, user, patch) in [
        (&first, "first", json!({ "note": "first edit" })),
        (
            &second,
            "second",
            json!({ "old_marker": null, "label": "second edit", (AUTHOR_USER_KEY): "forged" }),
        ),
    ] {
        CALLER_USER
            .scope(
                Some(user.into()),
                store.edit_task(
                    &task.id,
                    CoordTaskUpdate {
                        metadata: Some(TaskMetadataUpdate(patch)),
                        ..Default::default()
                    },
                ),
            )
            .await
            .unwrap();
    }

    let result = second
        .update_task(
            &task.id,
            CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(delivered)),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        result.metadata,
        json!({
            "note": "first edit", "label": "second edit", "untouched": 42, "delivered": true,
            (AUTHOR_USER_KEY): "first",
        })
    );
}

#[tokio::test]
async fn cancelled_task_rejects_stale_dispatch_outcomes_without_events() {
    use crate::gateway::event_bus::GatewayEventBus;

    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("shared.sqlite");
    let bus = Arc::new(GatewayEventBus::new());
    let writer =
        SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus.clone());
    writer.migrate().await.unwrap();
    let dispatcher =
        SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus.clone());
    let task = writer
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            subject: "Dispatch".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    let claimed = dispatcher
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::InProgress),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut events = bus.subscribe();
    writer
        .edit_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Cancelled),
                result: Some("operator cancel".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(events.try_recv().unwrap().contains(".task.cancelled"));

    for status in [
        CoordTaskStatus::Failed,
        CoordTaskStatus::Pending,
        CoordTaskStatus::Completed,
        CoordTaskStatus::WaitingReview,
    ] {
        assert!(dispatcher
            .update_task_if_current(
                &claimed,
                CoordTaskUpdate {
                    status: Some(status),
                    result: Some("stale outcome".into()),
                    ..Default::default()
                }
            )
            .await
            .unwrap()
            .is_none());
    }
    let current = writer.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(current.status, CoordTaskStatus::Cancelled);
    assert_eq!(current.result.as_deref(), Some("operator cancel"));
    assert!(events.try_recv().is_err());
}

#[tokio::test]
async fn stale_retry_cannot_release_a_successor_claim() {
    let store = setup_store().await;
    let task = store
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            subject: "Retry".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    store.acquire_lock(&task.id, "worker").await.unwrap();
    let failed = store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Failed),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut foreign = failed.clone();
    foreign.scope = step_scope("foreign", "step");
    assert!(store.retry_task(&foreign).await.unwrap().is_none());
    let pending = store.retry_task(&failed).await.unwrap().unwrap();
    assert_eq!(pending.status, CoordTaskStatus::Pending);
    assert!(pending.locked_by.is_none());
    let successor = store
        .claim_scoped(&pending.scope, &pending, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    assert!(store.retry_task(&failed).await.unwrap().is_none());
    let current = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(current.status, CoordTaskStatus::InProgress);
    assert_eq!(current.locked_by, successor.locked_by);
}

#[tokio::test]
async fn expired_lock_preserves_the_current_attempt() {
    use crate::tasks::coordination::SettlementDisposition;
    let store = setup_store().await;
    let task = new_attempt_task(&store).await;
    let claim = crud::claim_scoped_at(
        &store,
        &task.scope,
        &task,
        ScheduledClaim::Run,
        now_epoch() - 60,
    )
    .await
    .unwrap()
    .unwrap();
    assert!(store.release_lock(&task.id, "worker").await.is_err());
    assert_eq!(store.release_stale_locks(30).await.unwrap(), 1);
    assert!(store.acquire_lock(&task.id, "successor").await.is_err());
    assert_eq!(
        store
            .settle_scheduled_run(&claim, completed_outcome(CoordTaskStatus::Completed))
            .await
            .unwrap(),
        SettlementDisposition::Applied
    );
    let settled = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(settled.status, CoordTaskStatus::Completed);
    assert_eq!(settled.locked_by, None);
    assert_eq!(
        store
            .settle_scheduled_run(&claim, completed_outcome(CoordTaskStatus::Completed))
            .await
            .unwrap(),
        SettlementDisposition::Stale
    );
}

async fn new_attempt_task(store: &SqliteCoordTaskStore) -> CoordTask {
    store
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            subject: "Scheduled task".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap()
}

fn completed_outcome(status: CoordTaskStatus) -> crate::tasks::coordination::ScheduledRunOutcome {
    crate::tasks::coordination::ScheduledRunOutcome {
        status: crate::tasks::coordination::TaskRunStatus::Completed,
        summary: Some("output".into()),
        error: None,
        update: CoordTaskUpdate {
            status: Some(status),
            result: Some("output".into()),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn run_history_records_each_claim_outcome_and_summary() {
    use crate::tasks::coordination::{ScheduledRunOutcome, SettlementDisposition, TaskRunStatus};

    let store = setup_store().await;
    let mut task = new_attempt_task(&store).await;
    let now = now_epoch();
    for (status, error, next_owner) in [
        (TaskRunStatus::Failed, "backend timeout", Some("agent-b")),
        (TaskRunStatus::Timeout, "slow tool", None),
    ] {
        let claim = crud::claim_scoped_at(&store, &task.scope, &task, ScheduledClaim::Run, now)
            .await
            .unwrap()
            .unwrap();
        let outcome = ScheduledRunOutcome {
            status,
            summary: None,
            error: Some(error.into()),
            update: CoordTaskUpdate {
                status: Some(CoordTaskStatus::Pending),
                owner: next_owner.map(String::from),
                ..Default::default()
            },
        };
        assert_eq!(
            store.settle_scheduled_run(&claim, outcome).await.unwrap(),
            SettlementDisposition::Applied
        );
        task = store.get_task(&task.id).await.unwrap().unwrap();
    }
    let last = crud::claim_scoped_at(&store, &task.scope, &task, ScheduledClaim::Run, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .settle_scheduled_run(&last, completed_outcome(CoordTaskStatus::Completed))
            .await
            .unwrap(),
        SettlementDisposition::Applied
    );

    let runs = store.list_task_runs(&task.id).await.unwrap();
    assert_eq!(runs.len(), 3);
    assert!(runs.iter().all(|run| run.ended_at.is_some()));
    assert_eq!(runs[0].status, TaskRunStatus::Failed);
    assert_eq!(runs[0].error.as_deref(), Some("backend timeout"));
    assert_eq!(runs[0].agent_id, "worker");
    assert_eq!(runs[1].status, TaskRunStatus::Timeout);
    assert_eq!(runs[1].error.as_deref(), Some("slow tool"));
    assert_eq!(runs[1].agent_id, "agent-b");
    assert_eq!(runs[2].id, last.claim_id().as_str());
    assert_eq!(runs[2].status, TaskRunStatus::Completed);
    assert_eq!(runs[2].summary.as_deref(), Some("output"));
}

#[tokio::test]
async fn successor_claim_survives_same_second_stale_settlement_and_cleanup() {
    use crate::gateway::event_bus::GatewayEventBus;
    use crate::tasks::coordination::{SettlementDisposition, TaskRunStatus};
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("claims.sqlite");
    let bus = Arc::new(GatewayEventBus::new());
    let first =
        SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus.clone());
    first.migrate().await.unwrap();
    let second =
        SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus.clone());
    let task = new_attempt_task(&first).await;
    let now = now_epoch();
    let old = crud::claim_scoped_at(&first, &task.scope, &task, ScheduledClaim::Run, now)
        .await
        .unwrap()
        .unwrap();
    let queued = second
        .complete_claim(
            &old,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Pending),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    let successor =
        crud::claim_scoped_at(&second, &queued.scope, &queued, ScheduledClaim::Run, now)
            .await
            .unwrap()
            .unwrap();
    assert_eq!(old.started_at, successor.started_at);
    assert_eq!(old.locked_at, successor.locked_at);
    assert_eq!(old.locked_by, successor.locked_by);
    assert_ne!(old.claim_id(), successor.claim_id());
    let mut events = bus.subscribe();
    assert!(first.release_lock(&task.id, "worker").await.is_err());
    assert!(first
        .complete_claim(
            &old,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Pending),
                ..Default::default()
            }
        )
        .await
        .unwrap()
        .is_none());
    assert_eq!(
        first
            .settle_scheduled_run(&old, completed_outcome(CoordTaskStatus::Completed))
            .await
            .unwrap(),
        SettlementDisposition::Stale
    );
    let after = second.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(after.claim_id.as_ref(), Some(successor.claim_id()));
    assert_eq!(after.status, CoordTaskStatus::InProgress);
    assert_eq!(after.locked_by.as_deref(), Some("worker"));
    assert_eq!(after.result, None);
    assert!(events.try_recv().is_err());
    let runs = second.list_task_runs(&task.id).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].id, old.claim_id().as_str());
    assert_eq!(runs[0].status, TaskRunStatus::Abandoned);
    assert_eq!(runs[1].id, successor.claim_id().as_str());
    assert_eq!(runs[1].status, TaskRunStatus::Running);
    assert_eq!(
        second
            .settle_scheduled_run(&successor, completed_outcome(CoordTaskStatus::Completed))
            .await
            .unwrap(),
        SettlementDisposition::Applied
    );
    assert!(events.try_recv().unwrap().contains(".task.completed"));
    assert!(events.try_recv().is_err());
    let serialized =
        serde_json::to_value(second.get_task(&task.id).await.unwrap().unwrap()).unwrap();
    assert!(serialized.get("claim_id").is_none());
}

#[tokio::test]
async fn review_cancel_interleaving_has_one_winner_and_cannot_stamp_successor() {
    use crate::tasks::coordination::{
        ReviewDisposition, ReviewerKind, TaskReviewDecision, TaskReviewVerdict,
    };
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("reviews.sqlite");
    let first = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    first.migrate().await.unwrap();
    let second = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    let task = new_attempt_task(&first).await;
    let now = now_epoch();
    let old = crud::claim_scoped_at(&first, &task.scope, &task, ScheduledClaim::Run, now)
        .await
        .unwrap()
        .unwrap();
    first
        .settle_scheduled_run(&old, completed_outcome(CoordTaskStatus::WaitingReview))
        .await
        .unwrap();
    let waiting = first.get_task(&task.id).await.unwrap().unwrap();
    let target = first.read_review_target(&waiting).await.unwrap().unwrap();
    let decision = |verdict| TaskReviewDecision {
        verdict,
        reviewer_kind: ReviewerKind::User,
        reviewer_id: Some("reviewer".into()),
    };
    let cancelled = second
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Cancelled),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        first
            .review_task_attempt(target.clone(), decision(TaskReviewVerdict::Approve))
            .await
            .unwrap(),
        ReviewDisposition::Stale
    );
    assert_eq!(
        first.get_task(&task.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Cancelled
    );
    let pending = second.retry_task(&cancelled).await.unwrap().unwrap();
    let successor =
        crud::claim_scoped_at(&second, &pending.scope, &pending, ScheduledClaim::Run, now)
            .await
            .unwrap()
            .unwrap();
    second
        .settle_scheduled_run(
            &successor,
            completed_outcome(CoordTaskStatus::WaitingReview),
        )
        .await
        .unwrap();
    assert_eq!(
        first
            .review_task_attempt(target, decision(TaskReviewVerdict::Approve))
            .await
            .unwrap(),
        ReviewDisposition::Stale
    );
    let waiting = second.get_task(&task.id).await.unwrap().unwrap();
    let target = second.read_review_target(&waiting).await.unwrap().unwrap();
    assert_eq!(
        first
            .review_task_attempt(target.clone(), decision(TaskReviewVerdict::Approve))
            .await
            .unwrap(),
        ReviewDisposition::Applied
    );
    assert_eq!(
        second
            .review_task_attempt(
                target,
                decision(TaskReviewVerdict::Fail {
                    replacement_result: None
                })
            )
            .await
            .unwrap(),
        ReviewDisposition::Stale
    );
    let rows = first.list_task_runs(&task.id).await.unwrap();
    assert_eq!(rows[0].review_verdict, None);
    assert_eq!(
        rows[1].review_verdict,
        Some(crate::tasks::coordination::ReviewVerdict::Approved)
    );
    let after = second.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(after.status, CoordTaskStatus::Completed);
    assert_eq!(after.result.as_deref(), Some("output"));
}

#[tokio::test]
async fn reopened_store_reclaims_runs_and_keeps_clarification_out_of_run_history() {
    use crate::tasks::coordination::{SettlementDisposition, TaskRunStatus};
    let directory = tempfile::tempdir().unwrap();
    let db = directory.path().join("reopen.sqlite");
    let before = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    before.migrate().await.unwrap();
    let task = new_attempt_task(&before).await;
    let orphan = before
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let question = new_attempt_task(&before).await;
    let clarification = before
        .claim_scoped(&question.scope, &question, ScheduledClaim::Clarification)
        .await
        .unwrap()
        .unwrap();
    drop(before);

    let after = SqliteCoordTaskStore::new(Connection::open(&db).unwrap());
    after.migrate().await.unwrap();
    let observed = after.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(observed.claim_id.as_ref(), Some(orphan.claim_id()));
    assert_eq!(after.abandon_orphaned_runs(&[]).await.unwrap(), 1);
    let pending = after
        .complete_claim(
            &observed,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Pending),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    let next = after
        .claim_scoped(&pending.scope, &pending, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after
            .settle_scheduled_run(&orphan, completed_outcome(CoordTaskStatus::Completed))
            .await
            .unwrap(),
        SettlementDisposition::Stale
    );
    let history = after.list_task_runs(&task.id).await.unwrap();
    assert_eq!(history[0].status, TaskRunStatus::Abandoned);
    assert_eq!(history[1].id, next.claim_id().as_str());
    assert_eq!(history[1].status, TaskRunStatus::Running);
    assert!(after.list_task_runs(&question.id).await.unwrap().is_empty());
    let parked = after.get_task(&question.id).await.unwrap().unwrap();
    assert_eq!(parked.status, CoordTaskStatus::Paused);
    assert_eq!(parked.claim_id.as_ref(), Some(clarification.claim_id()));
}

#[tokio::test]
async fn submitted_attempt_keeps_its_finished_run_reviewable() {
    use crate::tasks::coordination::{
        ReviewDisposition, ReviewerKind, TaskReviewDecision, TaskReviewVerdict,
    };
    let store = setup_store().await;
    let task = new_attempt_task(&store).await;
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let waiting = store
        .update_task_if_current(
            &claim,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::WaitingReview),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    store
        .settle_scheduled_run(&claim, completed_outcome(CoordTaskStatus::Completed))
        .await
        .unwrap();
    let result = store
        .submit_review(
            &waiting,
            TaskReviewDecision {
                verdict: TaskReviewVerdict::Approve,
                reviewer_kind: ReviewerKind::LeadAgent,
                reviewer_id: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(result, ReviewDisposition::Applied);
}

#[tokio::test]
async fn an_explicit_submission_can_be_reviewed_before_the_member_exits() {
    use crate::tasks::coordination::{
        ReviewDisposition, ReviewerKind, TaskReviewDecision, TaskReviewVerdict, TaskRunStatus,
    };
    let store = setup_store().await;
    let task = new_attempt_task(&store).await;
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let waiting = store
        .update_task_if_current(
            &claim,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::WaitingReview),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        store
            .submit_review(
                &waiting,
                TaskReviewDecision {
                    verdict: TaskReviewVerdict::Approve,
                    reviewer_kind: ReviewerKind::User,
                    reviewer_id: None,
                }
            )
            .await
            .unwrap(),
        ReviewDisposition::Applied
    );
    store
        .settle_scheduled_run(&claim, completed_outcome(CoordTaskStatus::Failed))
        .await
        .unwrap();
    let after = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(after.status, CoordTaskStatus::Completed);
    let run = &store.list_task_runs(&task.id).await.unwrap()[0];
    assert_eq!(run.status, TaskRunStatus::Completed);
    assert_eq!(
        run.review_verdict,
        Some(crate::tasks::coordination::ReviewVerdict::Approved)
    );
}

#[tokio::test]
async fn normal_retry_can_settle_after_workflow_pause_intent() {
    use crate::tasks::coordination::{SettlementDisposition, TaskRunStatus, PAUSED_FROM_KEY};
    let store = setup_store().await;
    let task = new_attempt_task(&store).await;
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(json!({PAUSED_FROM_KEY: "in_progress"}))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let mut outcome = completed_outcome(CoordTaskStatus::Pending);
    outcome.status = TaskRunStatus::Failed;
    assert_eq!(
        store.settle_scheduled_run(&claim, outcome).await.unwrap(),
        SettlementDisposition::Applied
    );
    assert_eq!(
        store.list_task_runs(&task.id).await.unwrap()[0].status,
        TaskRunStatus::Failed
    );
}

#[tokio::test]
async fn resumes_a_legacy_review_that_wrote_only_the_verdict() {
    use crate::tasks::coordination::{
        ReviewDisposition, ReviewerKind, TaskReviewDecision, TaskReviewVerdict, TaskRunStatus,
    };
    let store = setup_store().await;
    let task = new_attempt_task(&store).await;
    let run = store.start_task_run(&task.id, "worker").await.unwrap();
    store
        .finish_task_run(&run, TaskRunStatus::Completed, None, None)
        .await
        .unwrap();
    store.conn.lock().await.execute(
        "UPDATE coord_task_runs SET review_verdict = 'approved', reviewer_kind = 'user', reviewer_id = 'original' WHERE id = ?1",
        [&run],
    ).unwrap();
    let waiting = store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::WaitingReview),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let disposition = store
        .submit_review(
            &waiting,
            TaskReviewDecision {
                verdict: TaskReviewVerdict::Approve,
                reviewer_kind: ReviewerKind::User,
                reviewer_id: Some("retry".into()),
            },
        )
        .await
        .unwrap();
    assert_eq!(disposition, ReviewDisposition::Applied);
    let current = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(current.status, CoordTaskStatus::Completed);
    assert_eq!(
        store.list_task_runs(&task.id).await.unwrap()[0]
            .reviewer_id
            .as_deref(),
        Some("original")
    );
}

#[tokio::test]
async fn scheduling_and_manual_pause_respect_the_first_commit() {
    use crate::gateway::event_bus::GatewayEventBus;
    let bus = Arc::new(GatewayEventBus::new());
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap())
        .with_event_bus(bus.clone());
    store.migrate().await.unwrap();

    for pause_first in [true, false] {
        let selected = store
            .create_task(NewCoordTask {
                team_id: Some("claim-test".into()),
                subject: "Simulate selection".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: json!({"marker": true}),
            })
            .await
            .unwrap();
        let mut events = bus.subscribe();
        let expected = if pause_first {
            assert_eq!(
                store
                    .control_task(&selected.id, TaskControl::Pause)
                    .await
                    .unwrap(),
                CoordTaskStatus::Paused
            );
            assert!(store
                .claim_scoped(&selected.scope, &selected, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_none());
            assert!(store
                .claim_scoped(&selected.scope, &selected, ScheduledClaim::Clarification)
                .await
                .unwrap()
                .is_none());
            assert_eq!(
                store
                    .control_task(&selected.id, TaskControl::Pause)
                    .await
                    .unwrap(),
                CoordTaskStatus::Paused
            );
            CoordTaskStatus::Paused
        } else {
            let claimed = store
                .claim_scoped(&selected.scope, &selected, ScheduledClaim::Run)
                .await
                .unwrap()
                .unwrap();
            assert!(claimed.started_at.is_some());
            assert_eq!(claimed.started_at, claimed.locked_at);
            assert!(store
                .claim_scoped(&selected.scope, &selected, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_none());
            assert!(store
                .control_task(&selected.id, TaskControl::Pause)
                .await
                .is_err());
            CoordTaskStatus::InProgress
        };
        let task = store.get_task(&selected.id).await.unwrap().unwrap();
        assert_eq!(task.status, expected);
        assert_eq!(
            task.locked_by.as_deref(),
            (!pause_first).then_some("worker")
        );
        assert_eq!(task.metadata["marker"], true);
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event["data"]["task_id"], task.id);
        assert_eq!(event["data"]["status"], expected.as_str());
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
    }
}

#[tokio::test]
async fn clarification_claim_rechecks_selection_and_parks_before_delivery() {
    use crate::workflow::clarify::{
        CLARIFY_DELIVERED_AT_KEY, CLARIFY_DELIVERY_PENDING_KEY, CLARIFY_META_KEY, CLARIFY_OWNER,
    };

    let store = setup_store().await;
    let selected = store
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            subject: "Ask for input".into(),
            description: String::new(),
            owner: Some(CLARIFY_OWNER.into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({CLARIFY_META_KEY: {}}),
        })
        .await
        .unwrap();
    let fresh = store
        .update_task(
            &selected.id,
            CoordTaskUpdate {
                metadata: Some(super::super::TaskMetadataUpdate(
                    json!({CLARIFY_META_KEY: {}, "input_version": 2}),
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(store
        .claim_scoped(&selected.scope, &selected, ScheduledClaim::Clarification)
        .await
        .unwrap()
        .is_none());
    let claimed = store
        .claim_scoped(&fresh.scope, &fresh, ScheduledClaim::Clarification)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claimed.status, CoordTaskStatus::Paused);
    assert_eq!(claimed.locked_by.as_deref(), Some(CLARIFY_OWNER));
    assert_eq!(claimed.started_at, None);
    assert_eq!(claimed.metadata["input_version"], 2);
    assert_eq!(
        claimed.metadata[CLARIFY_DELIVERY_PENDING_KEY],
        claimed.locked_at.unwrap()
    );
    assert!(store
        .claim_scoped(&fresh.scope, &fresh, ScheduledClaim::Clarification)
        .await
        .unwrap()
        .is_none());
    let delivered = store
        .complete_claim(
            &claimed,
            CoordTaskUpdate {
                metadata: Some(super::super::TaskMetadataUpdate(json!({
                    CLARIFY_DELIVERED_AT_KEY: 1,
                    CLARIFY_DELIVERY_PENDING_KEY: null,
                }))),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(delivered.locked_by, None);
    assert_eq!(delivered.metadata[CLARIFY_DELIVERED_AT_KEY], 1);
    assert!(delivered
        .metadata
        .get(CLARIFY_DELIVERY_PENDING_KEY)
        .is_none());
    let reply = store
        .update_task_if_current(
            &delivered,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                result: Some("User answer".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reply.result.as_deref(), Some("User answer"));
}

#[tokio::test]
async fn manual_resume_restores_legacy_review_and_retains_metadata() {
    let store = setup_store().await;
    let task = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Restore parked review".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Paused),
                metadata: Some(super::super::TaskMetadataUpdate(
                    json!({"paused_from": "waiting_review", "worker_marker": true}),
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    assert_eq!(
        store
            .control_task(&task.id, TaskControl::Resume)
            .await
            .unwrap(),
        CoordTaskStatus::WaitingReview
    );
    let task = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(task.status, CoordTaskStatus::WaitingReview);
    assert_eq!(task.metadata, json!({"worker_marker": true}));
    assert!(store
        .control_task(&task.id, TaskControl::Pause)
        .await
        .is_err());
}

fn ordered_workflow_tasks(run_id: &str, revision: &str) -> Vec<NewCoordTask> {
    use crate::workflow::compile::{
        WORKFLOW_DEFINITION_REVISION_KEY, WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY,
    };
    [("first", vec![]), ("second", vec!["first".into()])]
        .into_iter()
        .map(|(step, blocked_by)| NewCoordTask {
            team_id: Some("ordered-team".into()),
            subject: step.into(),
            description: format!("do {step}"),
            owner: Some("agent".into()),
            priority: Priority::Normal,
            blocked_by,
            metadata: json!({
                WORKFLOW_RUN_ID_KEY: run_id,
                WORKFLOW_STEP_KEY: step,
                WORKFLOW_DEFINITION_REVISION_KEY: revision,
            }),
        })
        .collect()
}

#[tokio::test]
async fn ordered_workflow_replays_one_atomic_materialization() {
    use crate::gateway::{
        caller_identity::CALLER_USER, event_bus::GatewayEventBus, execution_engine::AUTHOR_USER_KEY,
    };
    use crate::tasks::coordination::TaskObservation;

    let bus = Arc::new(GatewayEventBus::new());
    let mut events = bus.subscribe();
    let path = tempfile::tempdir().unwrap();
    let db = path.path().join("tasks.sqlite");
    let store =
        SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus.clone());
    store.migrate().await.unwrap();
    let launch = ordered_workflow_tasks("stable-run", "rev-1");
    let created = CALLER_USER
        .scope(
            Some("u-original".into()),
            store.create_workflow_tasks("stable-run", launch.clone()),
        )
        .await
        .unwrap();
    assert_eq!(created[0].status, CoordTaskStatus::Pending);
    assert_eq!(created[1].status, CoordTaskStatus::Blocked);
    assert_eq!(created[1].dependencies, [created[0].id.clone()]);
    for task in &created {
        assert_eq!(task.metadata[AUTHOR_USER_KEY], "u-original");
        let event = events.try_recv().unwrap();
        assert!(event.contains(r#""topic":"team.ordered-team.task.created""#));
        assert!(event.contains(&task.id));
    }

    store
        .update_task(
            &created[0].id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                result: Some("original result".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    events.try_recv().unwrap();
    let TaskObservation::Snapshot { cut, .. } = store
        .read_task_observation("ordered-team", None)
        .await
        .unwrap()
    else {
        panic!("expected a team snapshot")
    };
    drop(store);

    let reopened = SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus);
    reopened.migrate().await.unwrap();
    let replay = CALLER_USER
        .scope(
            Some("u-replay".into()),
            reopened.create_workflow_tasks("stable-run", launch.clone()),
        )
        .await
        .unwrap();
    assert_eq!(replay[0].id, created[0].id);
    assert_eq!(replay[1].id, created[1].id);
    assert_eq!(replay[0].metadata[AUTHOR_USER_KEY], "u-original");
    assert_eq!(replay[0].result.as_deref(), Some("original result"));
    assert_eq!(replay[0].status, CoordTaskStatus::Completed);
    assert_eq!(replay[1].status, CoordTaskStatus::Pending);
    assert_eq!(replay[1].dependencies, [created[0].id.clone()]);

    let mut changed = launch.clone();
    changed[0].description.push_str(" with changed input");
    for conflict in [changed, ordered_workflow_tasks("stable-run", "rev-2")] {
        let error = reopened
            .create_workflow_tasks("stable-run", conflict)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("different launch request"));
    }
    assert!(matches!(
        reopened.read_task_observation("ordered-team", Some(cut)).await.unwrap(),
        TaskObservation::Unchanged { cut: replay_cut } if replay_cut == cut
    ));
    assert!(matches!(
        events.try_recv(),
        Err(tokio::sync::broadcast::error::TryRecvError::Empty)
    ));

    assert_eq!(reopened.delete_team_tasks("ordered-team").await.unwrap(), 2);
    let error = reopened
        .create_workflow_tasks("stable-run", launch)
        .await
        .unwrap_err();
    assert!(error.to_string().contains("is missing task"));
    assert!(reopened.get_task(&created[0].id).await.unwrap().is_none());
    assert!(reopened.get_task(&created[1].id).await.unwrap().is_none());
}

#[tokio::test]
async fn ordered_workflow_rolls_back_rows_edges_and_observation_on_insert_and_commit_failure() {
    use crate::gateway::event_bus::GatewayEventBus;
    use crate::tasks::coordination::TaskObservation;

    let bus = Arc::new(GatewayEventBus::new());
    let mut events = bus.subscribe();
    let store = setup_store().await.with_event_bus(bus);
    let TaskObservation::Snapshot { cut, .. } = store
        .read_task_observation("ordered-team", None)
        .await
        .unwrap()
    else {
        panic!("expected an empty team snapshot")
    };
    let handle = store.connection_handle();
    let launch = ordered_workflow_tasks("rollback-run", "rev-1");
    for (setup, message) in [
        (
            "CREATE TRIGGER injected_failure BEFORE INSERT ON coord_task_dependencies
          BEGIN SELECT RAISE(ABORT, 'injected edge failure'); END;",
            "injected edge failure",
        ),
        (
            "CREATE TABLE missing_parent (id TEXT PRIMARY KEY);
          CREATE TABLE deferred_child (parent TEXT REFERENCES missing_parent(id)
              DEFERRABLE INITIALLY DEFERRED);
          CREATE TRIGGER injected_failure AFTER INSERT ON coord_task_dependencies
          BEGIN INSERT INTO deferred_child VALUES ('missing'); END;",
            "FOREIGN KEY constraint failed",
        ),
    ] {
        handle.lock().await.execute_batch(setup).unwrap();
        let error = store
            .create_workflow_tasks("rollback-run", launch.clone())
            .await
            .unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
        {
            let conn = handle.lock().await;
            assert!(conn.is_autocommit());
            let counts: (i64, i64, i64) = conn
                .query_row(
                    "SELECT (SELECT count(*) FROM coord_tasks),
                        (SELECT count(*) FROM coord_task_dependencies),
                        (SELECT count(*) FROM coord_workflow_runs)",
                    [],
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
                )
                .unwrap();
            assert_eq!(counts, (0, 0, 0));
            conn.execute_batch("DROP TRIGGER injected_failure;")
                .unwrap();
        }
        assert!(matches!(
            store.read_task_observation("ordered-team", Some(cut)).await.unwrap(),
            TaskObservation::Unchanged { cut: unchanged } if unchanged == cut
        ));
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
    }

    let created = store
        .create_workflow_tasks("rollback-run", launch)
        .await
        .unwrap();
    let TaskObservation::Snapshot {
        cut: after,
        tasks,
        truncated,
        ..
    } = store
        .read_task_observation("ordered-team", Some(cut))
        .await
        .unwrap()
    else {
        panic!("expected the whole ordered run")
    };
    assert_eq!(after.revision, cut.revision + 3); // Two rows and one edge.
    assert!(!truncated);
    assert_eq!(tasks.len(), 2);
    assert_eq!(created[1].dependencies, [created[0].id.clone()]);
}

#[tokio::test]
async fn ordered_workflow_rejects_malformed_logical_batches_before_reserving_id() {
    use crate::workflow::compile::{WORKFLOW_DEFINITION_REVISION_KEY, WORKFLOW_STEP_KEY};

    let store = setup_store().await;
    let launch = ordered_workflow_tasks("logical-run", "rev-1");
    let mut duplicate_step = launch.clone();
    duplicate_step[1].metadata[WORKFLOW_STEP_KEY] = json!("first");
    let mut canonical_id_as_predecessor = launch.clone();
    canonical_id_as_predecessor[1].blocked_by = vec![uuid::Uuid::new_v4().to_string()];
    let mut duplicate_predecessor = launch.clone();
    duplicate_predecessor[1].blocked_by.push("first".into());
    let mut mixed_revision = launch.clone();
    mixed_revision[1].metadata[WORKFLOW_DEFINITION_REVISION_KEY] = json!("rev-2");
    for (malformed, message) in [
        (duplicate_step, "repeats logical step"),
        (canonical_id_as_predecessor, "preceding logical step"),
        (duplicate_predecessor, "preceding logical step"),
        (
            mixed_revision,
            "mismatched team, run ID, or definition revision",
        ),
        (
            ordered_workflow_tasks("logical-run", ""),
            "requires a definition revision",
        ),
    ] {
        let error = store
            .create_workflow_tasks("logical-run", malformed)
            .await
            .unwrap_err();
        assert!(error.to_string().contains(message), "{error}");
    }
    assert!(store
        .list_tasks(CoordTaskFilter::default())
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .create_workflow_tasks("logical-run", launch)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn test_create_and_get_task() {
    let store = setup_store().await;

    let task = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Write tests".into(),
            description: "Unit tests for store".into(),
            owner: Some("agent-1".into()),
            priority: Priority::High,
            blocked_by: vec![],
            metadata: json!({"tag": "test"}),
        })
        .await
        .unwrap();

    assert_eq!(task.subject, "Write tests");
    assert_eq!(task.description, "Unit tests for store");
    assert_eq!(task.owner.as_deref(), Some("agent-1"));
    assert_eq!(task.priority, Priority::High);
    assert_eq!(task.status, CoordTaskStatus::Pending);
    assert_eq!(task.metadata["tag"], "test");
    assert!(task.dependencies.is_empty());
    assert!(task.started_at.is_none());
    assert!(task.completed_at.is_none());

    // Get by id
    let fetched = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(fetched.id, task.id);
    assert_eq!(fetched.subject, "Write tests");
}

#[tokio::test]
async fn test_list_tasks_with_filter() {
    let store = setup_store().await;

    let _t1 = store
        .create_task(NewCoordTask {
            team_id: Some("team-1".into()),
            subject: "Task A".into(),
            description: "".into(),
            owner: Some("agent-1".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let _t2 = store
        .create_task(NewCoordTask {
            team_id: Some("team-1".into()),
            subject: "Task B".into(),
            description: "".into(),
            owner: Some("agent-2".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let _t3 = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Task C".into(),
            description: "".into(),
            owner: Some("agent-1".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    // Filter by team
    let by_team = store
        .list_tasks(CoordTaskFilter {
            team_id: Some("team-1".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(by_team.len(), 2);

    // (Owner filtering was removed from `CoordTaskFilter` in 503bd9993 — the
    // field had no production consumer. `CoordTask.owner` itself still exists
    // and is asserted elsewhere; only the filter arm is gone.)

    // No filter
    let all = store.list_tasks(CoordTaskFilter::default()).await.unwrap();
    assert_eq!(all.len(), 3);
}

#[tokio::test]
async fn test_derived_blocked_status() {
    let store = setup_store().await;

    // Create A (no deps) — should be Pending
    let a = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Task A".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();
    assert_eq!(a.status, CoordTaskStatus::Pending);

    // Create B (blocked by A) — should be Blocked
    let b = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Task B".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![a.id.clone()],
            metadata: json!({}),
        })
        .await
        .unwrap();
    assert_eq!(b.status, CoordTaskStatus::Blocked);
    assert_eq!(b.dependencies, vec![a.id.clone()]);

    // Complete A
    store
        .update_task(
            &a.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    // Now B should be Pending (all deps completed)
    let b2 = store.get_task(&b.id).await.unwrap().unwrap();
    assert_eq!(b2.status, CoordTaskStatus::Pending);
}

#[tokio::test]
async fn test_get_newly_unblocked() {
    let store = setup_store().await;

    // Chain: A → B → C
    let a = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "A".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let b = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "B".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![a.id.clone()],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let c = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "C".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![b.id.clone()],
            metadata: json!({}),
        })
        .await
        .unwrap();

    // Complete A → B should become unblocked
    store
        .update_task(
            &a.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let unblocked = store.get_newly_unblocked(&a.id).await.unwrap();
    assert_eq!(unblocked.len(), 1);
    assert_eq!(unblocked[0].id, b.id);

    // C should NOT be unblocked yet (B is still pending)
    let unblocked_c = store.get_newly_unblocked(&b.id).await.unwrap();
    assert!(unblocked_c.is_empty());

    // Complete B → C should become unblocked
    store
        .update_task(
            &b.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let unblocked2 = store.get_newly_unblocked(&b.id).await.unwrap();
    assert_eq!(unblocked2.len(), 1);
    assert_eq!(unblocked2[0].id, c.id);
}

#[tokio::test]
async fn test_acquire_and_release_lock() {
    let store = setup_store().await;

    let task = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Lockable".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    // Acquire lock
    store.acquire_lock(&task.id, "agent-1").await.unwrap();
    let t = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(t.locked_by.as_deref(), Some("agent-1"));
    assert!(t.locked_at.is_some());

    // Re-acquire by the same agent is a domain rejection too: a second
    // dispatcher loop under the same identity must not take over a hold
    // that is already in flight (it would reset `locked_at`).
    let re_acquire = store.acquire_lock(&task.id, "agent-1").await;
    assert!(re_acquire.is_err(), "re-acquire must be rejected");

    // Fail by different agent
    let err = store.acquire_lock(&task.id, "agent-2").await;
    assert!(err.is_err());

    // Release
    store.release_lock(&task.id, "agent-1").await.unwrap();
    let t2 = store.get_task(&task.id).await.unwrap().unwrap();
    assert!(t2.locked_by.is_none());
    assert!(t2.locked_at.is_none());

    // Now different agent can acquire
    store.acquire_lock(&task.id, "agent-2").await.unwrap();
    let t3 = store.get_task(&task.id).await.unwrap().unwrap();
    assert_eq!(t3.locked_by.as_deref(), Some("agent-2"));
}

#[tokio::test]
async fn test_release_stale_locks() {
    let store = setup_store().await;

    let task = store
        .create_task(NewCoordTask {
            team_id: Some("team".into()),
            subject: "Stale lock".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    // Acquire lock
    store.acquire_lock(&task.id, "agent-1").await.unwrap();

    // Manually backdate locked_at to 1 hour ago
    {
        let conn = store.conn.lock().await;
        let old_time = now_epoch() - 3600;
        conn.execute(
            "UPDATE coord_tasks SET locked_at = ?1 WHERE id = ?2",
            params![old_time, task.id],
        )
        .unwrap();
    }

    // Release stale locks with 30 min max age
    let released = store.release_stale_locks(1800).await.unwrap();
    assert_eq!(released, 1);

    // Verify lock is released
    let t = store.get_task(&task.id).await.unwrap().unwrap();
    assert!(t.locked_by.is_none());
    assert!(t.locked_at.is_none());
}

#[tokio::test]
async fn with_event_bus_attaches_bus_without_breaking_existing_methods() {
    use crate::gateway::event_bus::GatewayEventBus;
    let conn = Connection::open_in_memory().expect("open in-memory db");
    let bus = std::sync::Arc::new(GatewayEventBus::new());
    let store = SqliteCoordTaskStore::new(conn).with_event_bus(bus);
    store.migrate().await.expect("migrate");

    // Existing CRUD still works after bus injection
    let task = store
        .create_task(NewCoordTask {
            team_id: Some("team-X".into()),
            subject: "ping".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();
    assert_eq!(task.team_id.as_deref(), Some("team-X"));
}

#[tokio::test]
async fn create_and_update_emit_team_task_topics() {
    use crate::gateway::event_bus::GatewayEventBus;
    let conn = Connection::open_in_memory().expect("open in-memory db");
    let bus = std::sync::Arc::new(GatewayEventBus::new());
    let mut rx = bus.subscribe();
    let store = SqliteCoordTaskStore::new(conn).with_event_bus(bus);
    store.migrate().await.expect("migrate");

    let task = store
        .create_task(NewCoordTask {
            team_id: Some("team-T".into()),
            subject: "do".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let evt = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
        .await
        .expect("event received in time")
        .expect("event payload");
    assert!(
        evt.contains(r#""topic":"team.team-T.task.created""#),
        "got: {evt}"
    );
    assert!(
        evt.contains(&task.id),
        "topic payload missing task id: {evt}"
    );

    let _ = store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::InProgress),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let evt2 = tokio::time::timeout(std::time::Duration::from_millis(200), rx.recv())
        .await
        .expect("update event received in time")
        .expect("update event payload");
    assert!(
        evt2.contains(r#""topic":"team.team-T.task.updated""#),
        "got: {evt2}"
    );
}

#[tokio::test]
async fn list_tasks_derives_blocked_in_a_single_pass() {
    let store = setup_store().await;

    let a = store
        .create_task(NewCoordTask {
            team_id: Some("T".into()),
            subject: "A".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();
    let b = store
        .create_task(NewCoordTask {
            team_id: Some("T".into()),
            subject: "B".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![a.id.clone()],
            metadata: json!({}),
        })
        .await
        .unwrap();
    let c = store
        .create_task(NewCoordTask {
            team_id: Some("T".into()),
            subject: "C".into(),
            description: "".into(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![b.id.clone()],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let all = store
        .list_tasks(CoordTaskFilter {
            team_id: Some("T".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let by_id: std::collections::HashMap<_, _> = all.iter().map(|t| (t.id.clone(), t)).collect();
    assert_eq!(by_id[&a.id].status, CoordTaskStatus::Pending);
    assert_eq!(by_id[&b.id].status, CoordTaskStatus::Blocked);
    assert_eq!(by_id[&c.id].status, CoordTaskStatus::Blocked);
}

#[tokio::test]
async fn create_task_broadcasts_team_task_assigned_and_updated() {
    // GlobalBus is a singleton; filter by the unique team_id this test owns
    // so we don't collide with sibling tests in the same binary.
    let team_id = format!("team-broadcast-{}", uuid::Uuid::new_v4());
    let store = setup_store().await;
    let mut rx = crate::event::GlobalBus::global().subscribe_broadcast();

    let task = store
        .create_task(NewCoordTask {
            team_id: Some(team_id.clone()),
            subject: "wired".into(),
            description: "".into(),
            owner: Some("agent-x".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    // Drain receiver looking for our 2 expected events. Cap by elapsed
    // time so the test exits even if GlobalBus is heavily contested.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut saw_assigned = false;
    let mut saw_updated = false;
    while std::time::Instant::now() < deadline && !(saw_assigned && saw_updated) {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(global_evt)) => match &global_evt.event {
                crate::event::AlephEvent::TeamTaskAssigned {
                    team_id: tid,
                    task_id,
                    assignee_id,
                } if tid == &team_id && task_id == &task.id => {
                    assert_eq!(assignee_id, "agent-x");
                    saw_assigned = true;
                }
                crate::event::AlephEvent::TeamTaskUpdated {
                    team_id: tid,
                    task_id,
                    status,
                    previous_status,
                } if tid == &team_id && task_id == &task.id => {
                    assert_eq!(status, "pending");
                    assert_eq!(previous_status, &None);
                    saw_updated = true;
                }
                _ => {}
            },
            _ => break,
        }
    }
    assert!(saw_assigned, "TeamTaskAssigned not broadcast");
    assert!(saw_updated, "TeamTaskUpdated not broadcast");
}

#[tokio::test]
async fn update_task_broadcasts_assignment_and_status_transitions() {
    let team_id = format!("team-transitions-{}", uuid::Uuid::new_v4());
    let store = setup_store().await;
    let task = store
        .create_task(NewCoordTask {
            team_id: Some(team_id.clone()),
            subject: "wired transitions".into(),
            description: "".into(),
            owner: Some("agent-before".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();
    let mut rx = crate::event::GlobalBus::global().subscribe_broadcast();

    store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::WaitingReview),
                owner: Some("agent-after".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut saw_assignment = false;
    let mut saw_update = false;
    while std::time::Instant::now() < deadline && !(saw_assignment && saw_update) {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(global_evt)) => match &global_evt.event {
                crate::event::AlephEvent::TeamTaskAssigned {
                    team_id: tid,
                    task_id,
                    assignee_id,
                } if tid == &team_id && task_id == &task.id => {
                    assert_eq!(assignee_id, "agent-after");
                    saw_assignment = true;
                }
                crate::event::AlephEvent::TeamTaskUpdated {
                    team_id: tid,
                    task_id,
                    status,
                    previous_status,
                } if tid == &team_id && task_id == &task.id => {
                    assert_eq!(status, "waiting_review");
                    assert_eq!(previous_status.as_deref(), Some("pending"));
                    saw_update = true;
                }
                _ => {}
            },
            _ => break,
        }
    }
    assert!(saw_assignment, "owner change was not broadcast");
    assert!(saw_update, "status transition was not broadcast");

    store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::WaitingReview),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    while std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(global_evt)) => {
                if let crate::event::AlephEvent::TeamTaskUpdated {
                    team_id: tid,
                    task_id,
                    previous_status,
                    ..
                } = &global_evt.event
                {
                    if tid == &team_id && task_id == &task.id {
                        assert_eq!(previous_status.as_deref(), Some("waiting_review"));
                        return;
                    }
                }
            }
            _ => break,
        }
    }
    panic!("repeat waiting_review update was not broadcast");
}

#[tokio::test]
async fn update_task_completed_broadcasts_team_task_completed_with_summary() {
    let team_id = format!("team-complete-{}", uuid::Uuid::new_v4());
    let store = setup_store().await;
    let task = store
        .create_task(NewCoordTask {
            team_id: Some(team_id.clone()),
            subject: "wire-complete".into(),
            description: "".into(),
            owner: Some("agent-y".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({}),
        })
        .await
        .unwrap();

    let mut rx = crate::event::GlobalBus::global().subscribe_broadcast();
    let summary_text = "the agent's last reply";
    store
        .update_task(
            &task.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                result: Some(summary_text.to_string()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(500);
    let mut got = false;
    while std::time::Instant::now() < deadline {
        let remaining = deadline.saturating_duration_since(std::time::Instant::now());
        match tokio::time::timeout(remaining, rx.recv()).await {
            Ok(Ok(global_evt)) => {
                if let crate::event::AlephEvent::TeamTaskCompleted {
                    team_id: tid,
                    task_id,
                    result_summary,
                } = &global_evt.event
                {
                    if tid == &team_id && task_id == &task.id {
                        assert_eq!(result_summary.as_deref(), Some(summary_text));
                        got = true;
                        break;
                    }
                }
            }
            _ => break,
        }
    }
    assert!(got, "TeamTaskCompleted not broadcast");
}

#[tokio::test]
async fn delete_team_tasks_removes_tasks_and_children() {
    let store = setup_store().await;
    let t = store
        .create_task(NewCoordTask {
            team_id: Some("team-A".into()),
            subject: "s".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    // Add an observable child row (comment)
    store
        .add_task_comment(&t.id, "author", "body")
        .await
        .unwrap();

    let n = store.delete_team_tasks("team-A").await.unwrap();
    assert_eq!(n, 1);
    assert!(
        store.get_task(&t.id).await.unwrap().is_none(),
        "task should be gone"
    );
    assert!(
        store.list_task_comments(&t.id).await.unwrap().is_empty(),
        "child comments should be deleted"
    );
}

#[tokio::test]
async fn list_tasks_orders_by_priority_then_created() {
    let store = setup_store().await;

    // Insert in a deliberately scrambled order so created_at cannot
    // accidentally produce the expected sequence on its own.
    let mk = |subject: &'static str, priority: Priority| NewCoordTask {
        team_id: Some("T".into()),
        subject: subject.into(),
        description: "".into(),
        owner: None,
        priority,
        blocked_by: vec![],
        metadata: json!({}),
    };
    let low = store.create_task(mk("low", Priority::Low)).await.unwrap();
    let critical = store
        .create_task(mk("critical", Priority::Critical))
        .await
        .unwrap();
    let normal_old = store
        .create_task(mk("normal-old", Priority::Normal))
        .await
        .unwrap();
    let high = store.create_task(mk("high", Priority::High)).await.unwrap();
    let normal_new = store
        .create_task(mk("normal-new", Priority::Normal))
        .await
        .unwrap();

    // `created_at` is second-granularity, so all five inserts land in the
    // same second and the same-priority tiebreak would be undefined.
    // Backdate normal_old so the `created_at ASC` tiebreak is deterministic.
    {
        let conn = store.conn.lock().await;
        conn.execute(
            "UPDATE coord_tasks SET created_at = created_at - 100 WHERE id = ?1",
            params![normal_old.id],
        )
        .unwrap();
    }

    let ordered = store
        .list_tasks(CoordTaskFilter {
            team_id: Some("T".into()),
            ..Default::default()
        })
        .await
        .unwrap();

    let ids: Vec<&str> = ordered.iter().map(|t| t.id.as_str()).collect();
    // critical → high → normal (oldest-first within tie) → low
    assert_eq!(
        ids,
        vec![
            critical.id.as_str(),
            high.id.as_str(),
            normal_old.id.as_str(),
            normal_new.id.as_str(),
            low.id.as_str(),
        ]
    );
}

#[tokio::test]
async fn delete_team_tasks_cascades_all_child_tables() {
    let store = setup_store().await;

    // Team A: two tasks with full child row coverage on one of them.
    let t_a1 = store
        .create_task(NewCoordTask {
            team_id: Some("team-A".into()),
            subject: "A1".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    let t_a2 = store
        .create_task(NewCoordTask {
            team_id: Some("team-A".into()),
            subject: "A2".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            // t_a2 depends on t_a1, so both sides of the dep live in team A.
            blocked_by: vec![t_a1.id.clone()],
            metadata: json!({}),
        })
        .await
        .unwrap();

    // Per-attempt run on t_a1.
    let run_id = store.start_task_run(&t_a1.id, "worker-A").await.unwrap();
    store
        .finish_task_run(
            &run_id,
            crate::tasks::coordination::TaskRunStatus::Completed,
            Some("done".into()),
            None,
        )
        .await
        .unwrap();

    // Comment on t_a1.
    store
        .add_task_comment(&t_a1.id, "author", "body")
        .await
        .unwrap();

    // Exit journal on t_a1.
    store
        .upsert_task_journal(crate::tasks::coordination::NewTaskExitJournal {
            task_id: t_a1.id.clone(),
            agent_id: "worker-A".into(),
            summary: "exit".into(),
            decisions: vec!["d1".into()],
            artifacts_ref: vec!["a1".into()],
            next_steps: vec!["n1".into()],
            confidence: Some(80),
        })
        .await
        .unwrap();

    // Team B: a sibling task that must survive team A's delete.
    let t_b = store
        .create_task(NewCoordTask {
            team_id: Some("team-B".into()),
            subject: "B".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({}),
        })
        .await
        .unwrap();
    store
        .add_task_comment(&t_b.id, "author", "untouched")
        .await
        .unwrap();

    // Pre-conditions: every child table has rows for t_a1 and team B is intact.
    assert_eq!(store.list_task_comments(&t_a1.id).await.unwrap().len(), 1);
    assert_eq!(store.list_task_runs(&t_a1.id).await.unwrap().len(), 1);
    assert!(store.get_task_journal(&t_a1.id).await.unwrap().is_some());
    assert!(store
        .get_dependencies(&t_a2.id)
        .await
        .unwrap()
        .contains(&t_a1.id));

    // Delete team A — single statement should cascade every child table.
    let n = store.delete_team_tasks("team-A").await.unwrap();
    assert_eq!(n, 2, "return count = parent rows deleted, not children");

    assert!(store.get_task(&t_a1.id).await.unwrap().is_none());
    assert!(store.get_task(&t_a2.id).await.unwrap().is_none());
    assert!(
        store.list_task_comments(&t_a1.id).await.unwrap().is_empty(),
        "comments must cascade"
    );
    assert!(
        store.list_task_runs(&t_a1.id).await.unwrap().is_empty(),
        "runs must cascade"
    );
    assert!(
        store.get_task_journal(&t_a1.id).await.unwrap().is_none(),
        "journal must cascade"
    );
    assert!(
        store.get_dependencies(&t_a2.id).await.unwrap().is_empty(),
        "dependencies must cascade on both task_id and depends_on"
    );

    // Team B untouched.
    assert!(store.get_task(&t_b.id).await.unwrap().is_some());
    assert_eq!(store.list_task_comments(&t_b.id).await.unwrap().len(), 1);
}

/// Tolerant fan-in: a task stamped `tolerate_failed_deps` stops waiting on a
/// dependency that ended `failed` — it is Pending (ready), never
/// `Unsatisfiable` — while an unstamped sibling on the same edge stays
/// `Unsatisfiable`. Both read paths must agree: `get_task` derives per row
/// (`row_decode::derive_status`) and `list_tasks` derives from a counting join,
/// two hand-copied expressions of one rule.
#[tokio::test]
async fn tolerant_dependent_of_a_failed_dep_is_ready_on_both_read_paths() {
    let store = setup_store().await;
    let new = |subject: &str, deps: Vec<String>, meta: serde_json::Value| NewCoordTask {
        team_id: Some("team-tol".into()),
        subject: subject.into(),
        description: String::new(),
        owner: Some("agent-1".into()),
        priority: Priority::Normal,
        blocked_by: deps,
        metadata: meta,
    };

    let upstream = store
        .create_task(new("upstream", vec![], json!({})))
        .await
        .unwrap();
    let tolerant = store
        .create_task(new(
            "synthesis",
            vec![upstream.id.clone()],
            json!({ "tolerate_failed_deps": true }),
        ))
        .await
        .unwrap();
    let strict = store
        .create_task(new("strict", vec![upstream.id.clone()], json!({})))
        .await
        .unwrap();

    // While the upstream is merely pending, BOTH dependents are Blocked —
    // tolerance is about dead deps, not about skipping the wait.
    assert_eq!(
        store.get_task(&tolerant.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Blocked,
        "a live upstream still blocks a tolerant task"
    );

    store
        .update_task(
            &upstream.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Failed),
                result: Some("boom".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    assert_eq!(
        store.get_task(&tolerant.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Pending,
        "get_task: a tolerant dependent runs after its dep failed"
    );
    assert_eq!(
        store.get_task(&strict.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Unsatisfiable,
        "get_task: an unstamped dependent is still structurally dead"
    );

    let listed = store
        .list_tasks(CoordTaskFilter {
            team_id: Some("team-tol".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    let status_of = |id: &str| listed.iter().find(|t| t.id == id).unwrap().status;
    assert_eq!(
        status_of(&tolerant.id),
        CoordTaskStatus::Pending,
        "list_tasks agrees with get_task — the dispatcher only ever sees this path"
    );
    assert_eq!(status_of(&strict.id), CoordTaskStatus::Unsatisfiable);
}

/// Tolerance is per-dependency-state, not per-task: one failed dep and one
/// still-running dep leaves a tolerant task `Blocked`, because the live one may
/// still deliver. (The bug this pins would be reading the flag as "ignore all
/// deps".)
#[tokio::test]
async fn tolerant_task_with_a_live_dep_left_is_still_blocked() {
    let store = setup_store().await;
    let new = |subject: &str, deps: Vec<String>, meta: serde_json::Value| NewCoordTask {
        team_id: Some("team-tol2".into()),
        subject: subject.into(),
        description: String::new(),
        owner: Some("agent-1".into()),
        priority: Priority::Normal,
        blocked_by: deps,
        metadata: meta,
    };
    let dead = store
        .create_task(new("dead", vec![], json!({})))
        .await
        .unwrap();
    let live = store
        .create_task(new("live", vec![], json!({})))
        .await
        .unwrap();
    let tolerant = store
        .create_task(new(
            "synthesis",
            vec![dead.id.clone(), live.id.clone()],
            json!({ "tolerate_failed_deps": true }),
        ))
        .await
        .unwrap();

    store
        .update_task(
            &dead.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Failed),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    assert_eq!(
        store.get_task(&tolerant.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Blocked,
        "one dep is dead, but the other can still arrive"
    );
    let listed = store
        .list_tasks(CoordTaskFilter {
            team_id: Some("team-tol2".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        listed.iter().find(|t| t.id == tolerant.id).unwrap().status,
        CoordTaskStatus::Blocked
    );

    // The live dep completing is what releases it.
    store
        .update_task(
            &live.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(
        store.get_task(&tolerant.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Pending
    );
}

/// `get_newly_unblocked` answers for the FAILURE transition too: a tolerant
/// dependent whose last blocking dep just failed is now runnable, and a caller
/// asking "what did this transition release?" must be told. The strict
/// dependent on the same edge is not released.
#[tokio::test]
async fn get_newly_unblocked_reports_a_tolerant_dependent_when_its_dep_fails() {
    let store = setup_store().await;
    let new = |subject: &str, deps: Vec<String>, meta: serde_json::Value| NewCoordTask {
        team_id: Some("team-tol3".into()),
        subject: subject.into(),
        description: String::new(),
        owner: Some("agent-1".into()),
        priority: Priority::Normal,
        blocked_by: deps,
        metadata: meta,
    };
    let upstream = store
        .create_task(new("upstream", vec![], json!({})))
        .await
        .unwrap();
    let tolerant = store
        .create_task(new(
            "synthesis",
            vec![upstream.id.clone()],
            json!({ "tolerate_failed_deps": true }),
        ))
        .await
        .unwrap();
    let _strict = store
        .create_task(new("strict", vec![upstream.id.clone()], json!({})))
        .await
        .unwrap();

    assert!(
        store
            .get_newly_unblocked(&upstream.id)
            .await
            .unwrap()
            .is_empty(),
        "nothing is released while the upstream is still pending"
    );

    store
        .update_task(
            &upstream.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Failed),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let released = store.get_newly_unblocked(&upstream.id).await.unwrap();
    let ids: Vec<&str> = released.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(
        ids,
        vec![tolerant.id.as_str()],
        "only the tolerant dependent is released by a failure"
    );
    assert_eq!(released[0].status, CoordTaskStatus::Pending);
}

/// A caller cannot name someone else as a task's author: the authenticated
/// ambient person always wins over a value in the free-form metadata
/// (otherwise a member borrows an admin's authority through
/// `teams.create_task`).
#[tokio::test]
async fn create_task_stamps_the_ambient_author_over_a_supplied_one() {
    let store = setup_store().await;
    let key = crate::gateway::execution_engine::AUTHOR_USER_KEY;
    let task = crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal("u-bob")),
        store.create_task(NewCoordTask {
            team_id: None,
            subject: "s".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({ key: "u-admin", "managed_by": "dispatcher" }),
        }),
    )
    .await
    .unwrap();
    assert_eq!(task.metadata[key], "u-bob");
    assert_eq!(task.metadata["managed_by"], "dispatcher");
}

/// No ambient person (an internal producer): the metadata is left exactly as given.
#[tokio::test]
async fn create_task_without_an_ambient_person_leaves_metadata_untouched() {
    let store = setup_store().await;
    let task = store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "s".into(),
            description: String::new(),
            owner: None,
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata: json!({ "tag": "x" }),
        })
        .await
        .unwrap();
    assert_eq!(task.metadata, json!({ "tag": "x" }));
}

pub(super) mod run_graph {
    use super::*;
    use crate::gateway::{
        caller_identity::CALLER_USER, event_bus::GatewayEventBus, execution_engine::AUTHOR_USER_KEY,
    };
    use crate::tasks::coordination::run::*;

    pub(in crate::tasks::coordination::store) fn request(
        team: &str,
        request_id: &str,
    ) -> (RunSpec, Vec<StepDraft>) {
        let spec = RunSpec {
            kind: RunKind::Workflow,
            target: RunTarget::Team {
                team_id: team.into(),
                members: [("writer".into(), "agent".into())].into(),
            },
            origin: RunOrigin {
                user: "user".into(),
                session: "session".into(),
                project: Some("project".into()),
                reply_to: None,
            },
            request_id: request_id.into(),
            authorization_digest: "scope".into(),
            snapshot: json!({"template":"same"}),
            parent_run: None,
            parent_step: None,
        };
        let drafts = [
            ("join", vec!["left", "right"]),
            ("left", vec!["start", "start"]),
            ("right", vec!["start"]),
            ("start", vec![]),
        ]
        .into_iter()
        .map(|(id, deps)| StepDraft {
            step_id: id.into(),
            depends_on: deps.into_iter().map(String::from).collect(),
            task: NewCoordTask {
                team_id: Some(team.into()),
                subject: id.into(),
                description: "work".into(),
                owner: Some("agent".into()),
                priority: Priority::Normal,
                blocked_by: vec![],
                metadata: json!({}),
            },
        })
        .collect();
        (spec, drafts)
    }

    #[tokio::test]
    async fn downgrade_marker_requires_personal_binding_and_preserves_replay() {
        let db = setup_store().await;
        let (mut spec, mut steps) = request("team", "personal");
        spec.target = RunTarget::Personal {
            parent_agent: "main".into(),
        };
        for step in &mut steps {
            step.task.team_id = None;
            step.task.metadata = json!({"managed_by":"dispatcher"});
        }
        let receipt = db.commit_run(&spec, steps.clone()).await.unwrap();
        let id = &receipt.task_ids[3];
        let mut ordinary = steps[3].task.clone();
        ordinary.metadata["workflow_run_id"] = json!(receipt.run_id);
        let legacy = db.create_task(ordinary.clone()).await.unwrap();
        ordinary.metadata["managed_by"] = json!("personal_dispatcher");
        let forged = db.create_task(ordinary).await.unwrap();
        let (team, mut drafts) = request("team", "team");
        for step in &mut drafts {
            step.task.metadata = json!({"managed_by":"dispatcher"});
        }
        let team = db.commit_run(&team, drafts).await.unwrap();
        let marker = |conn: &Connection, id: &str| -> String {
            conn.query_row(
                "SELECT json_extract(metadata,'$.managed_by') FROM coord_tasks WHERE id=?1",
                [id],
                |r| r.get(0),
            )
            .unwrap()
        };
        {
            let conn = db.conn.lock().await;
            assert_eq!(marker(&conn, id), "personal_dispatcher");
            // Simulate a database written before the storage marker existed.
            conn.execute("UPDATE coord_tasks SET metadata=json_set(metadata,'$.managed_by','dispatcher') WHERE id=?1", [id]).unwrap();
            assert_eq!(marker(&conn, id), "dispatcher");
        }
        db.migrate().await.unwrap();
        db.migrate().await.unwrap();
        assert_eq!(db.commit_run(&spec, steps).await.unwrap(), receipt);
        let snapshot = db
            .load_workflow_settlement_run(&receipt.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(snapshot.tasks.len(), receipt.task_ids.len());
        assert!(snapshot
            .tasks
            .iter()
            .all(|task| receipt.task_ids.contains(&task.id)));
        assert!(!crate::teams::dispatcher::is_dispatcher_managed(
            &db.get_task(&forged.id).await.unwrap().unwrap()
        ));
        assert!(crate::teams::dispatcher::is_dispatcher_managed(
            &db.get_task(id).await.unwrap().unwrap()
        ));
        db.update_task(
            id,
            CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(json!({"note":"saved"}))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        let conn = db.conn.lock().await;
        assert_eq!(marker(&conn, id), "personal_dispatcher");
        assert_eq!(marker(&conn, &legacy.id), "dispatcher");
        assert_eq!(marker(&conn, &team.task_ids[3]), "dispatcher");
    }

    fn turn(agent: &str) -> crate::tools::turn_context::TurnContext {
        crate::tools::turn_context::TurnContext {
            session_key: crate::routing::session_key::SessionKey::main(agent),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        }
    }

    async fn denied_surfaces(store: Arc<dyn CoordTaskStore>, id: &str) -> serde_json::Value {
        use crate::builtin_tools::{
            team::{task_comment::*, task_read_artifact::*, task_review::*},
            TaskWaitArgs, TaskWaitTool,
        };
        use crate::teams::{artifacts::SqliteArtifactStore, SqliteTeamStore, TeamStore};
        use crate::tools::AlephTool;
        use aleph_protocol::loop_wakeups::{TaskOutcome, TaskSettlementSelector};
        let teams = SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let teams: Arc<dyn TeamStore> = Arc::new(teams);
        let wait = TaskWaitTool::new(store.clone())
            .call(TaskWaitArgs {
                task_ids: Some(vec![id.into()]),
                team_id: None,
                timeout_seconds: Some(1),
            })
            .await
            .unwrap();
        let comment = TaskCommentTool::new(store.clone(), "parent".into())
            .call(TaskCommentArgs {
                task_id: id.into(),
                body: "note".into(),
            })
            .await
            .unwrap_err();
        let review = TaskReviewTool::new(store.clone(), teams.clone(), "parent".into())
            .call(TaskReviewArgs {
                task_id: id.into(),
                decision: ReviewDecision::Approve,
                feedback: None,
                grounding: None,
            })
            .await
            .unwrap();
        let details =
            crate::gateway::handlers::teams::visibility::gate_task(None, &teams, &store, id)
                .await
                .unwrap_err();
        let wake = crate::looping::task_events::TaskEvents::new(store.clone(), Some(teams.clone()))
            .subscribe(
                &crate::tools::turn_context::current_session_key().unwrap_or_default(),
                TaskSettlementSelector {
                    id: id.into(),
                    outcomes: vec![TaskOutcome::Completed],
                },
            )
            .await
            .unwrap_err();
        let artifact =
            TaskReadArtifactTool::new(Arc::new(SqliteArtifactStore::new_in_memory().await))
                .with_team_store(Some(store), Some(teams), "parent".into())
                .call(TaskReadArtifactArgs {
                    task_id: id.into(),
                    artifact_id: None,
                })
                .await
                .unwrap_err();
        json!([
            wait,
            comment.to_string(),
            review,
            details,
            wake.to_string(),
            artifact.to_string()
        ])
    }

    #[tokio::test]
    async fn run_access_is_scoped_on_every_surface_team_actions() {
        use crate::scope::{with_scope, ScopeAttribution};
        use crate::teams::{task_access, NewTeam, SqliteTeamStore, TaskAccess, TeamStore};
        use crate::tools::turn_context::TURN_CONTEXT;
        let store = setup_store().await;
        let teams = SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        with_scope(Some(ScopeAttribution::personal("user")), async {
            let team = teams
                .create_team(NewTeam {
                    name: "Team".into(),
                    description: String::new(),
                    leader_id: "leader".into(),
                })
                .await
                .unwrap();
            let (spec, drafts) = request(&team.id, "team-actions");
            let receipt = store.commit_run(&spec, drafts).await.unwrap();
            let task = store.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
            for (actor, allowed) in [("leader", true), ("other", false)] {
                TURN_CONTEXT
                    .scope(turn(actor), async {
                        assert!(task_access(&store, Some(&teams), &task, TaskAccess::Read)
                            .await
                            .is_ok());
                        for action in [TaskAccess::Edit, TaskAccess::Review, TaskAccess::Control] {
                            assert_eq!(
                                task_access(&store, Some(&teams), &task, action)
                                    .await
                                    .is_ok(),
                                allowed
                            );
                        }
                    })
                    .await;
            }
            assert!(task_access(&store, None, &task, TaskAccess::Read)
                .await
                .is_err());
            let mut legacy = request("another", "other").1.pop().unwrap().task;
            legacy.blocked_by = vec![task.id];
            assert!(store.create_task(legacy).await.is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn legacy_owner_artifact_list_is_scoped_to_parent_session() {
        assert_legacy_owner_artifact_access(None).await;
    }

    #[tokio::test]
    async fn legacy_owner_artifact_single_is_scoped_to_parent_session() {
        assert_legacy_owner_artifact_access(Some("absent-artifact".into())).await;
    }

    async fn assert_legacy_owner_artifact_access(artifact_id: Option<String>) {
        use crate::builtin_tools::team::{TaskReadArtifactArgs, TaskReadArtifactTool};
        use crate::gateway::security::store::OWNER_USER_ID;
        use crate::scope::{with_scope, ScopeAttribution};
        use crate::teams::{artifacts::SqliteArtifactStore, SqliteTeamStore};
        use crate::tools::{turn_context::TURN_CONTEXT, AlephTool};

        let store = Arc::new(setup_store().await);
        let (mut spec, mut drafts) = request("team", "personal");
        spec.target = RunTarget::Personal {
            parent_agent: "parent".into(),
        };
        spec.origin.user = OWNER_USER_ID.into();
        spec.origin.project = None;
        spec.origin.session = turn("parent").session_key.to_key_string();
        let mut step = drafts.pop().unwrap();
        step.task.team_id = None;
        let receipt = store.commit_run(&spec, vec![step]).await.unwrap();
        let id = &receipt.task_ids[0];
        let teams = SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let tool = TaskReadArtifactTool::new(Arc::new(SqliteArtifactStore::new_in_memory().await))
            .with_team_store(Some(store), Some(Arc::new(teams)), "parent".into());
        let read = |id: &str| {
            tool.call(TaskReadArtifactArgs {
                task_id: id.to_owned(),
                artifact_id: artifact_id.clone(),
            })
        };
        with_scope(Some(ScopeAttribution::personal(OWNER_USER_ID)), async {
            if artifact_id.is_none() {
                let visible = TURN_CONTEXT.scope(turn("parent"), read(id)).await.unwrap();
                assert!(visible.artifacts.is_empty());
            }
            TURN_CONTEXT
                .scope(turn("other"), async {
                    let hidden = read(id)
                        .await
                        .unwrap_err()
                        .to_string()
                        .replace(id, "absent");
                    let missing = read("absent").await.unwrap_err().to_string();
                    assert_eq!(hidden, missing);
                })
                .await;
        })
        .await;
    }

    #[tokio::test]
    async fn run_access_is_scoped_on_every_surface() {
        use crate::builtin_tools::{TaskListArgs, TaskListTool};
        use crate::tools::AlephTool;
        let store = Arc::new(setup_store().await);
        let (mut spec, mut drafts) = request("team", "one");
        spec.target = RunTarget::Personal {
            parent_agent: "parent".into(),
        };
        spec.origin.session = turn("parent").session_key.to_key_string();
        let mut input = drafts.pop().unwrap().task;
        let legacy = store.create_task(input.clone()).await.unwrap();
        input.team_id = None;
        let unbound = store.create_task(input.clone()).await.unwrap();
        let receipt = store
            .commit_run(
                &spec,
                vec![StepDraft {
                    step_id: "start".into(),
                    task: input,
                    depends_on: vec![],
                }],
            )
            .await
            .unwrap();
        let private = store.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
        let scheduled = store
            .select_tasks(
                Default::default(),
                crate::tasks::coordination::run::TaskSelection::Scheduler,
            )
            .await
            .unwrap();
        assert_eq!(scheduled.len(), 1);
        assert_eq!(scheduled[0].id, legacy.id);
        for task in [&unbound, &private] {
            assert!(store
                .claim_scheduled_task(task, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_none());
        }
        assert!(store
            .edit_task(
                &private.id,
                CoordTaskUpdate {
                    owner: Some("other".into()),
                    ..Default::default()
                }
            )
            .await
            .is_err());
        let mut dependency = request("team", "two").1.pop().unwrap().task;
        dependency.team_id = None;
        dependency.blocked_by.push(private.id.clone());
        let dependency_result = store.create_task(dependency).await;
        let list = TaskListTool::new(store.clone());
        use crate::projects::roster::{self, RosterSnapshot};
        use crate::scope::{with_scope, ScopeAttribution, ScopeId};
        use crate::tools::turn_context::TURN_CONTEXT;
        let _guard = roster::TEST_GUARD.lock().unwrap_or_else(|e| e.into_inner());
        roster::publish(RosterSnapshot::from_pairs([
            ("project".into(), "user".into()),
            ("project".into(), "other".into()),
            ("other".into(), "user".into()),
        ]));
        let scope = |user: &str, project: &str| {
            Some(ScopeAttribution {
                owner_user_id: user.into(),
                scope: ScopeId::Project(project.into()),
            })
        };
        let args = || TaskListArgs {
            team_id: None,
            status: None,
        };
        for (user, project, agent) in [
            ("user", "other", "parent"),
            ("other", "project", "parent"),
            ("user", "project", "other"),
        ] {
            with_scope(
                scope(user, project),
                TURN_CONTEXT.scope(turn(agent), async {
                    let board = list.call(args()).await.unwrap();
                    assert_eq!(
                        board
                            .tasks
                            .iter()
                            .find(|task| task.id == private.id)
                            .map(|task| task.id.as_str()),
                        None
                    );
                    assert!(dependency_result.is_err());
                    assert_eq!(board.total, 1);
                    assert_eq!(board.tasks[0].id, legacy.id);
                    let hidden = denied_surfaces(store.clone(), &private.id).await;
                    let missing = denied_surfaces(store.clone(), "absent").await;
                    let hidden = hidden.to_string().replace(&private.id, "absent");
                    let missing = missing.to_string();
                    assert_eq!(hidden, missing);
                }),
            )
            .await;
        }
        with_scope(
            scope("user", "project"),
            TURN_CONTEXT.scope(turn("parent"), async {
                assert_eq!(list.call(args()).await.unwrap().total, 2);
                let events = crate::looping::task_events::TaskEvents::new(store.clone(), None);
                let _watch = events
                    .subscribe(
                        &crate::tools::turn_context::current_session_key().unwrap_or_default(),
                        aleph_protocol::loop_wakeups::TaskSettlementSelector {
                            id: private.id.clone(),
                            outcomes: vec![aleph_protocol::loop_wakeups::TaskOutcome::Completed],
                        },
                    )
                    .await
                    .unwrap();
                roster::publish(RosterSnapshot::default());
                assert!(events
                    .subscribe(
                        &crate::tools::turn_context::current_session_key().unwrap_or_default(),
                        aleph_protocol::loop_wakeups::TaskSettlementSelector {
                            id: private.id.clone(),
                            outcomes: vec![aleph_protocol::loop_wakeups::TaskOutcome::Completed]
                        }
                    )
                    .await
                    .is_err());
                assert_eq!(list.call(args()).await.unwrap().total, 1);
            }),
        )
        .await;
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn commit_run_concurrent_diamond_replays_after_restart_without_events() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("tasks.sqlite");
        let bus = Arc::new(GatewayEventBus::new());
        let mut events = bus.subscribe();
        let open = || {
            SqliteCoordTaskStore::new(Connection::open(&db).unwrap()).with_event_bus(bus.clone())
        };
        let a = open();
        a.migrate().await.unwrap();
        let b = open();
        b.migrate().await.unwrap();
        let barrier = Arc::new(tokio::sync::Barrier::new(2));
        let launch = |store: SqliteCoordTaskStore| {
            let barrier = barrier.clone();
            tokio::spawn(async move {
                let (spec, drafts) = request("team", "one");
                barrier.wait().await;
                CALLER_USER
                    .scope(Some("user".into()), store.commit_run(&spec, drafts))
                    .await
                    .unwrap()
            })
        };
        let (first, second) = tokio::join!(launch(a), launch(b));
        let receipt = first.unwrap();
        assert_eq!(receipt, second.unwrap());
        let store = open();
        store.migrate().await.unwrap();
        let (mut spec, drafts) = request("team", "one");
        assert_eq!(
            receipt,
            store.commit_run(&spec, drafts.clone()).await.unwrap()
        );
        let ids = &receipt.task_ids;
        assert_eq!(ids.len(), 4);
        let mut remaining: std::collections::HashSet<_> = ids.iter().cloned().collect();
        assert_eq!(remaining.len(), ids.len());
        for (index, id) in ids.iter().enumerate() {
            let task = store.get_task(id).await.unwrap().unwrap();
            assert_eq!(task.subject, drafts[index].step_id);
            assert_eq!(task.metadata[AUTHOR_USER_KEY], "user");
            let mut expected = match index {
                0 => ids[1..3].to_vec(),
                1 | 2 => vec![ids[3].clone()],
                _ => vec![],
            };
            let mut actual = task.dependencies;
            expected.sort();
            actual.sort();
            assert_eq!(actual, expected);
            let event: serde_json::Value =
                serde_json::from_str(&events.try_recv().unwrap()).unwrap();
            assert_eq!(event["topic"], "team.team.task.created");
            assert!(remaining.remove(event["data"]["task_id"].as_str().unwrap()));
        }
        assert!(remaining.is_empty());
        let mut changed = drafts.clone();
        changed[0].task.description.push('!');
        assert!(store.commit_run(&spec, changed).await.is_err());
        spec.authorization_digest.push('!');
        assert!(store.commit_run(&spec, drafts.clone()).await.is_err());
        assert!(events.try_recv().is_err());
        let (repeat, drafts) = request("team", "two");
        let fresh = store.commit_run(&repeat, drafts).await.unwrap();
        assert_ne!(fresh.run_id, receipt.run_id);
        store.delete_team_tasks("team").await.unwrap();
        assert!(store
            .commit_run(&repeat, request("team", "two").1)
            .await
            .is_err());
    }

    #[tokio::test]
    async fn personal_and_invalid_graphs_leave_no_binding_or_tasks() {
        let bus = Arc::new(GatewayEventBus::new());
        let mut events = bus.subscribe();
        let store = setup_store().await.with_event_bus(bus);
        let (mut spec, drafts) = request("team", "one");
        let mut cycle = drafts.clone();
        cycle[3].depends_on.push("join".into());
        let mut missing = drafts.clone();
        missing[0].depends_on.push("missing".into());
        let mut duplicate = drafts.clone();
        duplicate.push(drafts[1].clone());
        let mut external = drafts.clone();
        external[0].task.blocked_by.push("external".into());
        for invalid in [
            cycle,
            missing,
            duplicate,
            external,
            request("other", "one").1,
            vec![],
        ] {
            assert!(store.commit_run(&spec, invalid).await.is_err());
        }
        spec.kind = RunKind::Swarm;
        let mut personal = spec.clone();
        personal.target = RunTarget::Personal {
            parent_agent: "parent".into(),
        };
        let mut unowned = drafts;
        for draft in &mut unowned {
            draft.task.team_id = None;
        }
        for steps in [unowned, vec![]] {
            assert!(store.commit_run(&personal, steps).await.is_err());
        }
        let counts: (i64, i64, i64) = store
            .conn
            .lock()
            .await
            .query_row(
                "SELECT (SELECT count(*) FROM coord_workflow_runs),
                    (SELECT count(*) FROM coord_runs),
                    (SELECT count(*) FROM coord_tasks)",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(counts, (0, 0, 0));
        let empty = store.commit_run(&spec, vec![]).await.unwrap();
        assert!(empty.task_ids.is_empty());
        assert_eq!(empty, store.commit_run(&spec, vec![]).await.unwrap());
        assert!(store.commit_run(&personal, vec![]).await.is_err());
        assert!(events.try_recv().is_err());
    }
}
