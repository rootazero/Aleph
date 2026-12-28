use super::*;
use alephcore::{
    gateway::{
        agent_instance::{AgentInstance, AgentInstanceConfig, AgentRegistry},
        event_bus::GatewayEventBus,
        event_emitter::EventEmitter,
        execution_adapter::ExecutionAdapter,
        execution_engine::{ExecutionError, RunRequest, RunStatus},
        inter_agent_policy::AgentToAgentPolicy,
        model_override::ModelOverride,
        telecom::PersistedTelecomMarker,
        GatewayContext, ResumeCoordinator,
    },
    providers::session_model_handle::{publish_selectable_models, SelectableModelsSnapshot},
    session::events::RunEnvelopeSnapshot,
    tasks::coordination::{
        scheduler::{DispatcherConfig, TaskScheduler},
        ScheduledClaim, TaskControl,
    },
    teams::{run_mode::TEAM_TASK_TASK_TYPE, NewTeam, NewTeamMember, SqliteTeamStore, TeamStore},
};
use std::{
    sync::{Arc, Mutex},
    time::Duration,
};

const BOOT: &str = "ALEPH_TEST_NATIVE_RESTART";
const PAIRS: [(&str, &str); 2] = [("alpha", "model-a"), ("beta", "model-b")];

struct Adapter {
    sessions: Arc<FileSessionStore>,
    calls: Mutex<
        Vec<(
            String,
            Option<ModelOverride>,
            String,
            std::collections::HashMap<String, String>,
        )>,
    >,
    release: tokio::sync::Semaphore,
}
#[async_trait::async_trait]
impl ExecutionAdapter for Adapter {
    async fn execute(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        _: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        self.calls.lock().unwrap().push((
            agent.id().into(),
            request.model_override,
            request.input,
            request.metadata,
        ));
        self.release.acquire().await.unwrap().forget();
        self.sessions
            .get_or_create(&request.session_key)
            .await
            .unwrap();
        self.sessions
            .append_message(
                &request.session_key,
                MessageRecord {
                    id: request.run_id.clone(),
                    role: "assistant".into(),
                    content: format!("receipt-{}", agent.id()),
                    timestamp: now_ms(),
                    metadata: Some(json!({"run_id":request.run_id})),
                    input_tokens: 0,
                    output_tokens: 0,
                    tool_call_id: None,
                    tool_name: None,
                },
            )
            .await
            .unwrap();
        Ok(())
    }
    async fn cancel(&self, id: &str) -> Result<(), ExecutionError> {
        Err(ExecutionError::RunNotFound(id.into()))
    }
    async fn get_status(&self, _: &str) -> Option<RunStatus> {
        None
    }
    async fn active_run_count(&self) -> usize {
        0
    }
}

