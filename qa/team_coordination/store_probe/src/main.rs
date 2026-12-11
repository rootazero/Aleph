use coordination_probe::tasks::coordination::{
    store::SqliteCoordTaskStore, CoordTask, CoordTaskStatus as Status, CoordTaskStore,
    CoordTaskUpdate, NewCoordTask, Priority, ScheduledClaim,
};
use rusqlite::Connection;
use serde_json::{json, Value};
use std::time::Instant;

#[cfg(feature = "candidate")]
mod boundaries;

#[cfg(not(feature = "candidate"))]
use coordination_probe::tasks::coordination::merge_metadata_patch;
#[cfg(feature = "candidate")]
use coordination_probe::tasks::coordination::TaskMetadataUpdate;

async fn seed(store: &SqliteCoordTaskStore) -> CoordTask {
    store
        .create_task(NewCoordTask {
            team_id: None,
            subject: "Coordination".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: Vec::new(),
            metadata: json!({ "old": true, "fixed": "seed" }),
        })
        .await
        .unwrap()
}

async fn patch(store: &SqliteCoordTaskStore, observed: &CoordTask, patch: Value) -> CoordTask {
    #[cfg(feature = "candidate")]
    let metadata = TaskMetadataUpdate(patch);
    #[cfg(not(feature = "candidate"))]
    let metadata = merge_metadata_patch(&observed.metadata, patch);
    store
        .update_task(
            &observed.id,
            CoordTaskUpdate {
                metadata: Some(metadata),
                ..Default::default()
            },
        )
        .await
        .unwrap()
}

async fn status(store: &SqliteCoordTaskStore, observed: &CoordTask, status: Status) -> CoordTask {
    store
        .update_task(
            &observed.id,
            CoordTaskUpdate {
                status: Some(status),
                ..Default::default()
            },
        )
        .await
        .unwrap()
}

async fn settle(store: &SqliteCoordTaskStore, observed: &CoordTask, status: Status) -> bool {
    #[cfg(feature = "candidate")]
    return store
        .update_task_if_current(
            observed,
            CoordTaskUpdate {
                status: Some(status),
                ..Default::default()
            },
        )
        .await
        .unwrap()
        .is_some();
    #[cfg(not(feature = "candidate"))]
    {
        self::status(store, observed, status).await;
        true
    }
}

async fn retry(store: &SqliteCoordTaskStore, observed: &CoordTask) -> bool {
    #[cfg(feature = "candidate")]
    return store.retry_task(observed).await.unwrap().is_some();
    #[cfg(not(feature = "candidate"))]
    {
        let metadata = coordination_probe::tasks::coordination::retry::with_retry_budget_reset_at(
            observed.metadata.clone(),
            chrono::Utc::now().timestamp().max(0) as u64,
        );
        store
            .update_task(
                &observed.id,
                CoordTaskUpdate {
                    status: Some(Status::Pending),
                    result: Some(String::new()),
                    metadata: Some(metadata),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        if let Some(holder) = observed.locked_by.as_deref() {
            store.release_lock(&observed.id, holder).await.unwrap();
        }
        true
    }
}

#[tokio::main(flavor = "current_thread")]
async fn main() {
    #[cfg(feature = "candidate")]
    if std::env::args().nth(1).as_deref() == Some("--boundaries") {
        boundaries::run().await;
        return;
    }

    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("coord.sqlite");
    let a = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    a.migrate().await.unwrap();
    let b = SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    let mut lost_keys = 0;
    let mut stale_outcomes = 0;
    let mut stale_retries = 0;
    let count = 100;
    for n in 0..count {
        let (first, second) = if n % 2 == 0 { (&a, &b) } else { (&b, &a) };
        let old = seed(first).await;
        let seen = second.get_task(&old.id).await.unwrap().unwrap();
        patch(first, &old, json!({ "first": n })).await;
        let after = patch(second, &seen, json!({ "second": n, "old": null })).await;
        assert_eq!(after.metadata["fixed"], "seed");
        assert_eq!(after.metadata["second"], n);
        assert!(after.metadata.get("old").is_none());
        lost_keys += usize::from(after.metadata["first"] != n);

        let task = seed(first).await;
        let claimed = first
            .claim_scheduled_task(&task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        status(second, &task, Status::Cancelled).await;
        let settled = settle(
            first,
            &claimed,
            [
                Status::Failed,
                Status::Pending,
                Status::Completed,
                Status::WaitingReview,
            ][n % 4],
        )
        .await;
        let current = second.get_task(&task.id).await.unwrap().unwrap();
        assert_eq!(settled, current.status != Status::Cancelled);
        stale_outcomes += usize::from(settled);

        let task = seed(first).await;
        first.acquire_lock(&task.id, "worker").await.unwrap();
        let observed = status(first, &task, Status::Failed).await;
        assert!(retry(first, &observed).await);
        let pending = second.get_task(&task.id).await.unwrap().unwrap();
        assert!(pending.locked_by.is_none());
        let successor = second
            .claim_scheduled_task(&pending, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(successor.locked_by.as_deref(), Some("worker"));
        retry(first, &observed).await;
        let current = second.get_task(&task.id).await.unwrap().unwrap();
        stale_retries += usize::from(
            current.status != Status::InProgress || current.locked_by != successor.locked_by,
        );
    }

    let task = seed(&a).await;
    let mut edit_ns = Vec::new();
    let mut settlement_ns = Vec::new();
    for n in 0..1_100 {
        let start = Instant::now();
        let seen = a.get_task(&task.id).await.unwrap().unwrap();
        let updated = patch(&a, &seen, json!({ "counter": n })).await;
        let edit_ns_sample = start.elapsed().as_nanos();
        assert_eq!(updated.metadata["counter"], n);
        let pending = status(&a, &task, Status::Pending).await;
        let claimed = a
            .claim_scheduled_task(&pending, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        let start = Instant::now();
        assert!(settle(&a, &claimed, Status::Completed).await);
        let settlement_ns_sample = start.elapsed().as_nanos();
        assert_eq!(
            b.get_task(&task.id).await.unwrap().unwrap().status,
            Status::Completed
        );
        a.release_lock(&task.id, "worker").await.unwrap();
        if n >= 100 {
            edit_ns.push(edit_ns_sample);
            settlement_ns.push(settlement_ns_sample);
        }
    }
    println!(
        "{}",
        json!({
            "cases_each": count, "lost_keys": lost_keys, "stale_outcomes": stale_outcomes,
            "stale_retries": stale_retries, "edit_ns": edit_ns, "settlement_ns": settlement_ns,
        })
    );
}
