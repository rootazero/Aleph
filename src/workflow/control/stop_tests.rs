//! Stop and restart at the same durable boundaries used by WorkflowScheduler.
use super::*;
use crate::tasks::coordination::{
    store::{dispatch::DispatchRef, SqliteCoordTaskStore},
    ClaimedTask, CompiledLaunch, NewCoordTask, Priority, ScheduledClaim, ScheduledRunOutcome,
    SettlementDisposition, TaskRunStatus,
};
use serde_json::json;

async fn open(dir: &tempfile::TempDir) -> SqliteCoordTaskStore {
    let db = rusqlite::Connection::open(dir.path().join("workflow.sqlite")).unwrap();
    let store = SqliteCoordTaskStore::new(db);
    store.migrate().await.unwrap();
    store
}

async fn start(store: &SqliteCoordTaskStore, reserve: bool) -> (ClaimedTask, DispatchRef) {
    let mut launch = CompiledLaunch::new(
        "root",
        "principal",
        "scope",
        "message",
        "revision",
        ("parent", true),
        json!({}),
    )
    .unwrap();
    launch.tasks.push(NewCoordTask {
        team_id: None,
        subject: "worker".into(),
        description: String::new(),
        owner: Some("worker".into()),
        priority: Priority::Normal,
        blocked_by: vec![],
        metadata: json!({"workflow_run_id": launch.run_id, "workflow_step":"a",
            "workflow_definition_revision":"revision", "managed_by":"dispatcher"}),
    });
    store.commit_launch(&launch).await.unwrap();
    let task = store
        .workflow_runs_due()
        .await
        .unwrap()
        .remove(0)
        .tasks
        .remove(0);
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let dispatch = store.dispatch_ref(&claim).await.unwrap();
    if reserve {
        assert!(store
            .reserve_workflow_dispatch(&dispatch, &task.id, "child")
            .await
            .unwrap());
    }
    (claim, dispatch)
}

async fn resume(store: &SqliteCoordTaskStore, task: &CoordTask, run: &str) {
    assert!(LEGACY_TEST_TEXT
        .scope(
            format!("resume {run}"),
            apply_step(store, task, WorkflowAction::Resume)
        )
        .await
        .unwrap());
}

fn retry() -> ScheduledRunOutcome {
    ScheduledRunOutcome {
        status: TaskRunStatus::Failed,
        summary: None,
        error: Some("failed".into()),
        update: CoordTaskUpdate {
            status: Some(CoordTaskStatus::Pending),
            metadata: Some(TaskMetadataUpdate(
                json!({UNKNOWN: null, "retry_not_before": 42}),
            )),
            ..Default::default()
        },
    }
}

#[tokio::test]
async fn control_cancel_closes_current_attempt_before_restart_without_a_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    cancel_step(&store, &claim).await.unwrap();
    assert_eq!(
        store.list_task_runs(&claim.id).await.unwrap()[0].status,
        TaskRunStatus::Abandoned
    );
    drop(store);

    let store = open(&dir).await;
    let runs = store.list_task_runs(&claim.id).await.unwrap();
    assert_eq!(runs.len(), 1);
    assert_eq!(runs[0].id, dispatch.dispatch_id);
    assert_eq!(runs[0].status, TaskRunStatus::Abandoned);
    assert!(runs[0].ended_at.is_some());
    assert!(store.workflow_runs_due().await.unwrap().is_empty());
    assert!(!store.dispatch_current(&dispatch).await.unwrap());
    assert_eq!(
        store
            .workflow_dispatch(&dispatch.dispatch_id)
            .await
            .unwrap(),
        Some(dispatch)
    );
    assert_eq!(
        store.settle_scheduled_run(&claim, retry()).await.unwrap(),
        SettlementDisposition::Stale
    );
    assert_eq!(
        store.get_task(&claim.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Cancelled
    );
}

#[tokio::test]
async fn control_restart_repairs_only_cancelled_workflow_claims() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    let unrelated = store.start_task_run(&claim.id, "other").await.unwrap();
    // Reproduce a cancellation committed before attempt closure was atomic.
    store.connection_handle().lock().await.execute(
        "UPDATE coord_tasks SET status = 'cancelled', locked_by = NULL, locked_at = NULL WHERE id = ?1",
        [&claim.id],
    ).unwrap();
    drop(store);
    let store = open(&dir).await;
    let runs = store.list_task_runs(&claim.id).await.unwrap();
    assert_eq!(runs.len(), 2);
    assert_eq!(runs[0].id, dispatch.dispatch_id);
    assert_eq!(runs[0].status, TaskRunStatus::Abandoned);
    assert!(runs[0].ended_at.is_some());
    assert_eq!(runs[1].id, unrelated);
    assert_eq!(runs[1].status, TaskRunStatus::Running);
    assert_eq!(
        store
            .workflow_dispatch(&dispatch.dispatch_id)
            .await
            .unwrap(),
        Some(dispatch)
    );
}

#[tokio::test]
async fn control_cancel_rolls_back_attempt_closure_if_task_update_fails() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    store
        .connection_handle()
        .lock()
        .await
        .execute_batch(
            "CREATE TEMP TRIGGER refuse_cancel BEFORE UPDATE OF status ON coord_tasks
             BEGIN SELECT RAISE(ABORT, 'injected cancellation failure'); END;",
        )
        .unwrap();
    assert!(cancel_step(&store, &claim).await.is_err());
    assert!(store.dispatch_current(&dispatch).await.unwrap());
    assert_eq!(
        store.list_task_runs(&claim.id).await.unwrap()[0].status,
        TaskRunStatus::Running
    );
}