pub(super) async fn exercise(test: &str, limit: Option<usize>) {
    let cap = limit.is_some();
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    {
        let db = SqliteCoordTaskStore::new(open_sqlite_safe(&root.join("tasks.db")).unwrap());
        db.migrate().await.unwrap();
        let teams = SqliteTeamStore::new(open_sqlite_safe(&root.join("teams.db")).unwrap());
        teams.migrate().await.unwrap();
        let team = teams
            .create_team(NewTeam {
                name: "panel".into(),
                description: String::new(),
                leader_id: "panel".into(),
            })
            .await
            .unwrap();
        let events = event_store(&root.join("events.db"));
        let mut ids = Vec::new();
        let n = if cap { 4 } else { 2 };
        for i in 0..=n {
            let owner = if i == n {
                "panel".to_owned()
            } else {
                format!("worker{i}")
            };
            teams
                .add_member(NewTeamMember {
                    team_id: team.id.clone(),
                    agent_id: owner.clone(),
                    role: "worker".into(),
                    ..Default::default()
                })
                .await
                .unwrap();
            let task = db
                .create_task(NewCoordTask {
                    team_id: Some(team.id.clone()),
                    owner: Some(owner.clone()),
                    subject: owner.clone(),
                    description: "calibrate".into(),
                    priority: Priority::Normal,
                    blocked_by: if i == n { ids.clone() } else { vec![] },
                    metadata: json!({"managed_by":"dispatcher"}),
                })
                .await
                .unwrap();
            if i == n {
                if !cap {
                    let at = now_ms();
                    let key = SessionKey::task("panel", TEAM_TASK_TASK_TYPE, &task.id);
                    let mut history = vec![(
                        SessionEvent::RunStarted {
                            workspace_evidence: None,
                            run_id: "parent".into(),
                            at,
                            project_root: None,
                            envelope: None,
                            telecom_provenance: PersistedTelecomMarker::Ordinary,
                        },
                        at,
                    )];
                    for (index, id) in ids.iter().enumerate() {
                        history.push((
                            SessionEvent::SubagentSpawned {
                                attribution: None,
                                turn_id: uuid::Uuid::new_v4(),
                                child_id: SessionKey::task(
                                    format!("worker{index}"),
                                    TEAM_TASK_TASK_TYPE,
                                    id,
                                ),
                                flow: "panel".into(),
                                at,
                            },
                            at,
                        ));
                    }
                    events
                        .append_batch(&key, 1, &history, None, Durability::Barrier)
                        .await
                        .unwrap();
                }
                break;
            }
            ids.push(task.id.clone());
            let claim = db
                .claim_scheduled_task(&task, ScheduledClaim::Run)
                .await
                .unwrap()
                .unwrap();
            if cap {
                continue;
            }
            assert!(db.begin_dispatch(&claim).await.unwrap());
            let run_id = db.list_task_runs(&task.id).await.unwrap().pop().unwrap().id;
            let (provider, model) = PAIRS[i];
            let at = now_ms();
            let key = SessionKey::task(&owner, TEAM_TASK_TASK_TYPE, &task.id);
            events
                .append_batch(
                    &key,
                    1,
                    &[(
                        SessionEvent::RunStarted {
                            workspace_evidence: None,
                            run_id,
                            at,
                            project_root: None,
                            envelope: Some(RunEnvelopeSnapshot {
                                model: Some(model.into()),
                                model_provider: Some(provider.into()),
                                exec_tier: Some("plan".into()),
                                think_level: Some("max".into()),
                                memory_mode: Some("off".into()),
                                ..Default::default()
                            }),
                            telecom_provenance: PersistedTelecomMarker::Ordinary,
                        },
                        at,
                    )],
                    None,
                    Durability::Barrier,
                )
                .await
                .unwrap();
        }
    }
    let boots = match limit {
        Some(n) => vec![n.to_string()],
        None => vec!["missing".to_owned(), "restored".to_owned()],
    };
    for boot in boots {
        assert!(std::process::Command::new(env::current_exe().unwrap())
            .args(["--exact", test, "--nocapture"])
            .env(BOOT, boot)
            .env("ALEPH_HOME", root)
            .env("ALEPH_TEAM_MEMBER_WORKTREE", "0")
            .status()
            .unwrap()
            .success());
    }
}

