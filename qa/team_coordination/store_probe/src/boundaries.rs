use coordination_probe::tasks::coordination::{
    store::SqliteCoordTaskStore, CoordTaskFilter, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate,
    NewCoordTask, Priority, ReviewVerdict, ReviewerKind, ScheduledClaim, TaskRunStatus,
};
use rusqlite::Connection;
use serde_json::json;

pub(crate) async fn run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let first = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    first.migrate().await.unwrap();
    let second = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());

    let mut same_timestamp = 0;
    let mut stale_updates = 0;
    for _ in 0..100 {
        let task = first
            .create_task(NewCoordTask {
                team_id: None,
                subject: "Reclaim".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: json!({}),
            })
            .await
            .unwrap();
        let original = first
            .claim_scheduled_task(&task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        let queued = second
            .complete_claim(
                &original,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Pending),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .unwrap();
        let successor = second
            .claim_scheduled_task(&queued, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        same_timestamp += usize::from(
            original.started_at == successor.started_at
                && original.locked_at == successor.locked_at,
        );
        stale_updates += usize::from(
            first
                .update_task_if_current(
                    &original,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::Completed),
                        ..Default::default()
                    },
                )
                .await
                .unwrap()
                .is_some(),
        );
    }
    let stale_approvals = count_stale_approvals(&first, &second).await;
    let actual_steps = {
        let conn = second.connection_handle();
        let conn = conn.lock().await;
        conn.execute_batch(
            "DELETE FROM coord_tasks;
             WITH RECURSIVE counter(n) AS (
                 SELECT 1 UNION ALL SELECT n+1 FROM counter WHERE n<10001
             )
             INSERT INTO coord_tasks (id, subject, status, metadata, created_at)
             SELECT 'step-'||n, 'Step', CASE WHEN n=10001 THEN 'pending' ELSE 'completed' END,
                    '{\"workflow_run_id\":\"run-1\",\"managed_by\":\"dispatcher\"}', n FROM counter;",
        )
        .unwrap();
        conn.query_row("SELECT count(*) FROM coord_tasks", [], |row| {
            row.get::<_, u32>(0)
        })
        .unwrap()
    };
    let listed = first.list_tasks(CoordTaskFilter::default()).await.unwrap();
    println!(
        "{}",
        json!({
            "reclaims": 100, "same_timestamp": same_timestamp, "stale_updates_accepted": stale_updates,
            "review_interleavings": 25, "stale_approvals_accepted": stale_approvals,
            "workflow_rows": actual_steps, "rows_returned": listed.len(),
            "non_settled_rows_returned": listed.iter().filter(|row| !row.status.is_settled()).count(),
        })
    );
}

async fn count_stale_approvals(
    reviewer: &SqliteCoordTaskStore,
    canceller: &SqliteCoordTaskStore,
) -> usize {
    let mut overwritten_cancellations = 0;
    for _ in 0..25 {
        let task = reviewer
            .create_task(NewCoordTask {
                team_id: None,
                subject: "Review".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: json!({}),
            })
            .await
            .unwrap();
        let run_id = reviewer.start_task_run(&task.id, "worker").await.unwrap();
        reviewer
            .finish_task_run(&run_id, TaskRunStatus::Completed, None, None)
            .await
            .unwrap();
        reviewer
            .update_task(
                &task.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::WaitingReview),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        reviewer
            .record_run_review(&task.id, ReviewVerdict::Approved, ReviewerKind::User, None)
            .await
            .unwrap();
        let cancelled = canceller
            .update_task(
                &task.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Cancelled),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(cancelled.status, CoordTaskStatus::Cancelled);
        // Replay the Gateway approval's separate status write after cancellation.
        let completed = reviewer
            .update_task(
                &task.id,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Completed),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        overwritten_cancellations += usize::from(completed.status == CoordTaskStatus::Completed);
    }
    overwritten_cancellations
}
