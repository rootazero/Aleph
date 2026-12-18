use crate::tasks::coordination::{
    store::SqliteCoordTaskStore, CoordTask, CoordTaskStatus as Status, CoordTaskStore,
    CoordTaskUpdate, NewCoordTask, Priority, ReviewVerdict, ReviewerKind, ScheduledClaim,
    TaskMetadataUpdate, TaskRunStatus,
};
#[cfg(feature = "candidate")]
use crate::tasks::coordination::{
    ClaimedTask, ReviewDisposition, ScheduledRunOutcome, SettlementDisposition, TaskReviewDecision,
    TaskReviewVerdict,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::time::Instant;

#[cfg(not(feature = "candidate"))]
type Claim = CoordTask;
#[cfg(feature = "candidate")]
type Claim = ClaimedTask;

async fn seed(store: &SqliteCoordTaskStore) -> CoordTask {
    store
        .create_task(NewCoordTask {
            team_id: Some("probe".into()),
            subject: "Coordination".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({"old": true, "fixed": "seed"}),
        })
        .await
        .unwrap()
}

async fn patch(store: &SqliteCoordTaskStore, id: &str, patch: Value) -> CoordTask {
    store
        .update_task(
            id,
            CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(patch)),
                ..Default::default()
            },
        )
        .await
        .unwrap()
}

fn transition(status: Status) -> CoordTaskUpdate {
    CoordTaskUpdate {
        status: Some(status),
        ..Default::default()
    }
}

async fn claim(store: &SqliteCoordTaskStore, task: &CoordTask) -> (Claim, String) {
    #[cfg(session_workflows)]
    let claim = store.claim_scoped(&task.scope, task, ScheduledClaim::Run);
    #[cfg(not(session_workflows))]
    let claim = store.claim_scheduled_task(task, ScheduledClaim::Run);
    let claim = claim.await.unwrap().unwrap();
    #[cfg(not(feature = "candidate"))]
    let run = store.start_task_run(&task.id, "worker").await.unwrap();
    #[cfg(feature = "candidate")]
    let run = claim.claim_id().as_str().to_owned();
    (claim, run)
}

#[cfg(feature = "candidate")]
fn outcome(status: Status) -> ScheduledRunOutcome {
    ScheduledRunOutcome {
        status: TaskRunStatus::Completed,
        summary: Some("output".into()),
        error: None,
        update: transition(status),
    }
}

async fn settle(store: &SqliteCoordTaskStore, claim: &Claim, _run: &str, status: Status) {
    #[cfg(feature = "candidate")]
    assert_eq!(
        store
            .settle_scheduled_run(claim, outcome(status))
            .await
            .unwrap(),
        SettlementDisposition::Applied
    );
    #[cfg(not(feature = "candidate"))]
    {
        store
            .finish_task_run(_run, TaskRunStatus::Completed, Some("output".into()), None)
            .await
            .unwrap();
        assert_eq!(
            store
                .list_task_runs(&claim.id)
                .await
                .unwrap()
                .last()
                .unwrap()
                .id,
            _run
        );
        assert_eq!(
            store.get_task(&claim.id).await.unwrap().unwrap().status,
            Status::InProgress
        );
        assert!(store
            .update_task_if_current(claim, transition(status))
            .await
            .unwrap()
            .is_some());
        store.release_lock(&claim.id, "worker").await.unwrap();
    }
}

#[cfg(feature = "candidate")]
fn approval() -> TaskReviewDecision {
    TaskReviewDecision {
        verdict: TaskReviewVerdict::Approve,
        reviewer_kind: ReviewerKind::User,
        reviewer_id: Some("reviewer".into()),
    }
}

async fn approve(store: &SqliteCoordTaskStore, task: &CoordTask) {
    #[cfg(feature = "candidate")]
    assert_eq!(
        store.submit_review(task, approval()).await.unwrap(),
        ReviewDisposition::Applied
    );
    #[cfg(not(feature = "candidate"))]
    {
        store
            .record_run_review(
                &task.id,
                ReviewVerdict::Approved,
                ReviewerKind::User,
                Some("reviewer"),
            )
            .await
            .unwrap();
        store
            .update_task(&task.id, transition(Status::Completed))
            .await
            .unwrap();
    }
}

