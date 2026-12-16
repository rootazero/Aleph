use super::*;
use crate::tasks::coordination::{CompiledLaunch, CoordTaskStatus, Priority};
use serde_json::json;

pub(crate) fn diamond() -> CompiledLaunch {
    let mut graph = CompiledLaunch::new(
        "root",
        "principal",
        "scope",
        "message",
        "revision",
        ("parent-project", true),
        json!({"input":"test"}),
    )
    .unwrap();
    for (step, deps) in [
        ("first", vec![]),
        ("a", vec!["first"]),
        ("b", vec!["first"]),
        ("last", vec!["a", "b"]),
    ] {
        graph.tasks.push(NewCoordTask {
            team_id: None,
            subject: step.to_owned(), description: String::new(),
            priority: Priority::Normal, owner: Some("researcher".into()),
            blocked_by: deps.into_iter().map(str::to_string).collect(),
            metadata: json!({"workflow_definition_revision":"revision", "workflow_step":step,"workflow_run_id":graph.run_id}),
        });
    }
    graph
}

#[tokio::test]
async fn session_settlement_tracks_failure_reopen_cancel_and_unrouted_runs() {
    use crate::workflow::control::{apply_step, WorkflowAction};
    for routed in [true, false] {
        let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let mut graph = diamond();
        graph.tasks.truncate(2);
        if routed {
            graph.snapshot["notification_origin"] = json!(["telegram", "123"]);
        }
        let run = store.commit_launch(&graph).await.unwrap();
        let set_status = |status: &str| {
            let handle = store.connection_handle();
            let id = run.task_ids[0].clone();
            let status = status.to_owned();
            async move {
                handle
                    .lock()
                    .await
                    .execute(
                        "UPDATE coord_tasks SET status=?1 WHERE id=?2",
                        rusqlite::params![status, id],
                    )
                    .unwrap();
            }
        };
        set_status("failed").await;
        let mut ready = store.workflow_notifications().await.unwrap();
        if !routed {
            assert!(ready.is_empty());
            continue;
        }
        let (generation, failed) = ready.pop().unwrap();
        assert_eq!(failed.tasks[1].status, CoordTaskStatus::Unsatisfiable);
        set_status("pending").await;
        assert!(!store.claim_workflow_notification(generation).await.unwrap());
        set_status("failed").await;
        let generation = store.workflow_notifications().await.unwrap()[0].0;
        assert!(store.claim_workflow_notification(generation).await.unwrap());
        assert!(!store.claim_workflow_notification(generation).await.unwrap());
        set_status("pending").await;
        let task = store.get_task(&run.task_ids[0]).await.unwrap().unwrap();
        assert!(apply_step(&store, &task, WorkflowAction::Cancel)
            .await
            .unwrap());
        assert!(store.workflow_notifications().await.unwrap().is_empty());
    }
}

#[tokio::test]
async fn exact_replay_ignores_live_policy_but_matches_session_incarnation_and_plan() {
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    let mut graph = diamond();
    graph.snapshot = json!({"digest":"accepted", "session_created_at":42, "inherited_mode":"work"});
    let saved = store.commit_launch(&graph).await.unwrap();
    let lookup = |principal, created, digest| {
        store.replay_launch("root", principal, "scope", "message", created, digest)
    };
    assert_eq!(
        lookup("principal", 42, "accepted").await.unwrap(),
        Some(saved.clone())
    );
    assert!(lookup("other", 42, "accepted").await.unwrap().is_none());
    assert!(lookup("principal", 43, "accepted").await.is_err());
    assert!(lookup("principal", 42, "substituted").await.is_err());
    assert!(store
        .launch_tasks("root", "other", "scope", &saved.run_id)
        .await
        .unwrap()
        .is_empty());
    graph.snapshot["inherited_mode"] = json!("code");
    assert_eq!(store.commit_launch(&graph).await.unwrap(), saved);
}

#[tokio::test]
async fn refused_dispatch_without_child_does_not_block_later_archive() {
    use super::archive::{run_state, ArchiveState};
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    let run = store.commit_launch(&diamond()).await.unwrap();
    let task = store.get_task(&run.task_ids[0]).await.unwrap().unwrap();
    let claim = store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .unwrap();
    let dispatch = store.dispatch_ref(&claim).await.unwrap();
    assert!(store
        .reserve_workflow_dispatch(&dispatch, &task.id, "child")
        .await
        .unwrap());
    let state = async || run_state(&*store.conn.lock().await, &run.run_id).unwrap();
    store.dispatch_phase(&dispatch, "unknown").await.unwrap();
    assert_eq!(state().await, ArchiveState::Pending);
    store.dispatch_phase(&dispatch, "refused").await.unwrap();
    let db = store.conn.lock().await;
    let id = uuid::Uuid::new_v4().to_string();
    super::archive::bind_dispatch(&db, &run.run_id, "first", 2, &id).unwrap();
    super::archive::register(&db, "root", Some(&id), None, "second", "turn").unwrap();
    super::archive::checkpoint(&db, "second", 2, ArchiveState::Saved).unwrap();
    drop(db);
    assert_eq!(state().await, ArchiveState::Saved);
}

async fn counts(store: &SqliteCoordTaskStore) -> (usize, usize, usize) {
    store.conn.lock().await.query_row("SELECT (SELECT count(*) FROM coord_workflow_runs), (SELECT count(*) FROM coord_tasks), (SELECT count(*) FROM coord_task_dependencies)", [], |row| Ok((row.get(0)?,row.get(1)?,row.get(2)?))).unwrap()
}

