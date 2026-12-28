use super::*;
use crate::tasks::coordination::{CoordTaskFilter, CoordTaskStatus, CoordTaskStore};

const STEP: &str = r#"{"workflow_run_id":"legacy","managed_by":"dispatcher"}"#;

async fn store() -> SqliteCoordTaskStore {
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    store
}

#[tokio::test]
async fn settlement_sees_pending_step_beyond_general_list_cap() {
    let store = store().await;
    store.conn.lock().await.execute(
        "WITH RECURSIVE counter(n) AS (SELECT 1 UNION ALL SELECT n+1 FROM counter WHERE n<10001)
         INSERT INTO coord_tasks(id, team_id, subject, status, metadata, created_at)
         SELECT 'step-'||n, 'legacy-team', 'Step', CASE WHEN n=10001 THEN 'pending' ELSE 'completed' END, ?1, n
         FROM counter",
        [STEP],
    ).unwrap();

    let general = store.list_tasks(CoordTaskFilter::default()).await.unwrap();
    assert_eq!(general.len(), 10_000);
    assert!(general.iter().all(|task| task.status.is_settled()));
    let snapshot = store
        .load_workflow_settlement_run("legacy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.tasks.len(), 10_001);
    let pending: Vec<_> = snapshot
        .tasks
        .iter()
        .filter(|task| !task.status.is_settled())
        .collect();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].id, "step-10001");
}

#[tokio::test]
async fn settlement_pages_complete_runs_in_stable_order() {
    let store = store().await;
    {
        let conn = store.conn.lock().await;
        for (id, run_id) in [("1", "z"), ("2", "b"), ("3", "a"), ("4", "a"), ("5", "c")] {
            conn.execute(
                "INSERT INTO coord_tasks(id, team_id, subject, metadata, created_at)
                 VALUES(?1, 'legacy-team', 'Step', json_object('workflow_run_id', ?2, 'managed_by', 'dispatcher'), 0)",
                params![id, run_id],
            ).unwrap();
        }
    }
    let limit = NonZeroUsize::new(2).unwrap();
    let first = store
        .list_workflow_settlement_run_ids(None, limit)
        .await
        .unwrap();
    assert_eq!(first, ["a", "b"]);
    let snapshot = store
        .load_workflow_settlement_run(&first[0])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        snapshot
            .tasks
            .iter()
            .map(|task| task.id.as_str())
            .collect::<Vec<_>>(),
        ["3", "4"]
    );
    let second = store
        .list_workflow_settlement_run_ids(first.last().map(String::as_str), limit)
        .await
        .unwrap();
    assert_eq!(second, ["c", "z"]);
    assert!(store
        .list_workflow_settlement_run_ids(second.last().map(String::as_str), limit)
        .await
        .unwrap()
        .is_empty());
}

#[tokio::test]
async fn settlement_handles_legacy_rows_and_malformed_metadata() {
    let store = store().await;
    {
        let conn = store.conn.lock().await;
        conn.execute_batch("DROP INDEX idx_coord_tasks_workflow_settlement;")
            .unwrap();
        for (id, metadata) in [
            ("legacy-step", STEP),
            ("invalid-json", r#"{"workflow_run_id":"legacy""#),
            (
                "manual-step",
                r#"{"workflow_run_id":"legacy","managed_by":"manual"}"#,
            ),
            (
                "empty-run-id",
                r#"{"workflow_run_id":"","managed_by":"dispatcher"}"#,
            ),
            (
                "numeric-run-id",
                r#"{"workflow_run_id":12,"managed_by":"dispatcher"}"#,
            ),
        ] {
            conn.execute(
                "INSERT INTO coord_tasks(id, team_id, subject, metadata, created_at) VALUES(?1, 'legacy-team', 'Step', ?2, 0)",
                params![id, metadata],
            ).unwrap();
        }
        let registry_count: i64 = conn
            .query_row("SELECT count(*) FROM coord_workflow_runs", [], |row| {
                row.get(0)
            })
            .unwrap();
        assert_eq!(registry_count, 0);
    }
    store.migrate().await.unwrap();
    store.migrate().await.unwrap();
    let ids = store
        .list_workflow_settlement_run_ids(None, NonZeroUsize::MIN)
        .await
        .unwrap();
    assert_eq!(ids, ["legacy"]);
    let snapshot = store
        .load_workflow_settlement_run(&ids[0])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(snapshot.tasks.len(), 1);
    assert_eq!(snapshot.tasks[0].id, "legacy-step");
    assert!(store
        .load_workflow_settlement_run("")
        .await
        .unwrap()
        .is_none());
    assert!(store
        .load_workflow_settlement_run("missing")
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn settlement_snapshot_agrees_on_dependency_state_and_notification_marker() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("tasks.db");
    let writer_store = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    let writer = writer_store.conn.lock().await;
    writer.execute_batch("PRAGMA journal_mode = WAL;").unwrap();
    let store = SqliteCoordTaskStore::new(Connection::open(path).unwrap());
    store.migrate().await.unwrap();
    writer
        .execute(
            "INSERT INTO coord_tasks(id, team_id, subject, status, metadata, created_at)
         VALUES ('parent', 'legacy-team', 'Parent', 'failed', ?1, 1), ('child', 'legacy-team', 'Child', 'pending', ?1, 2)",
            [STEP],
        )
        .unwrap();
    writer
        .execute_batch(
            "INSERT INTO coord_task_dependencies(task_id, depends_on) VALUES ('child', 'parent');",
        )
        .unwrap();
    writer.execute_batch(
        "BEGIN IMMEDIATE;
         UPDATE coord_tasks SET status='pending', metadata=json_set(metadata, '$.workflow_notified', 123)
         WHERE id='parent';",
    ).unwrap();

    let old = store
        .load_workflow_settlement_run("legacy")
        .await
        .unwrap()
        .unwrap();
    assert!(old.tasks.iter().all(|task| task.status.is_settled()));
    assert_eq!(old.tasks[1].status, CoordTaskStatus::Unsatisfiable);
    assert!(old.tasks[0].metadata.get("workflow_notified").is_none());

    writer.execute_batch("COMMIT;").unwrap();
    let new = store
        .load_workflow_settlement_run("legacy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(new.tasks[0].status, CoordTaskStatus::Pending);
    assert_eq!(new.tasks[0].metadata["workflow_notified"], 123);
    assert_eq!(new.tasks[1].status, CoordTaskStatus::Blocked);
}
