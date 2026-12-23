use super::*;
use crate::{
    builtin_tools::workflow_tool::{WorkflowArgs, WorkflowTool},
    gateway::{execution_engine::LiveUserTurn, session_store::types::SessionMetadata},
    tasks::coordination::{
        run::*, store::SqliteCoordTaskStore, CompiledLaunch, CoordTaskStatus, CoordTaskStore,
        NewCoordTask, Priority,
    },
    tools::{
        turn_context::{TURN_CONTEXT, USER_GRANT},
        AlephTool,
    },
};
use serde_json::json;
use std::sync::Arc;

async fn authenticated<T>(text: &str, invoke: impl std::future::Future<Output = T>) -> T {
    let (turn, _) = crate::workflow::launch::tests::parent(text, false);
    let request = RunRequest {
        run_id: turn.run_id.clone(),
        session_key: turn.session_key.clone(),
        input: text.into(),
        timeout_secs: None,
        metadata: Default::default(),
        attachments: vec![],
        pending_media: Default::default(),
        workspace_override: None,
        max_iterations_override: None,
        model_override: None,
        telecom_public: None,
        telecom_authority: None,
    };
    let session = SessionMetadata {
        key: request.session_key.to_key_string(),
        owner_user_id: Some("alice".into()),
        scope_id: Some("personal:alice".into()),
        ..Default::default()
    };
    crate::gateway::caller_identity::with_verified_caller_identity(
        Some("operator".into()),
        Some("alice".into()),
        false,
        None,
        Some("alice".into()),
        async {
            let accepted =
                accept_message_with(&request, &session, None, None, || Some([42; 32])).unwrap();
            accepted
                .scope(async {
                    let _live = LiveUserTurn::bind(&request).unwrap();
                    let grant = LiveUserTurn::grant(&request).unwrap();
                    crate::scope::with_scope(
                        Some(crate::scope::ScopeAttribution::personal("alice")),
                        TURN_CONTEXT.scope(turn, USER_GRANT.scope(Some(grant), invoke)),
                    )
                    .await
                })
                .await
        },
    )
    .await
}

