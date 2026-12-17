//! Team member execution and compatibility exports for coordination callers.

pub mod acp_bridge;
pub mod clarify;
pub mod handoff;
pub mod output_contract;
pub mod runner;
pub mod schedule;

pub use crate::tasks::coordination::scheduler::{
    DispatcherConfig, TaskScheduler as TeamDispatcher, MAX_TASK_RECOVERIES,
};
pub use acp_bridge::{AcpMemberRef, ACP_MEMBER_PREFIX};
pub(crate) use runner::execute_member_task;
pub use runner::{MemberDispatchTarget, MemberRunOutcome, MemberRunStatus};
pub use schedule::{is_dispatcher_managed, MANAGED_BY_DISPATCHER, MANAGED_BY_KEY};

#[cfg(test)]
pub(crate) mod lifecycle_tests {
    use super::*;
    use crate::gateway::context::GatewayContext;
    use crate::gateway::{execution_engine::ExecutionError, ExecutionAdapter};
    use crate::sync_primitives::Arc;
    use crate::tasks::coordination::CoordTaskStore;
    use crate::tasks::coordination::{NewCoordTask, Priority, ScheduledClaim};
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[derive(Default)]
    pub(crate) struct Adapter(
        pub AtomicUsize,
        std::sync::OnceLock<(
            Arc<dyn CoordTaskStore>,
            crate::tasks::coordination::ClaimedTask,
        )>,
        pub std::sync::OnceLock<Result<crate::tasks::coordination::SettlementDisposition, String>>,
        tokio::sync::Notify,
    );
    #[async_trait::async_trait]
    impl ExecutionAdapter for Adapter {
        async fn execute(
            &self,
            _: crate::gateway::execution_engine::RunRequest,
            _: Arc<crate::gateway::agent_instance::AgentInstance>,
            _: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            self.3.notified().await;
            Ok(())
        }
        async fn cancel(&self, _: &str) -> Result<(), ExecutionError> {
            if let Some((store, claim)) = self.1.get() {
                use crate::tasks::coordination::*;
                self.0.fetch_add(1, Ordering::SeqCst);
                let result = store
                    .settle_scheduled_run(
                        claim,
                        ScheduledRunOutcome {
                            status: TaskRunStatus::Abandoned,
                            summary: None,
                            error: Some("cancelled".into()),
                            update: CoordTaskUpdate {
                                status: Some(CoordTaskStatus::Cancelled),
                                ..Default::default()
                            },
                        },
                    )
                    .await
                    .map_err(|error| error.to_string());
                self.2.set(result).unwrap();
                return Ok(());
            }
            match self.0.fetch_add(1, Ordering::SeqCst) {
                0 => Err(ExecutionError::Failed("cancel unavailable".into())),
                1 => Err(ExecutionError::RunNotFound("late registration".into())),
                _ => Ok(()),
            }
        }
        async fn get_status(&self, _: &str) -> Option<crate::gateway::execution_engine::RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }
    pub(crate) async fn dispatcher(
        dir: &std::path::Path,
        store: Arc<dyn CoordTaskStore>,
    ) -> (Arc<TeamDispatcher>, Arc<Adapter>) {
        use crate::gateway::session_store::sqlite_backend::{
            SqliteSessionStore, SqliteSessionStoreConfig,
        };
        let adapter = Arc::new(Adapter::default());
        let context = GatewayContext::new(
            Arc::new(
                SqliteSessionStore::new(SqliteSessionStoreConfig {
                    db_path: dir.join("sessions.db"),
                    ..Default::default()
                })
                .unwrap(),
            ),
            Arc::new(crate::gateway::AgentRegistry::new()),
            adapter.clone(),
            Arc::new(crate::gateway::inter_agent_policy::AgentToAgentPolicy::permissive()),
        );
        let teams =
            crate::teams::SqliteTeamStore::new(rusqlite::Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let dispatcher = Arc::new(TeamDispatcher::new(
            store,
            Some(Arc::new(teams)),
            None,
            None,
            context,
            Arc::new(crate::projects::ProjectStore::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            )),
            Default::default(),
            Default::default(),
        ));
        (dispatcher, adapter)
    }
    pub(crate) async fn running(dispatcher: &Arc<TeamDispatcher>) -> String {
        track_member(dispatcher, None, true).await
    }
    pub(crate) async fn settling_member(
        dispatcher: &Arc<TeamDispatcher>,
        adapter: &Adapter,
        workflow: bool,
    ) -> String {
        track_member(dispatcher, Some(adapter), workflow).await
    }
    async fn track_member(
        dispatcher: &Arc<TeamDispatcher>,
        adapter: Option<&Adapter>,
        workflow: bool,
    ) -> String {
        let store = &dispatcher.coord_store;
        let task = store
            .create_task(NewCoordTask {
                team_id: (!workflow).then(|| "T".into()),
                subject: "active".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: vec![],
                metadata: if workflow {
                    serde_json::json!({"workflow_run_id":"test"})
                } else {
                    serde_json::json!({})
                },
            })
            .await
            .unwrap();
        let claim = store
            .claim_scheduled_task(&task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        if let Some(adapter) = adapter {
            assert!(adapter.1.set((store.clone(), claim.clone())).is_ok());
        }
        dispatcher
            .running
            .lock()
            .await
            .insert(task.id.clone(), ("worker".into(), claim.claim_id().clone()));
        let completion = tokio_util::task::TaskTracker::new();
        let child = completion.spawn(std::future::pending());
        dispatcher.track(
            workflow,
            Some((task.id.clone(), claim.claim_id().clone())),
            completion,
            child,
        );
        task.id
    }
    #[tokio::test]
    async fn collaboration_round1_cancel_retry_keeps_running_attempt() {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            crate::tasks::coordination::store::SqliteCoordTaskStore::new(
                rusqlite::Connection::open_in_memory().unwrap(),
            ),
        );
        store.migrate().await.unwrap();
        let (d, _) = dispatcher(dir.path(), store.clone()).await;
        let id = running(&d).await;
        for _ in 0..2 {
            assert!(d.drain(true).await.is_err());
            assert!(d.running.lock().await.contains_key(&id));
        }
        d.drain(true).await.unwrap();
        assert!(d.running.lock().await.is_empty());
    }
    #[tokio::test]
    async fn one_scheduler_preserves_fairness_across_member_wakeups() {
        use crate::gateway::agent_instance::AgentInstanceConfig;
        use crate::tasks::coordination::{store::SqliteCoordTaskStore, CoordTaskStatus};
        use crate::teams::types::{NewTeam, NewTeamMember};
        let tmp = tempfile::tempdir().unwrap();
        let store = Arc::new(SqliteCoordTaskStore::new(
            rusqlite::Connection::open_in_memory().unwrap(),
        ));
        store.migrate().await.unwrap();
        let (dispatcher, adapter) = dispatcher(tmp.path(), store.clone()).await;
        // Skip the two cancellation failures exercised by the drain tests.
        adapter.0.store(2, Ordering::SeqCst);
        let teams = dispatcher.team_store.as_ref().unwrap();
        let team = teams
            .create_team(NewTeam {
                name: "idle".into(),
                description: String::new(),
                leader_id: "lead".into(),
            })
            .await
            .unwrap();
        for id in ["legacy", "revoked"] {
            teams
                .add_member(NewTeamMember::for_agent(team.id.clone(), id, "member"))
                .await
                .unwrap();
        }
        dispatcher
            .context
            .agent_registry()
            .register_config(
                AgentInstanceConfig {
                    agent_id: "legacy".into(),
                    workspace: tmp.path().join("workspace"),
                    agent_dir: tmp.path().join("agent"),
                    ..Default::default()
                },
                dispatcher.context.session_store().clone(),
            )
            .await;
        let create = |owner: &str, priority| NewCoordTask {
            team_id: Some(team.id.clone()),
            subject: owner.into(),
            description: String::new(),
            owner: Some(owner.into()),
            priority,
            blocked_by: vec![],
            metadata: serde_json::json!({"managed_by":"dispatcher"}),
        };
        let gone = store
            .create_task(create("revoked", Priority::Critical))
            .await
            .unwrap();
        let legacy = store
            .create_task(create("legacy", Priority::Low))
            .await
            .unwrap();
        teams.remove_member(&team.id, "revoked").await.unwrap();
        let busy = dispatcher
            .semaphore
            .acquire_many(dispatcher.semaphore.available_permits() as u32 - 1)
            .await
            .unwrap();
        dispatcher.dispatch_once().await;
        assert_eq!(
            store.get_task(&gone.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Failed
        );
        assert!(store.list_task_runs(&gone.id).await.unwrap().is_empty());
        assert_eq!(store.list_task_runs(&legacy.id).await.unwrap().len(), 1);
        // Finish through the real member execution and settlement path.
        adapter.3.notify_one();
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            loop {
                let current = store.get_task(&legacy.id).await.unwrap().unwrap();
                if current.status == CoordTaskStatus::Completed {
                    break;
                }
                dispatcher.signal.notified().await;
            }
        })
        .await
        .expect("legacy member task did not settle");
        drop(busy);
        let race = store
            .create_task(create("legacy", Priority::Normal))
            .await
            .unwrap();
        tokio::join!(dispatcher.dispatch_once(), dispatcher.dispatch_once());
        let distinct_claims = store.list_task_runs(&race.id).await.unwrap().len();
        assert_eq!(distinct_claims, 1);

        let unavailable = store
            .create_task(create("legacy", Priority::High))
            .await
            .unwrap();
        let runtime = crate::tasks::coordination::runtime::CoordRuntime::new(
            Some(tmp.path().join("cold")),
            Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
        );
        runtime.install_dispatcher(&dispatcher);
        dispatcher.dispatch_once().await;
        assert!(store
            .list_task_runs(&unavailable.id)
            .await
            .unwrap()
            .is_empty());
        assert_eq!(
            store
                .get_task(&unavailable.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            CoordTaskStatus::Pending
        );
        assert!(!tmp.path().join("cold").exists());
        dispatcher.drain(false).await.unwrap();
    }
}
