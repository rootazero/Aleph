use super::run::*;
use super::*;
use crate::capability::{
    collaboration::{ingress, set_enabled},
    provider::ProviderState,
};
use serde_json::json;

pub(crate) fn mounted(dir: &std::path::Path) -> Arc<CoordRuntime> {
    let runtime = CoordRuntime::new(Some(dir.to_owned()), Arc::new(GatewayEventBus::new()));
    for name in ["tasks", "teams", "workflow", "swarm"] {
        runtime
            .mount(
                name,
                Source {
                    provider: ingress(name),
                    calls: Default::default(),
                    withdrawn: Default::default(),
                    retired: Default::default(),
                },
            )
            .unwrap();
    }
    runtime
}
pub(crate) async fn cycle(runtime: &CoordRuntime, name: &str) {
    let source = match name {
        "teams" => runtime.teams.db.source(),
        "workflow" => runtime.workflow.source(),
        "swarm" => runtime.swarm.source(),
        _ => runtime.task.source(),
    }
    .unwrap();
    source.provider.transition(ProviderState::Stopping).unwrap();
    runtime.stop_source(name).await.unwrap();
    source.provider.transition(ProviderState::Stopped).unwrap();
    source.provider.transition(ProviderState::Disabled).unwrap();
    set_enabled(&source.provider, true);
}
fn spec(kind: RunKind, team: bool) -> RunSpec {
    RunSpec {
        kind,
        target: if team {
            RunTarget::Team {
                team_id: "t".into(),
                members: Default::default(),
            }
        } else {
            RunTarget::Personal {
                parent_agent: "main".into(),
            }
        },
        origin: RunOrigin {
            user: "u".into(),
            session: "s".into(),
            project: None,
            reply_to: None,
        },
        request_id: "start".into(),
        authorization_digest: "digest".into(),
        snapshot: json!({"launch_version":1,"budget":crate::swarm::Budget::default(),"goal":"test"}),
        parent_run: None,
        parent_step: None,
    }
}
#[tokio::test]
async fn admin_stop_swarm_requires_owner_resume_after_reopen() {
    for (name, team, spent) in [
        ("teams", true, false),
        ("swarm", false, true),
        ("tasks", false, false),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let runtime = mounted(dir.path());
        let spec = spec(RunKind::Swarm, team);
        let (id, first) = {
            let slot = runtime.store(None).await.unwrap();
            let store = slot.as_ref().unwrap();
            store
                .record_launch(&spec, LaunchAction::Prepare)
                .await
                .unwrap();
            let id = store.commit_run(&spec, vec![]).await.unwrap().run_id;
            if spent {
                store
                    .connection_handle()
                    .lock()
                    .await
                    .execute("UPDATE coord_swarm SET rounds_used=rounds-1", [])
                    .unwrap();
            }
            (id, store.next_decision().await.unwrap().unwrap())
        };
        cycle(&runtime, name).await;
        drop(runtime);
        let reopened = mounted(dir.path());
        let slot = reopened.store(None).await.unwrap();
        let store = slot.as_ref().unwrap();
        assert!(store.next_decision().await.unwrap().is_none(), "{name}");
        let paused = store.swarm_snapshot(&id).await.unwrap();
        assert_eq!(paused.state, "paused");
        assert!(paused.version > first.version);
        assert_eq!(paused.budget.rounds_used, first.budget.rounds_used);
        assert!(store
            .control_run("other", &id, "resume", RunControl::Resume)
            .await
            .is_err());
        for _ in 0..2 {
            store
                .control_run("u", &id, "resume", RunControl::Resume)
                .await
                .unwrap();
        }
        if spent {
            assert_eq!(store.swarm_snapshot(&id).await.unwrap().state, "budget");
            assert!(store.next_decision().await.unwrap().is_none());
        } else {
            assert_eq!(
                store
                    .next_decision()
                    .await
                    .unwrap()
                    .unwrap()
                    .budget
                    .rounds_used,
                2
            );
        }
    }
}
#[tokio::test]
async fn admin_stop_workflow_restores_only_owned_steps_after_history() {
    let dir = tempfile::tempdir().unwrap();
    let runtime = mounted(dir.path());
    use crate::gateway::{
        caller_identity::CALLER_USER,
        handlers::coordination::handle,
        protocol::JsonRpcRequest,
        session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        },
        visibility,
    };
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: dir.path().join("sessions"),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = crate::routing::session_key::SessionKey::main("main");
    sessions.get_or_create(&key).await.unwrap();
    let mut spec = spec(RunKind::Workflow, false);
    spec.origin.user = visibility::owner_or_legacy(None).to_owned();
    spec.origin.session = key.to_key_string();
    let receipt = {
        let slot = runtime.store(None).await.unwrap();
        let store = slot.as_ref().unwrap();
        store.connection_handle().lock().await.execute_batch("WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i<10001) INSERT INTO coord_tasks(id,subject,status,created_at) SELECT 'old'||i,'old','completed',i FROM n").unwrap();
        store
            .record_launch(&spec, LaunchAction::Prepare)
            .await
            .unwrap();
        let steps = ["a", "b", "clarify", "user", "unknown"]
            .into_iter()
            .map(|s| StepDraft {
                step_id: s.into(),
                task: NewCoordTask {
                    team_id: None,
                    subject: s.into(),
                    description: String::new(),
                    owner: None,
                    priority: Priority::Normal,
                    blocked_by: vec![],
                    metadata: json!({}),
                },
                depends_on: if s == "b" { vec!["a".into()] } else { vec![] },
            })
            .collect();
        let receipt = store.commit_run(&spec, steps).await.unwrap();
        store
            .control_task(&receipt.task_ids[3], TaskControl::Pause)
            .await
            .unwrap();
        store.connection_handle().lock().await.execute_batch("UPDATE coord_tasks SET status='paused',result='question' WHERE subject='clarify';UPDATE coord_tasks SET status='in_progress',claim_id='attempt' WHERE subject='unknown'").unwrap();
        receipt
    };
    cycle(&runtime, "workflow").await;
    cycle(&runtime, "tasks").await;
    let store = runtime.acquire().await.unwrap();
    let ids = &receipt.task_ids;
    for id in ids {
        assert_eq!(
            store.get_task(id).await.unwrap().unwrap().status,
            CoordTaskStatus::Paused
        );
    }
    let teams = Arc::new(crate::teams::store::SqliteTeamStore::new(
        rusqlite::Connection::open_in_memory().unwrap(),
    ));
    let rpc = |user: String, method: &str| {
        CALLER_USER.scope(Some(user),handle(JsonRpcRequest::new(method,Some(json!({"session":spec.origin.session,"run_id":receipt.run_id,"request_id":"restore","action":"resume"})),Some(json!(1))),teams.clone(),store.clone(),sessions.clone(),Arc::new(None)))
    };
    assert!(rpc("other".into(), "workflow.control")
        .await
        .error
        .is_some());
    let status = rpc(spec.origin.user.clone(), "workflow.status")
        .await
        .result
        .unwrap();
    assert_eq!(status["can_resume"], true);
    for _ in 0..2 {
        let response = rpc(spec.origin.user.clone(), "workflow.control").await;
        assert!(response.error.is_none(), "{:?}", response.error);
    }
    let status = rpc(spec.origin.user.clone(), "workflow.status")
        .await
        .result
        .unwrap();
    assert_eq!(status["can_resume"], false);
    assert_eq!(status["can_pause"], true);
    for (i, id) in ids.iter().enumerate() {
        let task = store.get_task(id).await.unwrap().unwrap();
        assert_eq!(
            task.status,
            if i == 1 {
                CoordTaskStatus::Blocked
            } else if i == 0 {
                CoordTaskStatus::Pending
            } else {
                CoordTaskStatus::Paused
            }
        );
        if i == 1 {
            assert_eq!(task.dependencies, vec![ids[0].clone()]);
        }
        if i == 4 {
            assert!(task.result.unwrap().contains("attempt"));
        }
    }
}