#[tokio::test]
async fn control_pause_before_reservation_fences_stale_sender_across_restart() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, false).await;
    apply_step(&store, &claim, WorkflowAction::Pause)
        .await
        .unwrap();
    drop(store);

    let store = open(&dir).await;
    assert!(!store
        .reserve_workflow_dispatch(&dispatch, &claim.id, "child")
        .await
        .unwrap());
    assert!(store.workflow_runs_due().await.unwrap().is_empty());
    let paused = store.get_task(&claim.id).await.unwrap().unwrap();
    assert_eq!(paused.status, CoordTaskStatus::Paused);
    assert_eq!(
        store.list_task_runs(&claim.id).await.unwrap()[0].status,
        TaskRunStatus::Abandoned
    );
    resume(&store, &paused, &dispatch.run).await;
    let pending = store.get_task(&claim.id).await.unwrap().unwrap();
    let new_claim = store
        .claim_scoped(&pending.scope, &pending, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(new_claim.claim_id(), claim.claim_id());
    assert!(!store
        .reserve_workflow_dispatch(&dispatch, &claim.id, "child")
        .await
        .unwrap());
    assert!(cancel_step(&store, &claim).await.is_err());
    assert_eq!(
        store
            .list_task_runs(&claim.id)
            .await
            .unwrap()
            .last()
            .unwrap()
            .status,
        TaskRunStatus::Running
    );
}

#[tokio::test]
async fn control_pause_after_reservation_settles_failure_without_automatic_retry() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    apply_step(&store, &claim, WorkflowAction::Pause)
        .await
        .unwrap();
    drop(store);

    let store = open(&dir).await;
    assert!(store.dispatch_current(&dispatch).await.unwrap());
    assert_eq!(store.workflow_runs_due().await.unwrap().len(), 1);
    assert_eq!(
        store.settle_scheduled_run(&claim, retry()).await.unwrap(),
        SettlementDisposition::Applied
    );
    let paused = store.get_task(&claim.id).await.unwrap().unwrap();
    assert_eq!(paused.status, CoordTaskStatus::Paused);
    assert_eq!(paused.metadata["retry_not_before"], 42);
    assert_eq!(
        store.list_task_runs(&claim.id).await.unwrap()[0].status,
        TaskRunStatus::Failed
    );
    assert!(store.workflow_runs_due().await.unwrap().is_empty());
    assert!(store
        .claim_scoped(&paused.scope, &paused, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    resume(&store, &paused, &dispatch.run).await;
    assert_eq!(
        store.get_task(&claim.id).await.unwrap().unwrap().status,
        CoordTaskStatus::Pending
    );
}

#[tokio::test]
async fn control_pause_preserves_in_flight_success_and_blocks_replay() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    apply_step(&store, &claim, WorkflowAction::Pause)
        .await
        .unwrap();
    let success = ScheduledRunOutcome {
        status: TaskRunStatus::Completed,
        summary: Some("output".into()),
        error: None,
        update: CoordTaskUpdate {
            status: Some(CoordTaskStatus::Completed),
            result: Some("output".into()),
            ..Default::default()
        },
    };
    assert_eq!(
        store.settle_scheduled_run(&claim, success).await.unwrap(),
        SettlementDisposition::Applied
    );
    let done = store.get_task(&claim.id).await.unwrap().unwrap();
    assert_eq!(done.status, CoordTaskStatus::Completed);
    assert_eq!(done.result.as_deref(), Some("output"));
    assert!(!apply_step(&store, &done, WorkflowAction::Resume)
        .await
        .unwrap());
    assert!(!store
        .reserve_workflow_dispatch(&dispatch, &done.id, "child")
        .await
        .unwrap());
}

#[tokio::test]
async fn control_pause_legacy_pending_stamp_prevents_claim_until_resume() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    store.settle_scheduled_run(&claim, retry()).await.unwrap();
    // Older builds requeued a failed attempt with the pause marker still set.
    store.connection_handle().lock().await.execute(
        "UPDATE coord_tasks SET metadata = json_set(metadata, '$.paused_from', 'in_progress') WHERE id = ?1",
        [&claim.id],
    ).unwrap();
    let pending = store.get_task(&claim.id).await.unwrap().unwrap();
    assert!(store
        .claim_scoped(&pending.scope, &pending, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    resume(&store, &pending, &dispatch.run).await;
    let pending = store.get_task(&claim.id).await.unwrap().unwrap();
    assert!(store
        .claim_scoped(&pending.scope, &pending, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_some());
}

#[tokio::test]
async fn control_resume_before_settlement_wins_over_stale_pause_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let store = open(&dir).await;
    let (claim, dispatch) = start(&store, true).await;
    apply_step(&store, &claim, WorkflowAction::Pause)
        .await
        .unwrap();
    let running = store.get_task(&claim.id).await.unwrap().unwrap();
    let observed = SqliteCoordTaskStore::workflow_claim(running).unwrap();
    resume(&store, &observed, &dispatch.run).await;
    assert_eq!(
        store
            .settle_scheduled_run(&observed, retry())
            .await
            .unwrap(),
        SettlementDisposition::Applied
    );
    let pending = store.get_task(&claim.id).await.unwrap().unwrap();
    assert_eq!(pending.status, CoordTaskStatus::Pending);
    assert!(paused_from(&pending.metadata).is_none());
}
