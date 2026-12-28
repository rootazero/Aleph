//! Personal workflows use the same claims and settlement as team workflows.
use super::{
    run::{RunSpec, RunTarget},
    scheduler::TaskScheduler,
    ClaimedTask,
};
use crate::routing::session_key::SessionKey;
use crate::{
    error::{AlephError, Result},
    scope::authority::{FireAuthority, FireSubject, Granted},
    teams::dispatcher::{MemberRunOutcome, MemberRunStatus},
};
use serde_json::json;
use std::time::Duration;
use tokio_util::sync::CancellationToken;

fn unavailable() -> AlephError {
    AlephError::invalid_input("Personal workflow parent or authorization unavailable")
}

enum LaunchError {
    BeforeDispatch(AlephError),
    Unconfirmed,
}

impl From<AlephError> for LaunchError {
    fn from(error: AlephError) -> Self {
        Self::BeforeDispatch(error)
    }
}

impl TaskScheduler {
    pub(crate) async fn personal_authority(&self, spec: &RunSpec) -> Result<Granted> {
        let RunTarget::Personal { parent_agent } = &spec.target else {
            return Err(unavailable());
        };
        let key = SessionKey::from_key_string(&spec.origin.session).ok_or_else(unavailable)?;
        if key.agent_id() != parent_agent || key.to_key_string() != spec.origin.session {
            return Err(unavailable());
        }
        self.origin_authority(spec, &key).await
    }

    pub(crate) async fn origin_authority(
        &self,
        spec: &RunSpec,
        key: &SessionKey,
    ) -> Result<Granted> {
        let row = self
            .context
            .session_store()
            .get_metadata(key)
            .await
            .map_err(|_| unavailable())?
            .ok_or_else(unavailable)?;
        let access = &spec.snapshot["access"];
        if !crate::workflow::launch::origin_matches_session(spec, &row) {
            return Err(unavailable());
        }
        let subject = FireSubject {
            owner: row.owner_user_id.as_deref(),
            scope: row.scope_id.as_deref(),
            author: Some(&spec.origin.user),
            carried_role: access["role"].as_str(),
        };
        let mut grant = match crate::scope::authority::resolve(&subject) {
            FireAuthority::Granted(g) if access["legacy"] == false && g.role_ceiling.is_none() => g,
            FireAuthority::Legacy if access["legacy"] == true => Granted::legacy(&subject),
            _ => return Err(unavailable()),
        };
        if grant.scope.is_none() && spec.origin.project.is_none() {
            grant.scope = Some(crate::scope::ScopeAttribution::personal(&spec.origin.user));
        }
        Ok(grant)
    }

    async fn launch_personal(
        &self,
        claim: &ClaimedTask,
        spec: &RunSpec,
        dispatch_id: &str,
        cancel: &CancellationToken,
    ) -> std::result::Result<(), LaunchError> {
        let key = SessionKey::from_key_string(&spec.origin.session).ok_or_else(unavailable)?;
        let agent = self
            .context
            .agent_registry()
            .get(key.agent_id())
            .await
            .ok_or_else(unavailable)?;
        let grant = self.personal_authority(spec).await?;
        let mut policy = std::collections::HashMap::new();
        let access = &spec.snapshot["access"];
        for (key, name) in [
            ("role", "caller_role"),
            (
                "permissions",
                crate::gateway::execution_engine::CHANNEL_TOOL_PERMISSIONS_KEY,
            ),
        ] {
            if let Some(value) = access[key].as_str() {
                policy.insert(name.to_string(), value.to_string());
            }
        }
        grant.stamp(&mut policy);
        let ws = &spec.snapshot["workspace"];
        for (name, key) in [
            ("directory", crate::projects::DIRECTORY_KEY),
            (
                "allowed_tools",
                crate::gateway::execution_engine::slash_skill_scope::SLASH_SKILL_ALLOWED_TOOLS_KEY,
            ),
        ] {
            if let Some(value) = ws[name].as_str() {
                policy.insert(key.to_owned(), value.to_owned());
            }
        }
        crate::gateway::execution_engine::TaskMode {
            declared: super::task_execution_mode(&claim.metadata)?,
            inherited: None,
        }
        .stamp(&mut policy);
        let workspace = if let Some(path) = ws["path"].as_str() {
            let evidence =
                serde_json::from_value(ws["evidence"].clone()).map_err(|_| unavailable())?;
            Some(crate::sandbox::context::ExecWorkspace::restore_directory(
                path.into(),
                Some(&evidence),
            ))
        } else {
            None
        };
        let step = claim.metadata[crate::workflow::WORKFLOW_STEP_KEY]
            .as_str()
            .ok_or_else(unavailable)?;
        let role = if spec.kind == super::run::RunKind::Swarm {
            claim.owner.as_deref().ok_or_else(unavailable)?
        } else {
            step
        };
        let pin = &spec.snapshot["roles"][role];
        let handoff =
            crate::teams::dispatcher::handoff::personal_handoff(&self.coord_store, claim).await;
        let mut input = json!({
            "agent_type":pin["id"], "task":handoff, "context":"isolated",
            "timeout_secs":super::timeout::effective_timeout_secs(&claim.metadata,self.config.task_timeout_secs)
        });
        if let Some(model) = claim.metadata[crate::workflow::WORKFLOW_MODEL_KEY].as_str() {
            input["model"] = json!(model);
        }
        let mut request = crate::gateway::execution_engine::continuation_request(
            &key, handoff, policy, workspace, None,
        );
        request
            .metadata
            .insert("workflow_role_pin".into(), pin.to_string());
        if cancel.is_cancelled()
            || !self
                .coord_store
                .get_task(&claim.id)
                .await?
                .is_some_and(|t| {
                    t.claim_id.as_ref() == Some(claim.claim_id())
                        && t.status == super::CoordTaskStatus::InProgress
                })
        {
            return Err(unavailable().into());
        }
        let prior = self
            .coord_store
            .interrupted_dispatch(claim)
            .await
            .map_err(|_| LaunchError::Unconfirmed)?;
        let recovering = prior.is_some();
        let launch = self.context.execution_adapter().launch_loop_batch_item(
            request,
            agent,
            dispatch_id,
            input,
            cancel.clone(),
        );
        let result = crate::agents::background_persistence::with_interrupted_dispatch(
            dispatch_id,
            prior,
            launch,
        )
        .await;
        if let Err(crate::gateway::execution_engine::ExecutionError::InterruptedChildIntent(
            error,
        )) = &result
        {
            if recovering {
                tracing::warn!(%dispatch_id, %error, "Interrupted child intent rejected before launch");
                if let Err(error) = self.coord_store.refuse_personal_dispatch(claim).await {
                    tracing::error!(%dispatch_id, %error, "Could not record interrupted child refusal");
                }
                return Err(LaunchError::Unconfirmed);
            }
        }
        result.map_err(|error| match error {
            crate::gateway::execution_engine::ExecutionError::DeliveryUnconfirmed
            | crate::gateway::execution_engine::ExecutionError::Timeout => LaunchError::Unconfirmed,
            _ if recovering => LaunchError::Unconfirmed,
            other => LaunchError::BeforeDispatch(AlephError::other(other.to_string())),
        })
    }