pub async fn run() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("coord.sqlite");
    let a = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    a.migrate().await.unwrap();
    let b = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    let mut lost_keys = 0;
    let mut stale_outcomes = 0;
    let mut stale_retries = 0;
    let mut stale_settlements = 0;
    let mut stale_unlocks = 0;
    let mut stale_reviews = 0;
    let mut same_second = 0;
    let count = 100;
    for n in 0..count {
        let (first, second) = if n % 2 == 0 { (&a, &b) } else { (&b, &a) };
        let old = seed(first).await;
        let seen = second.get_task(&old.id).await.unwrap().unwrap();
        patch(first, &old.id, json!({"first": n})).await;
        let after = patch(second, &seen.id, json!({"second": n, "old": null})).await;
        assert_eq!(after.metadata["fixed"], "seed");
        assert_eq!(after.metadata["second"], n);
        assert!(after.metadata.get("old").is_none());
        lost_keys += usize::from(after.metadata["first"] != n);

        let task = seed(first).await;
        let (old, _) = claim(first, &task).await;
        second
            .update_task(&task.id, transition(Status::Cancelled))
            .await
            .unwrap();
        let status = [
            Status::Failed,
            Status::Pending,
            Status::Completed,
            Status::WaitingReview,
        ][n % 4];
        stale_outcomes += usize::from(
            first
                .update_task_if_current(&old, transition(status))
                .await
                .unwrap()
                .is_some(),
        );

        let task = seed(first).await;
        first.acquire_lock(&task.id, "worker").await.unwrap();
        let failed = first
            .update_task(&task.id, transition(Status::Failed))
            .await
            .unwrap();
        let queued = first.retry_task(&failed).await.unwrap().unwrap();
        let (successor, _) = claim(second, &queued).await;
        first.retry_task(&failed).await.unwrap();
        let current = second.get_task(&task.id).await.unwrap().unwrap();
        stale_retries += usize::from(
            current.status != Status::InProgress || current.locked_by != successor.locked_by,
        );

        let (old, successor) = loop {
            let task = seed(first).await;
            let (old, _) = claim(first, &task).await;
            let queued = second
                .complete_claim(&old, transition(Status::Pending))
                .await
                .unwrap()
                .unwrap();
            let (successor, _) = claim(second, &queued).await;
            if old.started_at == successor.started_at && old.locked_at == successor.locked_at {
                break (old, successor);
            }
        };
        same_second += 1;
        assert_eq!(old.locked_by, successor.locked_by);
        stale_unlocks += usize::from(first.release_lock(&old.id, "worker").await.is_ok());
        #[cfg(not(feature = "candidate"))]
        let changed = first
            .update_task_if_current(&old, transition(Status::Completed))
            .await
            .unwrap()
            .is_some();
        #[cfg(feature = "candidate")]
        let changed = first
            .settle_scheduled_run(&old, outcome(Status::Completed))
            .await
            .unwrap()
            == SettlementDisposition::Applied;
        stale_settlements += usize::from(changed);
        let row = second.get_task(&old.id).await.unwrap().unwrap();
        assert_eq!(row.status == Status::Completed, changed);

        let task = seed(first).await;
        let (old, run) = claim(first, &task).await;
        settle(first, &old, &run, Status::WaitingReview).await;
        let waiting = first.get_task(&task.id).await.unwrap().unwrap();
        #[cfg(feature = "candidate")]
        let observed = first.read_review_target(&waiting).await.unwrap().unwrap();
        #[cfg(not(feature = "candidate"))]
        first
            .record_run_review(
                &waiting.id,
                ReviewVerdict::Approved,
                ReviewerKind::User,
                Some("reviewer"),
            )
            .await
            .unwrap();
        second
            .update_task(&task.id, transition(Status::Cancelled))
            .await
            .unwrap();
        #[cfg(feature = "candidate")]
        assert_eq!(
            first
                .review_task_attempt(observed, approval())
                .await
                .unwrap(),
            ReviewDisposition::Stale
        );
        #[cfg(not(feature = "candidate"))]
        first
            .update_task(&task.id, transition(Status::Completed))
            .await
            .unwrap();
        let after = second.get_task(&task.id).await.unwrap().unwrap();
        stale_reviews += usize::from(after.status != Status::Cancelled);
    }
    let mut claim_ns = Vec::new();
    let mut settlement_ns = Vec::new();
    let mut review_ns = Vec::new();
    let mut edit_ns = Vec::new();
    for n in 0..1_100 {
        let task = seed(&a).await;
        let start = Instant::now();
        let observed = a.get_task(&task.id).await.unwrap().unwrap();
        let changed = patch(&a, &observed.id, json!({"counter": n})).await;
        let edit_sample = start.elapsed().as_nanos();
        assert_eq!(changed.metadata["counter"], n);
        let start = Instant::now();
        let (claimed, run) = claim(&a, &changed).await;
        let claim_sample = start.elapsed().as_nanos();
        let start = Instant::now();
        settle(&a, &claimed, &run, Status::WaitingReview).await;
        let settlement_sample = start.elapsed().as_nanos();
        let start = Instant::now();
        let waiting = a.get_task(&task.id).await.unwrap().unwrap();
        approve(&a, &waiting).await;
        let review_sample = start.elapsed().as_nanos();
        let final_task = b.get_task(&task.id).await.unwrap().unwrap();
        assert_eq!(final_task.status, Status::Completed);
        assert!(final_task.locked_by.is_none());
        let history = b.list_task_runs(&task.id).await.unwrap();
        assert_eq!(history[0].id, run);
        assert_eq!(history[0].review_verdict, Some(ReviewVerdict::Approved));
        if n >= 100 {
            edit_ns.push(edit_sample);
            claim_ns.push(claim_sample);
            settlement_ns.push(settlement_sample);
            review_ns.push(review_sample);
        }
    }
    let db = Connection::open(&path).unwrap();
    let explain = |query: &str| {
        let mut statement = db.prepare(&format!("EXPLAIN QUERY PLAN {query}")).unwrap();
        statement
            .query_map([], |row| row.get::<_, String>(3))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let mut plans = json!({
        "claim": explain("UPDATE coord_tasks SET status = 'in_progress' WHERE id = 'task'"),
        "settle_run": explain("UPDATE coord_task_runs SET status = 'completed' WHERE id = 'run'"),
    });
    #[cfg(feature = "candidate")]
    let review_plan = "UPDATE coord_task_runs SET review_verdict = 'approved' WHERE id = 'run'
        AND task_id = 'task' AND ((ended_at IS NOT NULL AND status <> 'running') OR (1 AND status = 'running'))
        AND (review_verdict IS NULL OR (0 AND review_verdict = 'approved'))";
    #[cfg(not(feature = "candidate"))]
    let review_plan = "UPDATE coord_task_runs SET review_verdict = 'approved' WHERE id = (
        SELECT id FROM coord_task_runs WHERE task_id = 'task' AND ended_at IS NOT NULL
        ORDER BY started_at DESC, rowid DESC LIMIT 1)";
    plans["review"] = json!(explain(review_plan));
    println!(
        "{}",
        json!({
            "query_plans": plans,
            "cases_each": count, "same_second": same_second,
            "lost_keys": lost_keys, "stale_outcomes": stale_outcomes, "stale_retries": stale_retries,
            "stale_settlements": stale_settlements, "stale_unlocks": stale_unlocks, "stale_reviews": stale_reviews,
            "edit_ns": edit_ns, "claim_ns": claim_ns, "settlement_ns": settlement_ns, "review_ns": review_ns,
        })
    );
}