#[tokio::test]
async fn loop_launch_waits_for_committed_watch_even_after_reopen() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("loop.sqlite");
    let open = || SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    let store = open();
    store.migrate().await.unwrap();
    let mut graph = diamond();
    graph.snapshot["ordered"] = json!(true);
    let run = store.commit_launch(&graph).await.unwrap().run_id;
    drop(store);
    let store = open();
    store.migrate().await.unwrap();
    store
        .activate_loop_launch("wrong-root", &run)
        .await
        .unwrap();
    assert!(store.workflow_runs_due().await.unwrap().is_empty());
    let task = store.observe_launch("root", &run).await.unwrap().remove(0);
    assert!(store
        .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
        .await
        .unwrap()
        .is_none());
    store.activate_loop_launch("root", &run).await.unwrap();
    store.activate_loop_launch("root", &run).await.unwrap();
    store.commit_launch(&graph).await.unwrap();
    assert_eq!(store.workflow_runs_due().await.unwrap().len(), 1);
}

#[tokio::test]
async fn catalog_change_allows_exact_replay_without_new_launch() {
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    let mut graph = diamond();
    graph.snapshot = json!({"digest":"accepted","session_created_at":42});
    assert!(store
        .replay_launch("root", "principal", "scope", "message", 42, "accepted")
        .await
        .unwrap()
        .is_none());
    assert_eq!(counts(&store).await, (0, 0, 0));
    let run = store.commit_launch(&graph).await.unwrap();
    assert_eq!(
        store
            .replay_launch("root", "principal", "scope", "message", 42, "accepted")
            .await
            .unwrap(),
        Some(run)
    );
    assert!(store
        .replay_launch("root", "principal", "scope", "message", 42, "substituted")
        .await
        .is_err());
    assert_eq!(counts(&store).await, (1, 4, 4));
}

#[tokio::test]
async fn launch_rollback() {
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    store.conn.lock().await.execute_batch("CREATE TRIGGER reject_last BEFORE INSERT ON coord_task_dependencies WHEN (SELECT count(*) FROM coord_task_dependencies)=3 BEGIN SELECT RAISE(ABORT, 'last edge'); END;").unwrap();
    let err = store.commit_launch(&diamond()).await.unwrap_err();
    assert!(err.to_string().contains("last edge"), "{err}");
    let count: u32 = store
        .conn
        .lock()
        .await
        .query_row("SELECT count(*) FROM workflow_archive_targets", [], |r| {
            r.get(0)
        })
        .unwrap();
    assert_eq!(count, 0);
    assert_eq!(counts(&store).await, (0, 0, 0));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn launch_concurrent_replay() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let open = || SqliteCoordTaskStore::new(Connection::open(&path).unwrap());
    let store = open();
    store.migrate().await.unwrap();
    let other = open();
    let left = tokio::spawn(async move { other.commit_launch(&diamond()).await.unwrap() });
    let right = store.commit_launch(&diamond()).await.unwrap();
    assert_eq!(left.await.unwrap(), right);
    assert_eq!(counts(&store).await, (1, 4, 4));
    let tasks = store
        .launch_tasks("root", "principal", "scope", &right.run_id)
        .await
        .unwrap();
    assert_eq!(tasks.len(), 4);
    assert_eq!(
        store
            .launch_history("root", "principal", "scope")
            .await
            .unwrap()
            .len(),
        4
    );
    assert!(store
        .launch_history("root", "intruder", "scope")
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .observe_launch("other", &right.run_id)
        .await
        .unwrap()
        .is_empty());
    assert_eq!(
        store
            .observe_launch("root", &right.run_id)
            .await
            .unwrap()
            .len(),
        4
    );
    assert!(store
        .launch_tasks("other", "principal", "scope", &right.run_id)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .launch_tasks("root", "other", "scope", &right.run_id)
        .await
        .unwrap()
        .is_empty());
    assert!(store
        .launch_tasks("root", "principal", "other", &right.run_id)
        .await
        .unwrap()
        .is_empty());
    let target: (String, String, u32) = store
        .conn
        .lock()
        .await
        .query_row(
            "SELECT root, write_id, count(*) FROM workflow_archive_targets GROUP BY root,write_id",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(target, ("root".into(), "parent-project".into(), 1));
    assert_eq!(
        store.archive_state(&right.run_id).await.unwrap(),
        super::archive::ArchiveState::Pending
    );
    let mut retry = diamond();
    retry.tasks[0].metadata["workflow_strategy"] = json!("regenerated");
    assert_eq!(store.commit_launch(&retry).await.unwrap(), right);
    assert!(store
        .launch_tasks("root", "principal", "scope", &right.run_id)
        .await
        .unwrap()[0]
        .metadata
        .get("workflow_strategy")
        .is_none());
    let mut edited = diamond();
    edited.snapshot["input"] = json!("changed");
    assert!(store.commit_launch(&edited).await.is_err());
    let mut replaced = diamond();
    replaced.revision = "replacement".into();
    assert!(store.commit_launch(&replaced).await.is_err());
    let stored: String = store
        .conn
        .lock()
        .await
        .query_row("SELECT revision FROM coord_workflow_runs", [], |r| r.get(0))
        .unwrap();
    assert_eq!(stored, "revision");
    assert_eq!(counts(&store).await, (1, 4, 4));
}

#[tokio::test]
async fn launch_rejects_foreign_edges_before_writing() {
    let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
    store.migrate().await.unwrap();
    let mut graph = diamond();
    graph.tasks[1].blocked_by = vec!["last".into()];
    assert!(store.commit_launch(&graph).await.is_err());
    graph.tasks[1].blocked_by = vec!["external".into()];
    assert!(store.commit_launch(&graph).await.is_err());
    assert_eq!(counts(&store).await, (0, 0, 0));
}
