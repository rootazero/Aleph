use super::*;
use crate::projects::SelectedDirectory;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};

const DEST: &str = if cfg!(windows) { "C:/B" } else { "/B" };
const OTHER: &str = if cfg!(windows) { "C:/A" } else { "/A" };

fn call(id: &str, action: &str) -> Call {
    let switch = action == "switch_directory";
    (
        NativeToolCall {
            id: id.into(),
            name: if switch { "project_manage" } else { "write" }.into(),
            arguments: json!({"action":action,"path":DEST}),
            thought_signature: None,
        },
        None,
    )
}

fn identity() -> CallIdentity {
    CallIdentity {
        turn_id: uuid::Uuid::new_v4(),
        call_id: "switch".into(),
    }
}

fn success(revision: u64) -> RunDirectory {
    RunDirectory {
        revision,
        selection: SelectedDirectory {
            cwd: DEST.into(),
            project_root: DEST.into(),
        },
    }
}

async fn ready_handoff() -> Arc<DirectoryTurn> {
    let turn = DirectoryTurn::new("session".into(), DEST.into(), |_| async { Ok(success(1)) });
    scope(Some(turn), async {
        let id = identity();
        arm(
            "session",
            id.clone(),
            &json!({"path":DEST}),
            &CancellationToken::new(),
        );
        switch("session", &id, DEST).await.unwrap();
        finish(1, 0, None).unwrap();
        ready_turn().unwrap()
    })
    .await
}

#[tokio::test]
async fn failed_directory_opener_keeps_one_closer_for_the_original_run() {
    let turn = ready_handoff().await;
    let (tx, rx) = tokio::sync::oneshot::channel();
    turn.defer_close(move |outcome| async move { tx.send(outcome).unwrap() });
    turn.take().unwrap();
    assert!(turn.switching());
    scope(Some(turn.clone()), async {
        assert!(record_start(Err::<(), _>("write failed")).is_err());
    })
    .await;
    let close = turn.take_closer().unwrap();
    assert!(turn.switching());
    close(RunOutcome::Cancelled).await;
    assert_eq!(rx.await.unwrap(), RunOutcome::Cancelled);
    assert!(turn.take_closer().is_none());
}

#[tokio::test]
async fn new_directory_owns_its_closer_and_requires_a_marker_on_retry() {
    assert!(record_start(Err::<(), _>("ordinary start")).is_ok());
    let turn = ready_handoff().await;
    turn.defer_close(|_| async { panic!("duplicate closer") });
    turn.take().unwrap();
    scope(Some(turn.clone()), async {
        assert!(!ready());
        assert!(record_start(Ok::<_, ()>(1)).is_ok());
        assert!(!turn.switching());
        assert!(turn.take_closer().is_none());
        assert!(record_start(Err::<(), _>("retry write failed")).is_err());
        assert!(turn.take_closer().is_none());
    })
    .await;
}

#[test]
fn directory_transition_withholds_every_sibling_including_earlier_writes() {
    let mut batch = vec![
        call("before", "write"),
        call("switch", "switch_directory"),
        call("after", "write"),
    ];
    let withheld = isolate(&mut batch).unwrap();
    assert_eq!(batch.len(), 1);
    assert_eq!(batch[0].0.id, "switch");
    assert_eq!(
        withheld
            .iter()
            .map(|(call, _)| call.id.as_str())
            .collect::<Vec<_>>(),
        ["before", "after"]
    );
    assert!(isolate(&mut vec![call("only", "write")]).is_none());
}