    pub(super) async fn execute_personal(
        &self,
        claim: &ClaimedTask,
        spec: &RunSpec,
        timeout: u64,
        cancel: &CancellationToken,
    ) -> std::result::Result<MemberRunOutcome, &'static str> {
        use crate::agents::background_tracker::{CompletedOutcome, WaitOutcome};
        let id = claim.claim_id().as_str();
        let scope = Some(spec.origin.session.as_str());
        let tracker = self.context.subagents().tracker();
        let fail = |status, reason: String| {
            Ok(MemberRunOutcome {
                status,
                reply: None,
                error: Some(reason),
            })
        };
        match self.launch_personal(claim, spec, id, cancel).await {
            Err(LaunchError::BeforeDispatch(error)) => {
                return fail(
                    if cancel.is_cancelled() {
                        MemberRunStatus::Cancelled
                    } else {
                        MemberRunStatus::Failed
                    },
                    error.to_string(),
                )
            }
            Err(LaunchError::Unconfirmed) => return Err("launch delivery unconfirmed"),
            Ok(()) => {}
        }
        // Keep the original timeout while checking the author during long child turns.
        let revoked = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                if self.personal_authority(spec).await.is_err() {
                    break;
                }
            }
        };
        let wait = tokio::select! {
            _ = revoked => {
                cancel.cancel();
                tracker.cancel_in_scope(id, scope);
                return Err("personal run authority revoked");
            }
            result = tracker.wait(id, scope, Duration::from_secs(timeout)) => Some(result),
            _ = cancel.cancelled() => None,
        };
        let stop = match wait {
            None => Some("cancellation unconfirmed"),
            Some(WaitOutcome::TimedOut { .. }) => Some("timeout, cancellation unconfirmed"),
            _ => None,
        };
        if stop.is_some() {
            cancel.cancel();
            tracker.cancel_in_scope(id, scope);
            // A cancellation request alone does not prove the child stopped.
            tracker.wait(id, scope, Duration::from_secs(30)).await;
        }
        if self.personal_authority(spec).await.is_err() {
            return Err("personal run authority revoked");
        }
        let terminal = tracker
            .store()
            .lookup(id, scope)
            .map(|run| crate::agents::background_persistence::settled_label(&run.record));
        match (
            terminal,
            tracker.result_snapshot(id, scope).map(|r| r.outcome),
        ) {
            (Some("completed"), Some(CompletedOutcome::Ok { final_text, .. })) => {
                Ok(MemberRunOutcome {
                    status: MemberRunStatus::Completed,
                    reply: Some(final_text),
                    error: None,
                })
            }
            (Some("cancelled"), _) => fail(MemberRunStatus::Cancelled, "Child cancelled".into()),
            (Some("timed_out"), _) => fail(MemberRunStatus::Timeout, "Child timed out".into()),
            (Some("failed"), Some(CompletedOutcome::Err(error))) => {
                fail(MemberRunStatus::Failed, error)
            }
            _ => Err(stop.unwrap_or("child outcome unconfirmed")),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        agents::{background_tracker::BackgroundAgentTracker, subagent_tool::SubagentTool},
        gateway::{
            agent_instance::{AgentInstance, AgentInstanceConfig},
            context::GatewayContext,
            execution_engine::{ExecutionError, RunRequest},
            session_store::sqlite_backend::{SqliteSessionStore, SqliteSessionStoreConfig},
            ExecutionAdapter,
        },
        providers::{
            adapter::{ProviderResponse, RequestPayload},
            AiProvider,
        },
        session::{
            events::SessionEvent,
            in_process::InProcessActorSessionService,
            store::{migrate_add_session_events, SqliteEventStore},
            SessionService,
        },
        tasks::coordination::{
            launch::parse_run_command, store::SqliteCoordTaskStore, CoordTaskStatus, CoordTaskStore,
        },
        workflow::{
            launch::{tests::parent, LaunchDecision, LaunchService, PARENT},
            WorkflowDef, WorkflowManifest,
        },
    };
    use rusqlite::Connection;
    use std::{
        future::Future,
        pin::Pin,
        sync::{
            atomic::{AtomicUsize, Ordering},
            Arc,
        },
    };
    use tokio::sync::{Barrier, Semaphore};
    struct Model {
        entered: Barrier,
        release: Semaphore,
        active: AtomicUsize,
    }
    impl AiProvider for Model {
        fn process<'a>(
            &'a self,
            _: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
            Box::pin(async move {
                self.active.fetch_add(1, Ordering::SeqCst);
                self.entered.wait().await;
                self.release.acquire().await.unwrap().forget();
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(ProviderResponse::text_only("child summary".into()))
            })
        }
        fn name(&self) -> &str {
            "local"
        }
        fn color(&self) -> &str {
            "blue"
        }
    }
    use crate::tasks::coordination::{CoordTaskUpdate, TaskMetadataUpdate};
    use crate::teams::artifacts::{ArtifactStore, NewArtifact, SqliteArtifactStore, TaskArtifact};
    struct CountedArtifacts {
        calls: AtomicUsize,
        store: SqliteArtifactStore,
    }
    #[async_trait::async_trait]
    impl ArtifactStore for CountedArtifacts {
        async fn create_artifact(&self, input: NewArtifact) -> Result<TaskArtifact> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.store.create_artifact(input).await
        }
        async fn get_artifact(&self, id: &str) -> Result<Option<TaskArtifact>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.store.get_artifact(id).await
        }
        async fn get_artifacts_for_task(&self, id: &str) -> Result<Vec<TaskArtifact>> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.store.get_artifacts_for_task(id).await
        }
        async fn delete_artifacts_for_tasks(&self, ids: &[String]) -> Result<usize> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.store.delete_artifacts_for_tasks(ids).await
        }
    }
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Case {
        Team,
        Diamond,
        IntentFailure,
        Restart,
        LiveRestart,
        Handoff,
        Unconfirmed,
        Timeout,
        Cancel,
    }
    struct Local {
        tool: SubagentTool,
        case: Case,
        tracker: Arc<BackgroundAgentTracker>,
        calls: std::sync::Mutex<Vec<(String, String, CancellationToken)>>,
    }
    #[async_trait::async_trait]
    impl ExecutionAdapter for Local {
        async fn execute(
            &self,
            request: RunRequest,
            agent: Arc<AgentInstance>,
            _: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
        ) -> std::result::Result<(), ExecutionError> {
            assert!(self.case == Case::Team);
            let sessions = agent.session_store();
            sessions.get_or_create(&request.session_key).await.unwrap();
            sessions
                .append_message(
                    &request.session_key,
                    crate::gateway::session_store::types::MessageRecord {
                        id: request.run_id.clone(),
                        role: "assistant".into(),
                        content: "child summary".into(),
                        timestamp: 1,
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
        async fn cancel(&self, _: &str) -> std::result::Result<(), ExecutionError> {
            panic!("unexpected team cancel")
        }
        async fn get_status(&self, _: &str) -> Option<crate::gateway::execution_engine::RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
        async fn launch_loop_batch_item(
            &self,
            request: RunRequest,
            _: Arc<AgentInstance>,
            id: &str,
            input: serde_json::Value,
            cancel: CancellationToken,
        ) -> std::result::Result<(), ExecutionError> {
            assert!(matches!(
                request.workspace_override,
                Some(crate::sandbox::context::ExecWorkspace::UnverifiedDirectory(
                    _
                ))
            ));
            let pin = serde_json::from_str(&request.metadata["workflow_role_pin"]).unwrap();
            if !matches!(self.case, Case::Diamond | Case::IntentFailure) {
                let task = input["task"].as_str().unwrap().to_owned();
                self.calls
                    .lock()
                    .unwrap()
                    .push((id.into(), task.clone(), cancel.clone()));
                let root_session = request.session_key.to_key_string();
                self.tracker
                    .store()
                    .record_intent(id, &root_session, &task, "coder", None, true)
                    .unwrap();
                if matches!(self.case, Case::Unconfirmed | Case::Handoff) {
                    return Err(ExecutionError::DeliveryUnconfirmed);
                }
                self.tracker.register_with_meta(
                    id.into(),
                    cancel.child_token(),
                    task,
                    crate::agents::background_tracker::SpawnMeta {
                        root_session,
                        ..Default::default()
                    },
                );
                if self.case == Case::Cancel {
                    cancel.cancel();
                }
                return Ok(());
            }
            self.tool
                .launch_local_test_child(id, &input, &pin, &cancel)
                .await
                .map_err(ExecutionError::from)
        }
    }
    #[derive(Default)]
    struct RestoredProvider(std::sync::Mutex<Vec<Option<String>>>);
    impl AiProvider for RestoredProvider {
        fn process<'a>(
            &'a self,
            request: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
            self.0.lock().unwrap().push(request.model.clone());
            Box::pin(async {
                Ok(ProviderResponse::text_only(
                    r#"{"source_ids":[218]}"#.into(),
                ))
            })
        }
        fn name(&self) -> &str {
            "saved"
        }
        fn color(&self) -> &str {
            "blue"
        }
    }

    #[tokio::test]
    async fn personal_first_candidate_write_failure_preserves_original_route() {
        // The spawned child reads the process catalog, so publish it only in an isolated process.
        const CASE: &str = "ALEPH_TEST_FAILED_CANDIDATE";
        if std::env::var_os(CASE).is_none() {
            let dir = tempfile::tempdir().unwrap();
            assert!(std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", "tasks::coordination::personal::tests::personal_first_candidate_write_failure_preserves_original_route", "--nocapture"])
                .env(CASE, "1").env("ALEPH_HOME", dir.path()).status().unwrap().success());
            return;
        }
        use crate::providers::session_model_handle::{
            publish_selectable_models, SelectableModelsSnapshot,
        };
        let mut config = crate::Config::default();
        config.providers.insert(
            "saved".into(),
            crate::ProviderConfig::test_config("original"),
        );
        let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
        publish_selectable_models(SelectableModelsSnapshot::from_config(
            &config,
            names.clone(),
            &names,
            |_| true,
        ));
        tokio::time::timeout(Duration::from_secs(15), run_workflow(Case::IntentFailure))
            .await
            .unwrap();
    }

    #[tokio::test]
    #[serial_test::serial(subagent_concurrency_cap)]
    async fn personal_diamond_uses_real_children() {
        tokio::time::timeout(Duration::from_secs(20), run_workflow(Case::Diamond))
            .await
            .expect("personal workflow did not settle");
    }
    #[tokio::test]
    async fn personal_serial_handoff_includes_result_schema_and_acceptance() {
        run_workflow(Case::Handoff).await;
    }
    #[tokio::test]
    async fn personal_unconfirmed_delivery_cannot_retry() {
        run_workflow(Case::Unconfirmed).await;
    }
    #[tokio::test]
    async fn personal_timeout_without_terminal_cannot_retry() {
        run_workflow(Case::Timeout).await;
    }
    #[tokio::test]
    async fn personal_cancel_without_terminal_cannot_retry() {
        run_workflow(Case::Cancel).await;
    }
    #[tokio::test]
    async fn personal_restart_recovers_exact_supervised_output() {
        run_workflow(Case::Restart).await;
    }
    #[tokio::test]
    async fn task10_round1_live_restart_cancel_waits_for_exit() {
        run_workflow(Case::LiveRestart).await;
    }
    async fn run_workflow(case: Case) {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let db = Arc::new(SqliteCoordTaskStore::new(
            Connection::open(dir.join("tasks.db")).unwrap(),
        ));
        db.migrate().await.unwrap();
        let sessions = Arc::new(
            SqliteSessionStore::new(SqliteSessionStoreConfig {
                db_path: dir.join("sessions.db"),
                ..Default::default()
            })
            .unwrap(),
        );
        let agents = Arc::new(crate::gateway::AgentRegistry::new());
        let source = format!(
            "{}只引用已核实的证据，禁止对外发布。",
            "请核对原始资料。".repeat(200)
        );
        let command_text = format!("/workflow run report --input {source}");
        let text = if case == Case::Handoff {
            command_text.as_str()
        } else {
            "/workflow run report"
        };
        // Subagent permits are shared across all tools with the same parent session.
        let key = SessionKey::peer("main", uuid::Uuid::new_v4().to_string());
        let (turn, mut origin) =
            crate::workflow::launch::tests::parent_in_session(text, true, key.clone());
        sessions.get_or_create(&key).await.unwrap();
        origin.sessions = Some(sessions.clone());
        crate::workflow::launch::tests::read_only_workspace(&mut origin, dir);
        let conn = Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let history = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let capability = Arc::new(crate::gateway::subagents::SubagentsCapability::default());
        let tracker: &Arc<BackgroundAgentTracker> = capability.tracker();
        tracker.store().enable_for_test(dir.join("children"));
        let model = Arc::new(Model {
            entered: Barrier::new(4),
            release: Semaphore::new(0),
            active: AtomicUsize::new(0),
        });
        let saved = Arc::new(RestoredProvider::default());
        let tool = SubagentTool::new(
            model.clone(),
            crate::harness::chain_context::ChainContext::new(),
            Arc::new(crate::agents::AgentRegistry::with_builtins()),
            tracker.clone(),
            history.clone(),
            Arc::new(crate::agents::subagent_spawner::tests::AlwaysOkTools),
        )
        .with_parent_session_id(key.to_key_string())
        .with_parent_agent_id("main");
        let tool = if case == Case::IntentFailure {
            tool.with_provider_overrides(
                [("saved".into(), saved.clone() as Arc<dyn AiProvider>)].into(),
            )
        } else {
            tool
        };
        let adapter = Arc::new(Local {
            tool,
            case,
            tracker: tracker.clone(),
            calls: Default::default(),
        });
        let artifacts = Arc::new(CountedArtifacts {
            calls: AtomicUsize::new(0),
            store: SqliteArtifactStore::new_in_memory().await,
        });
        let context = GatewayContext::new(
            sessions.clone(),
            agents.clone(),
            adapter.clone(),
            Arc::new(crate::gateway::inter_agent_policy::AgentToAgentPolicy::permissive()),
        )
        .with_subagents(capability.clone());
        let scheduler = Arc::new(TaskScheduler::new(
            db.clone(),
            None,
            Some(artifacts.clone()),
            None,
            context,
            Arc::new(crate::projects::ProjectStore::new(
                Connection::open_in_memory().unwrap(),
            )),
            Default::default(),
            Default::default(),
        ));
        let def: WorkflowDef =
            serde_json::from_value(json!({"name":"report","binding":"roles","steps":[
                {"id":"a","agent":"coder","prompt":"first"},
                {"id":"b","agent":"coder","prompt":"second"},
                {"id":"c","agent":"coder","prompt":"third"},
                {"id":"all","agent":"","prompt":"","kind":"collect","collect_from":["a","b","c"]}
            ]}))
            .unwrap();
        let mut def = def;
        if case != Case::Diamond {
            def.steps.truncate(2);
            def.steps[1].depends_on = vec!["a".into()];
            def.steps[1].timeout_seconds = Some(1);
        }
        if case == Case::Handoff {
            def.steps[1].prompt = "汇总指令：{input}".into();
        }
        let manifest = WorkflowManifest::from_def(&def);
        let service = LaunchService::new(db.as_ref(), None, &manifest, &def).unregistered();
        let command = parse_run_command(text).unwrap().unwrap();
        let result = crate::tools::turn_context::TURN_CONTEXT
            .scope(turn, PARENT.scope(Some(origin), service.launch(command)))
            .await
            .unwrap();
        let LaunchDecision::Started(receipt) = result else {
            panic!("expected immediate launch")
        };
        assert_eq!(receipt.task_ids.len(), def.steps.len());
        let spec = db.task_run(&receipt.task_ids[0]).await.unwrap().unwrap();
        scheduler.personal_authority(&spec).await.unwrap();
        use crate::tools::AlephTool;
        let tool = crate::builtin_tools::workflow_tool::WorkflowTool::new(db.clone(), None);
        let control = |action: &str| {
            serde_json::from_value(json!({"action":action,"name":"report","run_id":receipt.run_id}))
                .unwrap()
        };
        for (actor, action, allowed) in [
            (&*spec.origin.user, "status", true),
            ("different-user", "cancel", false),
        ] {
            let (turn, _) =
                crate::workflow::launch::tests::parent_in_session(text, true, key.clone());
            let result = crate::scope::with_scope(
                Some(crate::scope::ScopeAttribution::personal(actor)),
                crate::tools::turn_context::TURN_CONTEXT.scope(turn, tool.call(control(action))),
            )
            .await;
            assert_eq!(result.is_ok(), allowed, "{action}: {:?}", result.err());
        }
        let mut stale = spec.clone();
        stale.origin.session = SessionKey::main("missing").to_key_string();
        assert!(scheduler.personal_authority(&stale).await.is_err());
        assert!(db
            .load_workflow_settlement_run(&receipt.run_id)
            .await
            .unwrap()
            .unwrap()
            .tasks
            .iter()
            .all(|task| task.team_id.is_none()));
        agents
            .register(
                AgentInstance::new(
                    AgentInstanceConfig {
                        agent_id: "main".into(),
                        workspace: dir.join("workspace"),
                        agent_dir: dir.join("main"),
                        ..Default::default()
                    },
                    sessions,
                )
                .unwrap(),
            )
            .await;
        if case != Case::Diamond {
            let id = &receipt.task_ids[1];
            let contract = json!({
                crate::workflow::WORKFLOW_SCHEMA_KEY:{"type":"object","required":["source_ids"]},
                "acceptance_criteria":["quote the evidence"]
            });
            db.update_task(
                id,
                CoordTaskUpdate {
                    metadata: Some(TaskMetadataUpdate(contract)),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            db.update_task(
                &receipt.task_ids[0],
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Completed),
                    result: Some("upstream finding".into()),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            if case == Case::IntentFailure {
                use crate::agents::background_persistence::ChildBinding;
                use crate::tasks::coordination::{ScheduledClaim, TaskControl};
                let row = db.get_task(id).await.unwrap().unwrap();
                let first = db
                    .claim_scheduled_task(&row, ScheduledClaim::Run)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(db.begin_dispatch(&first).await.unwrap());
                let first_id = first.claim_id().as_str();
                let store = tracker.store();
                store
                    .record_intent(first_id, &spec.origin.session, "work", "coder", None, true)
                    .unwrap();
                store
                    .bind_child(
                        first_id,
                        &spec.origin.session,
                        ChildBinding {
                            provider: "saved".into(),
                            model: Some("original".into()),
                            parent_run_id: None,
                            session_mode: None,
                            effort: None,
                            timeout_secs: 5,
                            role: serde_json::from_value(spec.snapshot["roles"]["b"].clone())
                                .unwrap(),
                        },
                    )
                    .unwrap();
                let root = dir.join("children");
                store.init_and_reconcile(root.clone());
                scheduler.dispatch_once().await;
                assert_eq!(
                    db.get_task(id).await.unwrap().unwrap().status,
                    CoordTaskStatus::Paused
                );
                let backup = dir.join("offline");
                std::fs::rename(&root, &backup).unwrap();
                std::fs::write(&root, b"no child directory").unwrap();
                for attempt in 2..=3 {
                    db.control_task(id, TaskControl::Resume).await.unwrap();
                    scheduler.dispatch_once().await;
                    while !scheduler.running.lock().await.is_empty() {
                        tokio::task::yield_now().await;
                    }
                    assert_eq!(db.list_task_runs(id).await.unwrap().len(), attempt);
                    let row = db.get_task(id).await.unwrap().unwrap();
                    if attempt == 2 {
                        assert_eq!(row.status, CoordTaskStatus::Paused);
                        assert!(saved.0.lock().unwrap().is_empty());
                        std::fs::remove_file(&root).unwrap();
                        std::fs::rename(&backup, &root).unwrap();
                        store.init_and_reconcile(root.clone());
                    } else {
                        assert_eq!(row.status, CoordTaskStatus::Completed, "{:?}", row.result);
                    }
                }
                assert_eq!(*saved.0.lock().unwrap(), vec![Some("original".into())]);
                assert_eq!(model.active.load(Ordering::SeqCst), 0);
                return;
            }
            if matches!(case, Case::Restart | Case::LiveRestart) {
                let selected = db.get_task(id).await.unwrap().unwrap();
                let claim = db
                    .claim_scheduled_task(
                        &selected,
                        crate::tasks::coordination::ScheduledClaim::Run,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert!(db.begin_dispatch(&claim).await.unwrap());
                let generation = aleph_protocol::subagents_provider::GenerationId {
                    core_instance: uuid::Uuid::new_v4(),
                    sequence: 1,
                };
                let dispatch = claim.claim_id().as_str();
                let output = r#"{"source_ids":[218]}"#;
                tracker
                    .store()
                    .record_intent(
                        dispatch,
                        &spec.origin.session,
                        "work",
                        "coder",
                        Some(generation),
                        true,
                    )
                    .unwrap();
                if case == Case::LiveRestart {
                    let token = CancellationToken::new();
                    tracker.register_with_meta(
                        dispatch.into(),
                        token.clone(),
                        "work".into(),
                        crate::agents::background_tracker::SpawnMeta {
                            root_session: spec.origin.session.clone(),
                            ..Default::default()
                        },
                    );
                    let (release, exit) = tokio::sync::oneshot::channel();
                    let worker = tracker.clone();
                    let stop = token.clone();
                    let active = dispatch.to_owned();
                    let child = tokio::spawn(async move {
                        stop.cancelled().await;
                        exit.await.unwrap();
                        worker
                            .store()
                            .record_terminal(
                                &active,
                                Some(generation),
                                "cancelled",
                                "cancelled",
                                true,
                            )
                            .unwrap();
                        worker.mark_completed(
                            &active,
                            crate::agents::background_tracker::CompletedOutcome::Err(
                                "cancelled".into(),
                            ),
                        );
                    });
                    let context = scheduler.context.clone();
                    drop(scheduler);
                    drop(db);
                    let reopened = Arc::new(SqliteCoordTaskStore::new(
                        Connection::open(dir.join("tasks.db")).unwrap(),
                    ));
                    reopened.migrate().await.unwrap();
                    let (mut scheduler, _) = crate::teams::dispatcher::lifecycle_tests::dispatcher(
                        dir,
                        reopened.clone(),
                    )
                    .await;
                    Arc::get_mut(&mut scheduler).unwrap().context = context;
                    let capacity = scheduler.semaphore.available_permits();
                    scheduler.dispatch_once().await;
                    assert_eq!(scheduler.semaphore.available_permits() + 1, capacity);
                    assert_eq!(
                        &scheduler.running.lock().await.get(id).unwrap().1,
                        claim.claim_id()
                    );
                    assert!(adapter.calls.lock().unwrap().is_empty());
                    reopened
                        .update_task(
                            id,
                            CoordTaskUpdate {
                                status: Some(CoordTaskStatus::Cancelled),
                                ..Default::default()
                            },
                        )
                        .await
                        .unwrap();
                    scheduler.dispatch_once().await;
                    tokio::time::timeout(Duration::from_secs(3), token.cancelled())
                        .await
                        .unwrap();
                    assert!(scheduler.running.lock().await.contains_key(id));
                    let drain = scheduler.drain(false);
                    tokio::pin!(drain);
                    assert!(tokio::time::timeout(Duration::from_millis(25), &mut drain)
                        .await
                        .is_err());
                    release.send(()).unwrap();
                    tokio::time::timeout(Duration::from_secs(3), drain)
                        .await
                        .unwrap()
                        .unwrap();
                    child.await.unwrap();
                    assert!(tracker
                        .running_meta(dispatch, Some(&spec.origin.session))
                        .is_none());
                    assert!(scheduler.running.lock().await.is_empty());
                    assert_eq!(scheduler.semaphore.available_permits(), capacity);
                    assert_eq!(
                        reopened.get_task(id).await.unwrap().unwrap().status,
                        CoordTaskStatus::Cancelled
                    );
                    return;
                }
                tracker
                    .store()
                    .record_activity(dispatch, "intermediate text is not output");
                tracker
                    .store()
                    .record_terminal(dispatch, Some(generation), "completed", output, true)
                    .unwrap();
                drop(scheduler);
                drop(db);
                let reopened = Arc::new(SqliteCoordTaskStore::new(
                    Connection::open(dir.join("tasks.db")).unwrap(),
                ));
                reopened.migrate().await.unwrap();
                let (scheduler, _) =
                    crate::teams::dispatcher::lifecycle_tests::dispatcher(dir, reopened.clone())
                        .await;
                scheduler
                    .context
                    .subagents()
                    .tracker()
                    .store()
                    .init_and_reconcile(dir.join("children"));
                scheduler.dispatch_once().await;
                let accepted = reopened.get_task(id).await.unwrap().unwrap();
                assert_eq!(
                    accepted.status,
                    CoordTaskStatus::Completed,
                    "{:?}",
                    accepted.result
                );
                assert_eq!(accepted.result.as_deref(), Some(output));
                assert_eq!(reopened.list_task_runs(id).await.unwrap().len(), 1);
                return;
            }
            scheduler.dispatch_once().await;
            tokio::time::timeout(Duration::from_secs(40), async {
                while !scheduler.running.lock().await.is_empty() {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            let (dispatch, input, token) = adapter.calls.lock().unwrap()[0].clone();
            if case == Case::Handoff {
                let instruction = format!("汇总指令：{source}");
                assert!(instruction.len() > 4096);
                assert_eq!(input.matches(&instruction).count(), 1);
                assert_eq!(input.matches("汇总指令：").count(), 1);
                for expected in ["upstream finding", "source_ids", "quote the evidence"] {
                    assert!(input.contains(expected), "{input}");
                }
            } else {
                let row = db.get_task(id).await.unwrap().unwrap();
                assert_eq!(row.status, CoordTaskStatus::Paused, "{:?}", row.result);
                assert!(row.result.unwrap().contains(&dispatch));
                if case != Case::Unconfirmed {
                    assert!(token.is_cancelled());
                    assert!(tracker
                        .running_runs_of_session(&spec.origin.session)
                        .contains(&dispatch));
                    // Only the child can confirm termination, even after the scheduler has paused.
                    tracker
                        .store()
                        .record_terminal(&dispatch, None, "cancelled", "cancelled", true)
                        .unwrap();
                    tracker.mark_completed(
                        &dispatch,
                        crate::agents::background_tracker::CompletedOutcome::Err(
                            "cancelled".into(),
                        ),
                    );
                }
                scheduler.dispatch_once().await;
                assert_eq!(adapter.calls.lock().unwrap().len(), 1);
                let runs = db.list_task_runs(id).await.unwrap();
                assert_eq!(runs.len(), 1);
                assert!(runs[0].error.as_deref().unwrap().contains(&dispatch));
            }
            assert_eq!(artifacts.calls.load(Ordering::SeqCst), 0);
            return;
        }
        scheduler.dispatch_once().await;
        if tokio::time::timeout(Duration::from_secs(5), model.entered.wait())
            .await
            .is_err()
        {
            let rows = db
                .load_workflow_settlement_run(&receipt.run_id)
                .await
                .unwrap()
                .unwrap()
                .tasks;
            panic!(
                "children did not enter: active={} {:?}",
                model.active.load(Ordering::SeqCst),
                rows.iter()
                    .map(|t| (&t.status, &t.result))
                    .collect::<Vec<_>>()
            );
        }
        let active = model.active.load(Ordering::SeqCst);
        let new_teams = usize::from(scheduler.team_store.is_some());
        let permanent_members = agents.list().await.len() - 1;
        assert_eq!((active, new_teams, permanent_members), (3, 0, 0));
        let collect = &receipt.task_ids[3];
        model.release.add_permits(2);
        loop {
            let tasks = db
                .load_workflow_settlement_run(&receipt.run_id)
                .await
                .unwrap()
                .unwrap()
                .tasks;
            if tasks
                .iter()
                .filter(|t| t.status == CoordTaskStatus::Completed)
                .count()
                == 2
            {
                break;
            }
            tokio::task::yield_now().await;
        }
        scheduler.dispatch_once().await;
        assert_eq!(
            db.get_task(collect).await.unwrap().unwrap().status,
            CoordTaskStatus::Blocked
        );
        model.release.add_permits(1);
        loop {
            scheduler.dispatch_once().await;
            let row = db.get_task(collect).await.unwrap().unwrap();
            if row.status.is_terminal() {
                assert_eq!(row.status, CoordTaskStatus::Completed, "{:?}", row.result);
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(artifacts.calls.load(Ordering::SeqCst), 0);
        let events = history.get_events(&key, None, None).await.unwrap();
        let mut children = std::collections::HashSet::new();
        let mut returned = 0;
        for row in events {
            match row.event {
                SessionEvent::SubagentSpawned { child_id, .. } => {
                    assert!(children.insert(child_id));
                }
                SessionEvent::SubagentReturned { summary, .. } => {
                    assert_eq!(summary, "child summary");
                    returned += 1;
                }
                _ => panic!("unexpected parent transcript"),
            }
        }
        assert_eq!((children.len(), returned), (3, 3));
        for child in children {
            assert_ne!(child, key);
            assert!(!history
                .get_events(&child, None, None)
                .await
                .unwrap()
                .is_empty());
        }
    }
    type Reply = tokio::sync::oneshot::Sender<serde_json::Value>;
    struct Script(tokio::sync::mpsc::UnboundedSender<(serde_json::Value, Reply)>);
    impl AiProvider for Script {
        fn process<'a>(
            &'a self,
            req: RequestPayload<'a>,
        ) -> Pin<Box<dyn Future<Output = Result<ProviderResponse>> + Send + 'a>> {
            Box::pin(async move {
                assert_eq!(req.model.as_deref(), Some("vendor/model"));
                let (send, recv) = tokio::sync::oneshot::channel();
                self.0
                    .send((
                        serde_json::from_str(&req.messages[0].text_content()).unwrap(),
                        send,
                    ))
                    .unwrap();
                let mut response = ProviderResponse::text_only(recv.await.unwrap().to_string());
                response.usage = Some(crate::providers::TokenUsage {
                    input_tokens: 7,
                    output_tokens: 3,
                    ..Default::default()
                });
                Ok(response)
            })
        }
        fn name(&self) -> &str {
            "test"
        }
        fn color(&self) -> &str {
            "blue"
        }
    }

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Scenario {
        Personal,
        Team,
        BeforeModel,
        NoticeRetry,
        RevokedSession,
        DuringModel,
        OldBill,
        CurrentBill,
        BeforeClaim,
        Replay,
        Unreadable,
        Workflow,
        Nested,
        Reverse,
        Restart,
        RestartMissingModel,
    }
    #[tokio::test]
    async fn nested_runs_stay_in_scope_reverse_production() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let def:WorkflowDef=serde_json::from_value(json!({"name":"saved","binding":"roles","steps":[{"id":"one","agent":"coder","prompt":"verify {input}"}]})).unwrap();
        crate::workflow::store::save(&WorkflowManifest::from_def(&def)).unwrap();
        tokio::time::timeout(Duration::from_secs(20), swarm_loop(Scenario::Reverse))
            .await
            .unwrap();
    }
    #[tokio::test]
    async fn budget_pause_survives_restart_scheduler() {
        swarm_loop(Scenario::Restart).await;
    }
    #[tokio::test]
    async fn increasing_budget_never_substitutes_a_missing_swarm_model() {
        swarm_loop(Scenario::RestartMissingModel).await;
    }
    #[tokio::test]
    async fn nested_runs_stay_in_scope_one_slot() {
        swarm_loop(Scenario::Nested).await;
    }

    #[tokio::test]
    async fn swarm_real_runtime_personal_and_team_without_workflow() {
        for scenario in [Scenario::Personal, Scenario::Team] {
            swarm_loop(scenario).await;
        }
    }
    #[tokio::test]
    async fn swarm_real_runtime_feedback_supersedes_in_flight_model() {
        swarm_loop(Scenario::Replay).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_authority_notice_during_model() {
        swarm_loop(Scenario::DuringModel).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_authority_notice_write_failure_retries() {
        swarm_loop(Scenario::NoticeRetry).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_authority_notice_before_model() {
        swarm_loop(Scenario::BeforeModel).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_authority_notice_before_claim() {
        swarm_loop(Scenario::BeforeClaim).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_no_notice_to_reassigned_session() {
        swarm_loop(Scenario::RevokedSession).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_late_bill_failure() {
        swarm_loop(Scenario::OldBill).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_current_bill_failure() {
        swarm_loop(Scenario::CurrentBill).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_no_round_for_unreadable_parent() {
        swarm_loop(Scenario::Unreadable).await;
    }
    #[tokio::test]
    async fn swarm_real_runtime_workflow_runs_with_swarm_stopped() {
        swarm_loop(Scenario::Workflow).await;
    }

    async fn swarm_loop(scenario: Scenario) {
        use crate::{
            tasks::coordination::runtime::{CoordRuntime, Source},
            teams::{
                types::{NewTeam, NewTeamMember},
                SqliteTeamStore, TeamStore,
            },
        };
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        let runtime = CoordRuntime::new(
            Some(dir.to_owned()),
            Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
        );
        let stopped = if scenario == Scenario::Workflow {
            "swarm"
        } else {
            "workflow"
        };
        for name in ["tasks", "teams", "workflow", "swarm"] {
            let source = Source {
                provider: crate::capability::collaboration::ingress(name),
                calls: Default::default(),
                withdrawn: Default::default(),
                retired: Default::default(),
            };
            runtime.mount(name, source.clone()).unwrap();
            if name == stopped && !matches!(scenario, Scenario::Nested | Scenario::Reverse) {
                source.withdrawn.cancel();
                runtime.stop_source(name).await.unwrap();
            }
        }
        let teams = Arc::new(SqliteTeamStore::new(Connection::open_in_memory().unwrap()));
        teams.migrate().await.unwrap();
        let team = teams
            .create_team(NewTeam {
                name: "test".into(),
                description: String::new(),
                leader_id: "main".into(),
            })
            .await
            .unwrap();
        teams
            .add_member(NewTeamMember {
                team_id: team.id.clone(),
                agent_id: "coder".into(),
                role: "research".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let is_team = matches!(
            scenario,
            Scenario::Team
                | Scenario::DuringModel
                | Scenario::BeforeClaim
                | Scenario::BeforeModel
                | Scenario::NoticeRetry
                | Scenario::RevokedSession
        );
        let text = if is_team {
            format!("/swarm research --team {}", team.id)
        } else if matches!(scenario, Scenario::Workflow | Scenario::Nested) {
            "/workflow run report".to_owned()
        } else {
            "/swarm research".to_owned()
        };
        let sessions = Arc::new(
            SqliteSessionStore::new(SqliteSessionStoreConfig {
                db_path: dir.join("sessions.db"),
                ..Default::default()
            })
            .unwrap(),
        );
        let agents = Arc::new(crate::gateway::AgentRegistry::new());
        let (turn, mut origin) = parent(&text, true);
        if scenario == Scenario::Personal {
            crate::workflow::launch::tests::pin_model(&mut origin, "test", "vendor/model");
        }
        let key = turn.session_key.clone();
        sessions.get_or_create(&key).await.unwrap();
        origin.sessions = Some(sessions.clone());
        crate::workflow::launch::tests::read_only_workspace(&mut origin, dir);
        let conn = Connection::open_in_memory().unwrap();
        migrate_add_session_events(&conn).unwrap();
        let history = Arc::new(InProcessActorSessionService::new(Arc::new(
            SqliteEventStore::new(conn),
        )));
        let capability = Arc::new(crate::gateway::subagents::SubagentsCapability::default());
        let tracker: &Arc<BackgroundAgentTracker> = capability.tracker();
        tracker.store().enable_for_test(dir.join("children"));
        let model = Arc::new(Model {
            entered: Barrier::new(1),
            release: Semaphore::new(1),
            active: AtomicUsize::new(0),
        });
        let tool = SubagentTool::new(
            model.clone(),
            crate::harness::chain_context::ChainContext::new(),
            Arc::new(crate::agents::AgentRegistry::with_builtins()),
            tracker.clone(),
            history.clone(),
            Arc::new(crate::agents::subagent_spawner::tests::AlwaysOkTools),
        )
        .with_parent_session_id(key.to_key_string())
        .with_parent_agent_id("main");
        let adapter = Arc::new(Local {
            tool,
            case: if is_team { Case::Team } else { Case::Diamond },
            tracker: tracker.clone(),
            calls: Default::default(),
        });
        let artifacts = Arc::new(CountedArtifacts {
            calls: AtomicUsize::new(0),
            store: SqliteArtifactStore::new_in_memory().await,
        });
        let context = GatewayContext::new(
            sessions.clone(),
            agents.clone(),
            adapter.clone(),
            Arc::new(crate::gateway::inter_agent_policy::AgentToAgentPolicy::permissive()),
        )
        .with_subagents(capability.clone());
        let (tx, mut calls) = tokio::sync::mpsc::unbounded_channel();
        let models = Arc::new(crate::MultiProviderRegistry::new(
            "test".into(),
            Arc::new(Script(tx)),
        ));
        let interrupted = if matches!(scenario, Scenario::Restart | Scenario::RestartMissingModel) {
            let store = crate::tasks::coordination::store::SqliteCoordTaskStore::new(
                Connection::open(dir.join("coord.db")).unwrap(),
            );
            store.migrate().await.unwrap();
            let cmd = parse_run_command(&text).unwrap().unwrap();
            let receipt = crate::tools::turn_context::TURN_CONTEXT
                .scope(
                    turn.clone(),
                    PARENT.scope(
                        Some(origin.clone()),
                        crate::workflow::launch::launch_swarm(&store, None, cmd),
                    ),
                )
                .await
                .unwrap();
            for _ in 1..8 {
                let s = store.next_decision().await.unwrap().unwrap();
                store
                    .decision_failed(&s.run_id, s.version, "no proposal")
                    .await
                    .unwrap();
            }
            let last = store.next_decision().await.unwrap().unwrap();
            assert_eq!(last.budget.rounds_used, 8);
            if scenario == Scenario::Restart {
                assert!(store
                    .bind_decision_model(&last, "test", "vendor/model")
                    .await
                    .unwrap());
            }
            Some(receipt.run_id)
        } else {
            None
        };
        let db = runtime.acquire().await.unwrap();
        let scheduler = Arc::new(
            TaskScheduler::new(
                db.clone(),
                Some(teams.clone()),
                Some(artifacts.clone()),
                None,
                context,
                Arc::new(crate::projects::ProjectStore::new(
                    Connection::open_in_memory().unwrap(),
                )),
                if scenario == Scenario::Nested {
                    crate::tasks::coordination::scheduler::DispatcherConfig {
                        max_concurrent: 1,
                        ..Default::default()
                    }
                } else {
                    Default::default()
                },
                Default::default(),
            )
            .with_swarm_models(models),
        );
        for name in ["main", "coder"] {
            agents
                .register(
                    AgentInstance::new(
                        AgentInstanceConfig {
                            agent_id: name.into(),
                            model: if interrupted.is_some() {
                                "test/changed-default".into()
                            } else {
                                "test/vendor/model".into()
                            },
                            workspace: dir.join("workspace"),
                            agent_dir: dir.join(name),
                            ..Default::default()
                        },
                        sessions.clone(),
                    )
                    .unwrap(),
                )
                .await;
        }
        let command = parse_run_command(&text).unwrap().unwrap();
        if let Some(id) = interrupted {
            runtime.install_dispatcher(&scheduler);
            for _ in 0..3 {
                scheduler.dispatch_once().await;
            }
            let s = runtime
                .swarm_store()
                .await
                .unwrap()
                .as_ref()
                .unwrap()
                .swarm_snapshot(&id)
                .await
                .unwrap();
            assert_eq!((s.state.as_str(), s.budget.rounds_used), ("budget", 8));
            assert!(calls.try_recv().is_err());
            let new_dispatches = db.list_tasks(Default::default()).await.unwrap().len();
            let final_notices = crate::gateway::session_store::SessionStore::get_history(
                sessions.as_ref(),
                &key,
                None,
            )
            .await
            .unwrap()
            .iter()
            .filter(|m| {
                m.metadata
                    .as_ref()
                    .is_some_and(|v| v["notice_kind"] == "summary")
            })
            .count();
            assert_eq!((new_dispatches, final_notices), (0, 0));
            let input = format!("/swarm --control {id} increase 1 0");
            let (control_turn, mut author) = parent(&input, true);
            author.sessions = Some(sessions.clone());
            crate::workflow::launch::tests::read_only_workspace(&mut author, dir);
            let args = parse_run_command(&input)
                .unwrap()
                .unwrap()
                .arguments()
                .unwrap();
            let response = crate::tools::turn_context::TURN_CONTEXT
                .scope(
                    control_turn,
                    PARENT.scope(
                        Some(author),
                        crate::builtin_tools::swarm::launch(db.as_ref(), None, args),
                    ),
                )
                .await
                .unwrap();
            assert_eq!(response["budget"]["rounds"], 9);
            use crate::providers::session_model_handle::{
                with_test_selectable_models, SelectableModelsSnapshot,
            };
            let mut config = crate::Config::default();
            config.providers.insert(
                "test".into(),
                crate::ProviderConfig::test_config("vendor/model"),
            );
            let names: std::collections::BTreeSet<_> = config.providers.keys().cloned().collect();
            let catalog =
                SelectableModelsSnapshot::from_config(&config, names.clone(), &names, |_| true);
            with_test_selectable_models(Some(catalog), scheduler.dispatch_once()).await;
            if scenario == Scenario::RestartMissingModel {
                let state = runtime
                    .swarm_store()
                    .await
                    .unwrap()
                    .as_ref()
                    .unwrap()
                    .swarm_snapshot(&id)
                    .await
                    .unwrap();
                assert_eq!(
                    (state.state.as_str(), state.budget.rounds_used),
                    ("authority", 8)
                );
                assert!(calls.try_recv().is_err());
                runtime.stop().await.unwrap();
                return;
            }
            let (q, send) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(q["budget"]["rounds_used"], 9);
            send.send(json!({})).unwrap();
            runtime.stop().await.unwrap();
            return;
        }
        if scenario == Scenario::Nested {
            let def:WorkflowDef=serde_json::from_value(json!({"name":"report","binding":"roles","steps":[{"id":"a","kind":{"swarm":{"rounds":8,"dispatches":8}},"prompt":"investigate"}]})).unwrap();
            let manifest = WorkflowManifest::from_def(&def);
            let service = LaunchService::new(db.as_ref(), None, &manifest, &def).unregistered();
            let LaunchDecision::Started(receipt) = crate::tools::turn_context::TURN_CONTEXT
                .scope(turn, PARENT.scope(Some(origin), service.launch(command)))
                .await
                .unwrap()
            else {
                panic!()
            };
            runtime.install_dispatcher(&scheduler);
            tokio::time::timeout(Duration::from_secs(15),async {
                loop {
                    scheduler.dispatch_once().await;
                    if let Ok((q,send))=calls.try_recv(){
                        assert_eq!(q["goal"],"investigate");
                        let change=if q["tasks"].as_array().unwrap().is_empty(){json!({"action":"add","step":"one","owner":"coder","task":"research","deliverable":"result"})}else{json!({"action":"summarize","summary":"delivered","evidence":["one"]})};
                        send.send(json!({"id":q["version"].to_string(),"version":q["version"],"reason":"research","changes":[change]})).unwrap();
                    }
                    let t=db.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
                    if t.status==CoordTaskStatus::Completed {assert_eq!(t.result.as_deref(),Some("delivered"));break}
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            }).await.unwrap();
            let conn = Connection::open(dir.join("coord.db")).unwrap();
            let totals: (u32, u32) = conn
                .query_row(
                    "SELECT sum(rounds_used),sum(dispatches_used) FROM coord_swarm",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(totals, (2, 1));
            runtime.stop().await.unwrap();
            return;
        }
        if scenario == Scenario::Workflow {
            let (completion_sender, mut completions) = tokio::sync::mpsc::channel(4);
            assert!(tracker.events.completions.set(completion_sender).is_ok());
            let def:WorkflowDef=serde_json::from_value(json!({"name":"report","binding":"roles","steps":[{"id":"a","agent":"coder","prompt":"first"}]})).unwrap();
            let manifest = WorkflowManifest::from_def(&def);
            let service = LaunchService::new(db.as_ref(), None, &manifest, &def).unregistered();
            let result = crate::tools::turn_context::TURN_CONTEXT
                .scope(turn, PARENT.scope(Some(origin), service.launch(command)))
                .await
                .unwrap();
            let LaunchDecision::Started(receipt) = result else {
                panic!("expected immediate launch")
            };
            runtime.install_dispatcher(&scheduler);
            assert!(!runtime.swarm_available());
            scheduler.dispatch_once().await;
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let task = db.get_task(&receipt.task_ids[0]).await.unwrap().unwrap();
                    if task.status == CoordTaskStatus::Completed {
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap();
            assert!(calls.try_recv().is_err());
            scheduler.dispatch_once().await;
            scheduler.dispatch_once().await;
            let parent_events = history.get_events(&key, None, None).await.unwrap();
            // Both live completions and boot reconciliation feed subagent_announce.
            // A supervised return must never start a second parent turn.
            assert!(matches!(
                completions.try_recv(),
                Err(tokio::sync::mpsc::error::TryRecvError::Empty)
            ));
            let recovered = crate::agents::background_persistence::BackgroundRunStore::default();
            assert!(recovered.reconcile_notices(dir.join("children")).is_empty());
            assert_eq!(
                parent_events
                    .iter()
                    .filter(|e| matches!(e.event, SessionEvent::SubagentReturned { .. }))
                    .count(),
                1
            );
            assert_eq!(
                parent_events.len(),
                2,
                "only the spawn and return belong to the parent"
            );
            assert_eq!(
                db.list_task_runs(&receipt.task_ids[0]).await.unwrap().len(),
                1,
                "no second task attempt"
            );
            let history = sessions.get_history(&key, None).await.unwrap();
            assert_eq!(
                history
                    .iter()
                    .filter(|m| m
                        .metadata
                        .as_ref()
                        .is_some_and(|v| v["notice_kind"] == "summary"
                            && v["run_ref"]["run_id"] == receipt.run_id))
                    .count(),
                1
            );
            runtime.stop().await.unwrap();
            return;
        }
        let receipt = crate::tools::turn_context::TURN_CONTEXT
            .scope(
                turn,
                PARENT.scope(
                    Some(origin),
                    crate::workflow::launch::launch_swarm(
                        db.as_ref(),
                        Some(teams.as_ref()),
                        command,
                    ),
                ),
            )
            .await
            .unwrap();
        if scenario == Scenario::Unreadable {
            sessions.delete_session(&key).await.unwrap();
        }
        runtime.install_dispatcher(&scheduler);
        assert_eq!(runtime.workflow_available(), scenario == Scenario::Reverse);
        let snapshot = || async {
            runtime
                .swarm_store()
                .await
                .unwrap()
                .as_ref()
                .unwrap()
                .swarm_snapshot(&receipt.run_id)
                .await
                .unwrap()
        };
        let wait = |state: &'static str| async move {
            tokio::time::timeout(Duration::from_secs(10), async {
                loop {
                    let s = snapshot().await;
                    if s.state == state {
                        return s;
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
            })
            .await
            .unwrap_or_else(|_| panic!("{scenario:?} did not reach {state}"))
        };
        if scenario == Scenario::Reverse {
            let id = &receipt.run_id;
            scheduler.dispatch_once().await;
            for (n, verb) in ["decline", "approve"].into_iter().enumerate() {
                let (q, send) = calls.recv().await.unwrap();
                assert_eq!(q["tasks"], json!([]));
                send.send(json!({"id":format!("req{n}"),"version":q["version"],"reason":"verify","changes":[{"action":"workflow","step":"saved","name":"saved","input":format!("case{n}")}]})).unwrap();
                wait("approval").await;
                scheduler.dispatch_once().await;
                let input = loop {
                    let messages = crate::gateway::session_store::SessionStore::get_history(
                        sessions.as_ref(),
                        &key,
                        None,
                    )
                    .await
                    .unwrap();
                    if let Some(cmd) = messages
                        .iter()
                        .find(|m| m.content.contains(&format!("case{n}")))
                        .and_then(|m| {
                            m.content.lines().find(|line| {
                                line.starts_with(&format!("/swarm --control {id} {verb} "))
                            })
                        })
                    {
                        break cmd.to_owned();
                    }
                    tokio::time::sleep(Duration::from_millis(10)).await;
                };
                assert!(db.list_tasks(Default::default()).await.unwrap().is_empty());
                let (control_turn, mut author) = parent(&input, true);
                author.sessions = Some(sessions.clone());
                crate::workflow::launch::tests::read_only_workspace(&mut author, dir);
                let args = parse_run_command(&input)
                    .unwrap()
                    .unwrap()
                    .arguments()
                    .unwrap();
                crate::tools::turn_context::TURN_CONTEXT
                    .scope(
                        control_turn,
                        PARENT.scope(
                            Some(author),
                            crate::builtin_tools::swarm::launch(db.as_ref(), None, args),
                        ),
                    )
                    .await
                    .unwrap();
                scheduler.dispatch_once().await;
            }
            let (q, send) = loop {
                scheduler.dispatch_once().await;
                if let Ok(call) = calls.try_recv() {
                    break call;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            };
            assert_eq!(q["tasks"][0]["step"], "saved");
            assert!(q["tasks"][0]["result"]
                .as_str()
                .unwrap()
                .contains("child summary"));
            assert!(
                db.list_tasks(Default::default())
                    .await
                    .unwrap()
                    .iter()
                    .any(|t| t.description == "verify case1"
                        && t.status == CoordTaskStatus::Completed)
            );
            send.send(json!({"id":"summary","version":q["version"],"reason":"verified","changes":[{"action":"summarize","summary":"verified result","evidence":["saved"]}]})).unwrap();
            assert_eq!(wait("completed").await.budget.dispatches_used, 1);
            scheduler.dispatch_once().await;
            loop {
                let messages = crate::gateway::session_store::SessionStore::get_history(
                    sessions.as_ref(),
                    &key,
                    None,
                )
                .await
                .unwrap();
                if messages.iter().any(|m| m.content == "verified result") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            runtime.stop().await.unwrap();
            return;
        }

        let session_db = Connection::open(dir.join("sessions.db")).unwrap();
        let fail_one_bill = || {
            session_db.execute_batch("CREATE TABLE attempts(n INTEGER); CREATE TRIGGER fail_one BEFORE UPDATE OF input_tokens ON sessions WHEN NOT EXISTS(SELECT 1 FROM attempts) BEGIN INSERT INTO attempts VALUES(1); SELECT RAISE(IGNORE); END;").unwrap()
        };
        let check_notice = || async {
            scheduler.dispatch_once().await;
            tokio::time::timeout(Duration::from_secs(5), async {
                while scheduler.semaphore.available_permits() != scheduler.config.max_concurrent {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .unwrap();
            let history = crate::gateway::session_store::SessionStore::get_history(
                sessions.as_ref(),
                &key,
                None,
            )
            .await
            .unwrap();
            if scenario == Scenario::RevokedSession {
                assert!(history.is_empty());
                return;
            }
            let history: Vec<_> = history
                .iter()
                .filter(|m| {
                    m.metadata
                        .as_ref()
                        .is_some_and(|v| v["notice_kind"] == "authority")
                })
                .collect();
            assert_eq!(
                history.len(),
                1,
                "original session must receive exactly one authorization notice"
            );
            assert!(history[0].content.contains("授权"));
            assert_eq!(
                history[0].metadata.as_ref().unwrap()["swarm_run_id"],
                receipt.run_id
            );
            for private in ["coder", "research", &team.id] {
                assert!(!history[0].content.contains(private));
            }
        };
        if matches!(
            scenario,
            Scenario::BeforeModel | Scenario::RevokedSession | Scenario::NoticeRetry
        ) {
            teams.remove_member(&team.id, "coder").await.unwrap();
            if scenario == Scenario::NoticeRetry {
                session_db.execute_batch("CREATE TRIGGER fail_notice BEFORE INSERT ON messages WHEN NEW.content LIKE '%授权%' BEGIN SELECT RAISE(ABORT,'session unavailable'); END;").unwrap();
            }
            if scenario == Scenario::RevokedSession {
                assert_eq!(
                    session_db
                        .execute(
                            "UPDATE sessions SET owner_user_id='different' WHERE key=?1",
                            [key.to_key_string()]
                        )
                        .unwrap(),
                    1
                );
            }
        }
        scheduler.dispatch_once().await;
        if matches!(
            scenario,
            Scenario::BeforeModel | Scenario::RevokedSession | Scenario::NoticeRetry
        ) {
            assert_eq!(wait("authority").await.budget.rounds_used, 0);
            if scenario == Scenario::NoticeRetry {
                assert!(sessions.get_history(&key, None).await.unwrap().is_empty());
                session_db
                    .execute_batch("DROP TRIGGER fail_notice")
                    .unwrap();
                // Advance only the failed delivery's deadline, leaving authorization intact.
                let queue = Connection::open(dir.join("coord.db")).unwrap();
                assert_eq!(queue.execute("UPDATE coord_notice_queue SET due=unixepoch() WHERE run_id=?1 AND refused=0 AND failures=1",[&receipt.run_id]).unwrap(),1);
                check_notice().await;
                assert!(calls.try_recv().is_err());
            }
            check_notice().await;
            runtime.stop().await.unwrap();
            return;
        }
        if scenario == Scenario::Unreadable {
            assert_eq!(wait("budget").await.budget.rounds_used, 0);
            assert!(calls.try_recv().is_err());
            runtime.stop().await.unwrap();
            return;
        }
        let (prompt, send) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
            .await
            .unwrap()
            .unwrap();
        let first = json!({"id":"first","version":prompt["version"],"reason":"research","changes":[{"action":"add","step":"one","owner":"coder","task":"research","deliverable":"result"}]});
        if scenario == Scenario::DuringModel {
            teams.remove_member(&team.id, "coder").await.unwrap();
        }
        if scenario == Scenario::CurrentBill {
            fail_one_bill();
        }
        send.send(first.clone()).unwrap();
        if scenario == Scenario::CurrentBill {
            let s = wait("budget").await;
            assert!(s.tasks.is_empty());
            assert_eq!(s.budget.rounds_used, 1);
            assert_eq!(
                session_db
                    .query_row("SELECT count(*) FROM attempts", [], |r| r.get::<_, i64>(0))
                    .unwrap(),
                1
            );
            runtime.stop().await.unwrap();
            return;
        }
        if scenario == Scenario::DuringModel {
            let s = wait("authority").await;
            assert!(s.tasks.is_empty());
            assert!(s.feedback.is_some());
            check_notice().await;
            runtime.stop().await.unwrap();
            return;
        }
        let assigned = wait("waiting").await;
        if scenario == Scenario::BeforeClaim {
            teams.remove_member(&team.id, "coder").await.unwrap();
            scheduler.dispatch_once().await;
            let s = wait("authority").await;
            assert_eq!(s.budget.dispatches_used, 0);
            assert_eq!(s.tasks[0].status, CoordTaskStatus::Pending);
            check_notice().await;
            runtime.stop().await.unwrap();
            return;
        }
        scheduler.dispatch_once().await;
        wait("ready").await;
        scheduler.dispatch_once().await;
        let (mut current, mut respond) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(current["tasks"][0]["result"], "child summary");
        if matches!(scenario, Scenario::Replay | Scenario::OldBill) {
            runtime
                .swarm_store()
                .await
                .unwrap()
                .as_ref()
                .unwrap()
                .update_task(
                    &assigned.tasks[0].id,
                    CoordTaskUpdate {
                        result: Some("new evidence".into()),
                        ..Default::default()
                    },
                )
                .await
                .unwrap();
            scheduler.dispatch_once().await;
            let (newer, second) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
                .await
                .unwrap()
                .unwrap();
            assert_ne!(newer["version"], current["version"]);
            if scenario == Scenario::OldBill {
                fail_one_bill();
            }
            let permits = scheduler.semaphore.available_permits();
            respond.send(json!({"id":"late","version":newer["version"],"reason":"late","changes":[{"action":"summarize","summary":"wrong","evidence":["one"]}]})).unwrap();
            if scenario == Scenario::OldBill {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while scheduler.semaphore.available_permits() <= permits {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                assert_eq!(
                    session_db
                        .query_row("SELECT count(*) FROM attempts", [], |r| r.get::<_, i64>(0))
                        .unwrap(),
                    1
                );
                let live = snapshot().await;
                assert_eq!(live.state, "deciding");
                assert_eq!(live.version, newer["version"].as_u64().unwrap());
                (current, respond) = (newer, second);
            } else {
                tokio::time::timeout(Duration::from_secs(5), async {
                    while sessions.get_total_tokens(&key).await.unwrap() != Some(20) {
                        tokio::task::yield_now().await;
                    }
                })
                .await
                .unwrap();
                second.send(first).unwrap();
                wait("ready").await;
                scheduler.dispatch_once().await;
                (current, respond) = tokio::time::timeout(Duration::from_secs(5), calls.recv())
                    .await
                    .unwrap()
                    .unwrap();
            }
            assert_eq!(current["tasks"][0]["result"], "new evidence");
        }
        respond.send(json!({"id":"summary","version":current["version"],"reason":"all done","changes":[{"action":"summarize","summary":"delivered","evidence":["one"]}]})).unwrap();
        let s = wait("completed").await;
        scheduler.dispatch_once().await;
        tokio::time::timeout(Duration::from_secs(5), async {
            loop {
                let history = crate::gateway::session_store::SessionStore::get_history(
                    sessions.as_ref(),
                    &key,
                    None,
                )
                .await
                .unwrap();
                if history.iter().any(|m| m.content == "delivered") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert_eq!(s.budget.dispatches_used, 1);
        assert_eq!(
            sessions.get_total_tokens(&key).await.unwrap(),
            Some((u64::from(s.budget.rounds_used) - u64::from(scenario == Scenario::OldBill)) * 10)
        );
        let history =
            crate::gateway::session_store::SessionStore::get_history(sessions.as_ref(), &key, None)
                .await
                .unwrap();
        assert_eq!(
            history.iter().filter(|m| m.content == "delivered").count(),
            1
        );
        assert!(!history.iter().any(|m| m.content == "wrong"));
        runtime.stop().await.unwrap();
    }
}