async fn open(path: &std::path::Path) -> Arc<SqliteCoordTaskStore> {
    let db = Arc::new(SqliteCoordTaskStore::new(
        rusqlite::Connection::open(path).unwrap(),
    ));
    db.migrate().await.unwrap();
    db
}
fn task() -> NewCoordTask {
    NewCoordTask {
        team_id: None,
        subject: "step".into(),
        description: String::new(),
        priority: Priority::Normal,
        owner: Some("coder".into()),
        blocked_by: vec![],
        metadata: json!({"workflow":"research report"}),
    }
}
async fn legacy(db: &SqliteCoordTaskStore) -> String {
    let mut graph = CompiledLaunch::new(
        &SessionKey::main("main").to_key_string(),
        "alice",
        "personal:alice",
        "message",
        "revision",
        ("alice", true),
        json!({}),
    )
    .unwrap();
    let mut step = task();
    step.metadata["workflow_definition_revision"] = json!("revision");
    step.metadata["workflow_step"] = json!("step");
    step.metadata["workflow_run_id"] = json!(graph.run_id);
    graph.tasks.push(step);
    db.commit_launch(&graph).await.unwrap().run_id
}
async fn shared(db: &SqliteCoordTaskStore, user: &str) -> RunReceipt {
    let spec = RunSpec {
        kind: RunKind::Workflow,
        target: RunTarget::Personal {
            parent_agent: "main".into(),
        },
        origin: RunOrigin {
            user: user.into(),
            session: SessionKey::main("main").to_key_string(),
            project: None,
            reply_to: None,
        },
        request_id: format!("request-{user}"),
        authorization_digest: "verified".into(),
        snapshot: json!({}),
        parent_run: None,
        parent_step: None,
    };
    let step = StepDraft {
        step_id: "step".into(),
        task: task(),
        depends_on: vec![],
    };
    db.commit_run(&spec, vec![step]).await.unwrap()
}
fn args(action: &str, id: Option<&str>) -> WorkflowArgs {
    let mut args = json!({"action":action,"name":"research_report"});
    if let Some(id) = id {
        args["run_id"] = json!(id);
    }
    serde_json::from_value(args).unwrap()
}
#[tokio::test]
async fn workflow_history_shared_only_and_mixed_after_restart() {
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("coord.db");
    let db = open(&path).await;
    let new = shared(&db, "alice").await;
    let other = shared(&db, "bob").await;
    assert_eq!(shared(&db, "alice").await.run_id, new.run_id);
    authenticated("show history", async {
        let tool = WorkflowTool::new(db.clone(), None);
        let runs = tool.call(args("runs", None)).await.unwrap().runs.unwrap();
        assert_eq!(runs.len(), 1);
        assert_eq!(runs[0].run_id, new.run_id);
        assert_eq!(
            tool.call(args("status", None))
                .await
                .unwrap()
                .run_id
                .as_deref(),
            Some(new.run_id.as_str())
        );
        let help = tool.call(WorkflowArgs::Help {}).await.unwrap().message;
        assert!(help.contains(&new.run_id) && !help.contains(&other.run_id));
        for (root, principal, scope) in [
            (
                SessionKey::main("main").to_key_string(),
                "alice",
                "personal:bob",
            ),
            ("different".into(), "alice", "personal:alice"),
            (
                SessionKey::main("main").to_key_string(),
                "bob",
                "personal:bob",
            ),
        ] {
            assert!(db
                .launch_history(&root, principal, scope)
                .await
                .unwrap()
                .is_empty());
        }
    })
    .await;
    let old = legacy(&db).await;
    drop(db);
    let db = open(&path).await;
    authenticated("inspect history", async {
        let tool = WorkflowTool::new(db.clone(), None);
        let runs = tool.call(args("runs", None)).await.unwrap().runs.unwrap();
        assert_eq!(runs.len(), 2);
        for id in [&old, &new.run_id] {
            assert!(runs.iter().any(|r| &r.run_id == id));
            assert_eq!(
                tool.call(args("status", Some(id)))
                    .await
                    .unwrap()
                    .run_id
                    .as_ref(),
                Some(id)
            );
        }
        let help = tool.call(WorkflowArgs::Help {}).await.unwrap().message;
        assert_eq!(help.matches(&old).count(), 1);
        assert_eq!(help.matches(&new.run_id).count(), 1);
        assert!(!help.contains(&other.run_id));
        let conn = db.connection_handle();
        let writes = conn.lock().await.total_changes();
        let before =
            serde_json::to_value(db.list_tasks(Default::default()).await.unwrap()).unwrap();
        for action in ["status", "pause", "cancel", "resume", "rerun_failed"] {
            let err = tool.call(args(action, None)).await.unwrap_err();
            let raw =
                serde_json::from_value(json!({"action":action,"name":"research report"})).unwrap();
            assert!(tool
                .call(raw)
                .await
                .unwrap_err()
                .to_string()
                .contains("Specify run_id"));
            assert!(
                err.to_string().contains("Specify run_id"),
                "{action}: {err}"
            );
            assert_eq!(
                serde_json::to_value(db.list_tasks(Default::default()).await.unwrap()).unwrap(),
                before
            );
        }
        assert!(tool
            .call(args("cancel", Some(&other.run_id)))
            .await
            .is_err());
        assert_eq!(conn.lock().await.total_changes(), writes);
        tool.call(args("cancel", Some(&new.run_id))).await.unwrap();
        assert_eq!(
            db.get_task(&new.task_ids[0]).await.unwrap().unwrap().status,
            CoordTaskStatus::Cancelled
        );
        assert_eq!(
            db.get_task(&other.task_ids[0])
                .await
                .unwrap()
                .unwrap()
                .status,
            CoordTaskStatus::Pending
        );
        assert_eq!(
            db.launch_tasks(
                &SessionKey::main("main").to_key_string(),
                "alice",
                "personal:alice",
                &old
            )
            .await
            .unwrap()[0]
                .status,
            CoordTaskStatus::Pending
        );
        let paused = tool.call(args("pause", Some(&old))).await.unwrap();
        assert_eq!(paused.run_id.as_ref(), Some(&old));
        assert_eq!(
            db.get_task(&new.task_ids[0]).await.unwrap().unwrap().status,
            CoordTaskStatus::Cancelled
        );
    })
    .await;
}

#[tokio::test]
async fn workflow_history_legacy_canonical_name_controls() {
    let dir = tempfile::tempdir().unwrap();
    let db = open(&dir.path().join("coord.db")).await;
    let old = legacy(&db).await;
    let tool = WorkflowTool::new(db, None);
    for action in ["status", "pause", "resume", "cancel"] {
        let result = authenticated(&format!("{action} {old}"), tool.call(args(action, None)))
            .await
            .unwrap();
        assert_eq!(result.run_id.as_ref(), Some(&old));
    }
}