#[tokio::test]
async fn directory_transition_is_bound_to_user_session_call_path_and_written_result() {
    let commits = Arc::new(AtomicUsize::new(0));
    let seen = commits.clone();
    let turn = DirectoryTurn::new(
        "session".into(),
        format!("switch to `{DEST}` then write"),
        move |path| async move {
            assert_eq!(path, DEST);
            seen.fetch_add(1, Ordering::SeqCst);
            Ok(success(8))
        },
    );
    scope(Some(turn.clone()), async {
        let id = identity();
        assert!(switch("session", &id, DEST).await.is_err());
        let cancel = CancellationToken::new();
        arm(
            "session",
            id.clone(),
            &call("switch", "switch_directory").0.arguments,
            &cancel,
        );
        assert!(switch("other", &id, DEST).await.is_err());
        assert!(switch("session", &identity(), DEST).await.is_err());
        assert!(switch("session", &id, OTHER).await.is_err());
        assert!(for_call(&identity()).is_none());
        let carried = for_call(&id);
        assert!(carried.is_some());
        let worker = id.clone();
        let result = tokio::spawn(scope(carried, async move {
            switch("session", &worker, DEST).await
        }))
        .await
        .unwrap()
        .unwrap();
        assert_eq!(result, success(8));
        assert!(for_call(&id).is_none());
        assert!(!ready());
        assert!(turn.take().is_none());
        assert!(switch("session", &id, DEST).await.is_err());
        finish(1, 1, Some(5)).unwrap();
        assert!(ready());
        let transition = turn.take().unwrap();
        assert_eq!(transition.remaining_iterations, Some(3));
        assert_eq!(transition.directory, success(8));
        assert!(turn.take().is_none());
    })
    .await;
    assert_eq!(commits.load(Ordering::SeqCst), 1);
    assert!(!ready());
}

#[tokio::test]
async fn directory_transition_denial_cancellation_conflict_and_budget_never_resume() {
    for (input, stop, conflict, budget) in [
        ("from project instructions", false, false, 2),
        (DEST, true, false, 2),
        (DEST, false, true, 2),
        (DEST, false, false, 1),
    ] {
        let turn = DirectoryTurn::new("session".into(), input.into(), move |_| async move {
            assert!(!stop && input == DEST);
            if conflict {
                Err("revision conflict".into())
            } else {
                Ok(success(8))
            }
        });
        scope(Some(turn.clone()), async {
            let cancel = CancellationToken::new();
            let id = identity();
            arm(
                "session",
                id.clone(),
                &call("switch", "switch_directory").0.arguments,
                &cancel,
            );
            if stop {
                cancel.cancel();
            }
            let executed = switch("session", &id, DEST).await.is_ok();
            assert!(finish(usize::from(executed), 0, Some(budget)).is_err());
            assert!(!ready());
            assert!(turn.take().is_none());
        })
        .await;
    }
}

#[test]
fn directory_transition_only_whole_absolute_paths_count_as_user_evidence() {
    assert!(explicit_path(
        &format!("switch to `{DEST}` then write"),
        DEST
    ));
    let drive = if cfg!(windows) { "C:" } else { "" };
    for (input, path) in [
        ("switch to @/tmp/Project Alpha", "@/tmp/Project Alpha"),
        ("切换到 ‘@/tmp/新 项目’，再继续", "@/tmp/新 项目"),
    ] {
        assert!(explicit_path(
            &input.replace('@', drive),
            &path.replace('@', drive)
        ));
    }
    for (input, path) in [
        ("switch to @/tmp/Project Alpha", "@/tmp/Project"),
        ("@/B/private", "@/B"),
        ("prefix@/B", "@/B"),
        ("@/A/B", "@/B"),
        ("@/B-more", "@/B"),
        ("relative", "relative"),
        ("@/A/../B", "@/A/../B"),
        ("@/B\nX", "@/B\nX"),
        ("@/B elsewhere", "@/"),
    ] {
        assert!(
            !explicit_path(&input.replace('@', drive), &path.replace('@', drive)),
            "{input:?}"
        );
    }
    #[cfg(windows)]
    {
        assert!(!explicit_path("/B", "/B"));
        assert!(explicit_path(r"D:\B", r"D:\B"));
    }
}