pub(super) async fn run_boot() -> bool {
    let Ok(boot) = env::var(BOOT) else {
        return false;
    };
    let root = PathBuf::from(env::var_os("ALEPH_HOME").unwrap());
    let db = Arc::new(SqliteCoordTaskStore::new(
        open_sqlite_safe(&root.join("tasks.db")).unwrap(),
    ));
    db.migrate().await.unwrap();
    let teams = Arc::new(SqliteTeamStore::new(
        open_sqlite_safe(&root.join("teams.db")).unwrap(),
    ));
    teams.migrate().await.unwrap();
    let events = Arc::new(event_store(&root.join("events.db")));
    alephcore::session::store::set_global_session_event_store(events.clone());
    let mut config = alephcore::Config::default();
    let limit = boot.parse::<usize>().ok();
    if let Some(limit) = limit {
        config.resume.max_concurrent = limit;
    }
    if boot == "restored" {
        for (p, m) in PAIRS {
            config
                .providers
                .insert(p.into(), alephcore::ProviderConfig::test_config(m));
        }
    }
    let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
    publish_selectable_models(SelectableModelsSnapshot::from_config(
        &config,
        names.clone(),
        &names,
        |_| true,
    ));
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: root.join("rows"),
            ..Default::default()
        })
        .unwrap(),
    );
    let agents = Arc::new(AgentRegistry::new());
    let tasks = db.list_tasks(Default::default()).await.unwrap();
    let mut workers = vec![];
    for task in tasks {
        let owner = task.owner.unwrap();
        if owner != "panel" {
            workers.push(task.id);
        }
        agents
            .register(
                AgentInstance::new(
                    AgentInstanceConfig {
                        agent_id: owner.clone(),
                        model: "new/default".into(),
                        workspace: root.join("workspace"),
                        agent_dir: root.join(&owner),
                        ..Default::default()
                    },
                    sessions.clone(),
                )
                .unwrap(),
            )
            .await;
    }
    assert_eq!(workers.len(), if limit.is_some() { 4 } else { 2 });
    let adapter = Arc::new(Adapter {
        sessions: sessions.clone(),
        calls: Mutex::new(vec![]),
        release: tokio::sync::Semaphore::new(if limit.is_some() { 0 } else { 8 }),
    });
    let context = GatewayContext::new(
        sessions.clone(),
        agents.clone(),
        adapter.clone(),
        Arc::new(AgentToAgentPolicy::permissive()),
    );
    let scheduler = Arc::new(
        TaskScheduler::new(
            db.clone(),
            Some(teams),
            None,
            None,
            context,
            Arc::new(alephcore::projects::ProjectStore::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            DispatcherConfig {
                max_concurrent: 4,
                max_per_owner: 0,
                ..Default::default()
            },
            Default::default(),
        )
        .with_resume_config(config.resume.clone()),
    );
    let coordinator = Arc::new(
        ResumeCoordinator::new(
            events,
            config.resume,
            adapter.clone(),
            agents,
            sessions,
            Arc::new(GatewayEventBus::new()),
        )
        .with_task_scheduler(&scheduler),
    );
    if boot == "restored" {
        for id in &workers {
            db.control_task(id, TaskControl::Resume).await.unwrap();
        }
    }
    let (report, ()) = tokio::join!(
        coordinator.resume_interrupted_runs(),
        scheduler.dispatch_once_for_test()
    );
    assert_eq!(report.resumed, 0);
    if boot == "missing" {
        assert!(report.delegated >= 1, "{report:?}");
        for id in &workers {
            assert_eq!(
                db.get_task(id).await.unwrap().unwrap().status,
                CoordTaskStatus::Paused
            );
            db.control_task(id, TaskControl::Resume).await.unwrap();
        }
        scheduler.dispatch_once_for_test().await;
    }
    if let Some(limit) = limit {
        tokio::time::timeout(Duration::from_secs(5), async {
            while adapter.calls.lock().unwrap().len() < limit {
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        let active = db
            .list_tasks(Default::default())
            .await
            .unwrap()
            .into_iter()
            .filter(|t| t.status == CoordTaskStatus::InProgress)
            .count();
        assert_eq!(
            active, limit,
            "ordinary dispatcher capacity leaked into recovery"
        );
        adapter.release.add_permits(1);
        tokio::time::timeout(Duration::from_secs(5), async {
            while adapter.calls.lock().unwrap().len() == limit {
                scheduler.dispatch_once_for_test().await;
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap();
        assert_eq!(adapter.calls.lock().unwrap().len(), limit + 1);
        adapter.release.add_permits(workers.len());
    }
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let rows = db.list_tasks(Default::default()).await.unwrap();
            if rows
                .iter()
                .filter(|t| t.owner.as_deref() != Some("panel"))
                .all(|t| {
                    matches!(
                        t.status,
                        CoordTaskStatus::Paused
                            | CoordTaskStatus::Completed
                            | CoordTaskStatus::Failed
                    )
                })
            {
                break;
            }
            if limit.is_some() {
                scheduler.dispatch_once_for_test().await;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    if boot == "missing" {
        assert!(adapter.calls.lock().unwrap().is_empty());
        for id in &workers {
            assert_eq!(
                db.get_task(id).await.unwrap().unwrap().status,
                CoordTaskStatus::Paused
            );
        }
        return true;
    }
    assert_eq!(
        adapter
            .calls
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.0 != "panel")
            .count(),
        workers.len(),
        "every interrupted child must resume exactly once"
    );
    scheduler.dispatch_once_for_test().await;
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if db
                .list_tasks(Default::default())
                .await
                .unwrap()
                .iter()
                .all(|t| t.status == CoordTaskStatus::Completed)
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap();
    scheduler.dispatch_once_for_test().await;
    let calls = adapter.calls.lock().unwrap();
    assert_eq!(calls.len(), workers.len() + 1);
    let parent = &calls.last().unwrap();
    assert_eq!(parent.0, "panel");
    for i in 0..workers.len() {
        let id = format!("worker{i}");
        let child = calls.iter().find(|c| c.0 == id).unwrap();
        assert!(
            parent.2.contains(&format!("receipt-{id}")),
            "parent did not receive {id}"
        );
        if boot == "restored" {
            let (p, m) = PAIRS[i];
            for (key, value) in [
                ("resume_tier_ceiling", "plan"),
                ("think_level", "max"),
                ("think_level_version", "2"),
                ("memory_mode", "off"),
            ] {
                assert_eq!(
                    child.3.get(key).map(String::as_str),
                    Some(value),
                    "{id} {key}"
                );
            }
            assert!(
                matches!(&child.1,Some(ModelOverride::Qualified{provider,model}) if provider==p && model==m)
            );
        }
    }
    true
}
