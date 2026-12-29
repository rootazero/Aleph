//! Observations of canonical coordination tasks used by session wakeups.

use aleph_protocol::loop_wakeups::{TaskOutcome, TaskSettlementSelector};
use serde::{Deserialize, Serialize};

use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::{
    CoordTask, CoordTaskStatus, CoordTaskStore, TaskScope, TaskSettlementCut,
    TaskSettlementSnapshot,
};
use crate::teams::TeamStore;

#[derive(Clone)]
pub struct TaskEvents {
    pub(super) tasks: Arc<dyn CoordTaskStore>,
    pub(super) teams: Option<Arc<dyn TeamStore>>,
    dispatcher: Option<Arc<crate::teams::dispatcher::TeamDispatcher>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TaskWatch {
    pub(super) task_id: String,
    pub(super) team_id: Option<String>,
    pub(super) created_at: u64,
    pub(super) settled: bool,
    #[serde(default)]
    pub(super) outcomes: Vec<TaskOutcome>,
    #[serde(default)]
    settlement_cut: Option<TaskSettlementCut>,
    pub(crate) status: String,
}

pub(super) struct TaskWatchObservation {
    pub(super) status: CoordTaskStatus,
    pub(super) outcome: Option<TaskOutcome>,
}

impl TaskEvents {
    pub fn new(tasks: Arc<dyn CoordTaskStore>, teams: Option<Arc<dyn TeamStore>>) -> Self {
        Self {
            tasks,
            teams,
            dispatcher: None,
        }
    }

    pub fn with_dispatcher(
        mut self,
        dispatcher: Option<Arc<crate::teams::dispatcher::TeamDispatcher>>,
    ) -> Self {
        self.dispatcher = dispatcher;
        self
    }

    pub(super) fn signal_dispatcher(&self) {
        if let Some(dispatcher) = &self.dispatcher {
            dispatcher.signal();
        }
    }

    pub(super) async fn require_team(&self, id: &str) -> Result<()> {
        if self.teams.is_some()
            && crate::teams::task_team_reachable(self.teams.as_deref(), Some(id)).await
        {
            return Ok(());
        }
        Err(AlephError::invalid_input("Workflow team is unavailable"))
    }

    pub(super) async fn require_workflow_members(
        &self,
        id: &str,
        def: &crate::workflow::WorkflowDef,
    ) -> Result<()> {
        let Some(teams) = &self.teams else {
            return Err(AlephError::invalid_input("Workflow teams are unavailable"));
        };
        if self.dispatcher.is_none() {
            return Err(AlephError::invalid_input(
                "Workflow dispatcher is unavailable",
            ));
        }
        let members = teams.get_members(id).await?;
        if let Some(step) = def
            .steps
            .iter()
            .filter(|step| !step.is_clarify())
            .find(|step| !members.iter().any(|member| member.agent_id == step.agent))
        {
            return Err(AlephError::invalid_input(format!(
                "Workflow stage agent '{}' is not a member of the team",
                step.agent
            )));
        }
        Ok(())
    }

    async fn read(
        &self,
        root: &str,
        id: &str,
    ) -> Result<Option<(CoordTask, Option<TaskSettlementSnapshot>)>> {
        let Some((task, evidence)) = self.tasks.read_task_settlement(id).await? else {
            return Ok(None);
        };
        match &task.scope {
            TaskScope::Session { root: owner } => {
                return Ok((owner == root).then_some((task, evidence)))
            }
            TaskScope::Workflow { .. } => return Ok(None),
            TaskScope::Unattributed if self.tasks.task_run(id).await?.is_none() => return Ok(None),
            _ => {}
        }
        if task.team_id.is_some() && self.teams.is_none() {
            return Ok(None);
        }
        Ok(crate::teams::task_access(
            self.tasks.as_ref(),
            self.teams.as_deref(),
            &task,
            crate::teams::TaskAccess::Read,
        )
        .await
        .is_ok()
        .then_some((task, evidence)))
    }

    pub(crate) async fn subscribe(
        &self,
        root: &str,
        selector: TaskSettlementSelector,
    ) -> Result<TaskWatch> {
        let (task, evidence) = self
            .read(root, &selector.id)
            .await?
            .ok_or_else(|| AlephError::invalid_input("Task is unavailable for a session wakeup"))?;
        let settled = task.status.is_terminal();
        let settlement_cut = evidence.map(|snapshot| snapshot.cut);
        if !settled && settlement_cut.is_none() {
            return Err(AlephError::invalid_input(
                "Task settlement evidence is unavailable",
            ));
        }
        Ok(TaskWatch {
            task_id: task.id,
            team_id: task.team_id,
            created_at: task.created_at,
            settled,
            outcomes: selector.outcomes,
            settlement_cut,
            status: task.status.as_str().into(),
        })
    }

    pub(super) async fn observe(
        &self,
        root: &str,
        watch: &TaskWatch,
    ) -> Result<Option<TaskWatchObservation>> {
        let Some(baseline) = watch
            .settlement_cut
            .filter(|cut| !watch.settled && cut.revision >= 0)
        else {
            return Ok(None);
        };
        let Some((task, Some(evidence))) = self.read(root, &watch.task_id).await? else {
            return Ok(None);
        };
        if task.team_id != watch.team_id
            || task.created_at != watch.created_at
            || evidence.cut.incarnation != baseline.incarnation
            || evidence.cut.revision < baseline.revision
        {
            return Ok(None);
        }
        // A subscription consumes one matching transition. The newest matching
        // revision is sufficient even when several transitions occurred between reads.
        let matched = evidence
            .latest_terminal_revisions
            .into_iter()
            .filter(|&(_, revision)| {
                (baseline.revision < revision) && (revision <= evidence.cut.revision)
            })
            .filter_map(|(status, revision)| {
                task_outcome(status).map(|outcome| (revision, status, outcome))
            })
            .filter(|(_, _, outcome)| watch.outcomes.is_empty() || watch.outcomes.contains(outcome))
            .max_by_key(|(revision, _, _)| *revision);
        let (status, outcome) = match matched {
            Some((_, status, outcome)) => (status, Some(outcome)),
            None => (task.status, None),
        };
        Ok((outcome.is_some() || status.as_str() != watch.status)
            .then_some(TaskWatchObservation { status, outcome }))
    }
}

fn task_outcome(status: CoordTaskStatus) -> Option<TaskOutcome> {
    match status {
        CoordTaskStatus::Completed => Some(TaskOutcome::Completed),
        CoordTaskStatus::Failed => Some(TaskOutcome::Failed),
        CoordTaskStatus::Cancelled => Some(TaskOutcome::Cancelled),
        CoordTaskStatus::Skipped => Some(TaskOutcome::Skipped),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use rusqlite::Connection;

    use super::*;
    use crate::looping::{wakeups::WakeReason, Cadence, LoopRegistry, LoopState, LoopStore};
    use crate::scope::{with_scope, ScopeAttribution};
    use crate::tasks::coordination::{
        store::SqliteCoordTaskStore, CoordTaskUpdate, NewCoordTask, Priority,
    };
    use crate::teams::{NewTeam, SqliteTeamStore};
    use aleph_protocol::loop_wakeups::LoopKey;

    async fn open_tasks(path: &Path) -> Arc<SqliteCoordTaskStore> {
        let store = SqliteCoordTaskStore::new(Connection::open(path).unwrap());
        store.migrate().await.unwrap();
        Arc::new(store)
    }

    async fn secondary_writer(path: &Path) -> tokio::sync::OwnedMutexGuard<Connection> {
        SqliteCoordTaskStore::new(Connection::open(path).unwrap())
            .connection_handle()
            .lock_owned()
            .await
    }

    async fn create_task(store: &SqliteCoordTaskStore, team_id: Option<String>) -> CoordTask {
        let scope = match &team_id {
            Some(team) => TaskScope::Team { team: team.clone() },
            None => TaskScope::Session {
                root: "session".into(),
            },
        };
        store
            .create_scoped(
                &scope,
                NewCoordTask {
                    team_id,
                    subject: "Observe settlement".into(),
                    description: String::new(),
                    owner: None,
                    priority: Priority::Normal,
                    blocked_by: Vec::new(),
                    metadata: Default::default(),
                },
            )
            .await
            .unwrap()
    }

    async fn update_status(store: &SqliteCoordTaskStore, id: &str, status: CoordTaskStatus) {
        store
            .update_task(
                id,
                CoordTaskUpdate {
                    status: Some(status),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
    }

    fn completed_selector(id: &str) -> TaskSettlementSelector {
        TaskSettlementSelector {
            id: id.into(),
            outcomes: vec![TaskOutcome::Completed],
        }
    }

    #[tokio::test]
    async fn task_settlement_survives_reopen_and_restart_once() {
        let dir = tempfile::tempdir().unwrap();
        let task_path = dir.path().join("tasks.db");
        let loop_path = dir.path().join("loops.db");
        let store = open_tasks(&task_path).await;
        let source = TaskEvents::new(store.clone(), None);
        let task = create_task(&store, None).await;
        let selector = completed_selector(&task.id);

        update_status(&store, &task.id, CoordTaskStatus::Completed).await;
        assert!(source.subscribe("other", selector.clone()).await.is_err());
        let terminal = source.subscribe("session", selector.clone()).await.unwrap();
        assert!(terminal.settled);
        assert_eq!(terminal.status, "completed");
        assert!(source
            .observe("session", &terminal)
            .await
            .unwrap()
            .is_none());
        update_status(&store, &task.id, CoordTaskStatus::Pending).await;

        let watch = source.subscribe("session", selector).await.unwrap();
        assert!(source.observe("session", &watch).await.unwrap().is_none());
        let registry = LoopRegistry::with_store(LoopStore::open(&loop_path).unwrap()).unwrap();
        let mut state = LoopState::new("session", "check", Cadence::Fixed { interval_ms: 10 }, 100);
        state.task_watch = Some(watch.clone());
        state.next_wake_ms = Some(110);
        let row = registry.try_put(state, None).unwrap().unwrap();
        let key = LoopKey {
            session_id: row.state.session_id,
            instance_id: row.state.instance,
        };

        update_status(&store, &task.id, CoordTaskStatus::Failed).await;
        let nonmatching = source.observe("session", &watch).await.unwrap().unwrap();
        assert_eq!(nonmatching.status, CoordTaskStatus::Failed);
        assert_eq!(nonmatching.outcome, None);
        registry.observe_task(&key, &watch, nonmatching).unwrap();
        let state = registry.get(&key.session_id).unwrap();
        assert!(state.wakeup.is_none());
        assert!(!state.task_watch.unwrap().settled);

        // Bypass the store method and its notifications, as with a missed producer hint.
        secondary_writer(&task_path)
            .await
            .execute(
                "UPDATE coord_tasks SET status = 'completed' WHERE id = ?1",
                [&task.id],
            )
            .unwrap();
        update_status(&store, &task.id, CoordTaskStatus::Pending).await;
        drop(source);
        drop(store);
        drop(registry);

        let store = open_tasks(&task_path).await;
        let source = TaskEvents::new(store.clone(), None);
        assert_eq!(
            store.get_task(&task.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Pending
        );
        let registry = LoopRegistry::with_store(LoopStore::open(&loop_path).unwrap()).unwrap();
        let watch = registry.get(&key.session_id).unwrap().task_watch.unwrap();
        let (_, clock) = registry
            .clock_due(&key.session_id, key.instance_id, 110)
            .unwrap()
            .unwrap();
        assert!(source.observe("other", &watch).await.unwrap().is_none());
        let observation = source.observe("session", &watch).await.unwrap().unwrap();
        assert_eq!(observation.outcome, Some(TaskOutcome::Completed));
        registry.observe_task(&key, &watch, observation).unwrap();
        let state = registry.get(&key.session_id).unwrap();
        assert!(state.task_watch.as_ref().unwrap().settled);
        assert!(source
            .observe("session", state.task_watch.as_ref().unwrap())
            .await
            .unwrap()
            .is_none());
        let wake = state.wakeup.unwrap();
        assert_eq!(wake.origin, clock.origin);
        assert_eq!(
            wake.reasons,
            vec![
                WakeReason::Schedule { due_ms: 110 },
                WakeReason::TaskSettled {
                    task_id: task.id,
                    status: TaskOutcome::Completed
                },
            ]
        );

        assert!(registry.admit_wakeup(&wake.origin, 111).unwrap());
        let duplicate = source.observe("session", &watch).await.unwrap().unwrap();
        registry.observe_task(&key, &watch, duplicate).unwrap();
        assert!(registry
            .get(&key.session_id)
            .unwrap()
            .deferred_wake
            .is_none());
    }

    #[tokio::test]
    async fn run_access_is_scoped_on_every_surface_rechecks_existing_watch_and_snapshot() {
        let dir = tempfile::tempdir().unwrap();
        let store = open_tasks(&dir.path().join("tasks.db")).await;
        let teams = SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let teams: Arc<dyn TeamStore> = Arc::new(teams);
        with_scope(Some(ScopeAttribution::personal("alice")), async {
            let team = teams
                .create_team(NewTeam {
                    name: "Team".into(),
                    description: String::new(),
                    leader_id: "leader".into(),
                })
                .await
                .unwrap();
            let task = create_task(&store, Some(team.id.clone())).await;
            let source = TaskEvents::new(store.clone(), Some(teams.clone()));
            let watch = source
                .subscribe("root", completed_selector(&task.id))
                .await
                .unwrap();
            update_status(&store, &task.id, CoordTaskStatus::Completed).await;
            use crate::gateway::handlers::teams::visibility::{gate_task, snapshot_team_visible};
            assert!(source.observe("root", &watch).await.unwrap().is_some());
            assert!(snapshot_team_visible(&teams, &team.id).await);
            assert!(gate_task(None, &teams, &source.tasks, &task.id)
                .await
                .is_ok());
            teams.disband_team(&team.id).await.unwrap();
            teams.delete_team(&team.id).await.unwrap();
            assert!(source.observe("root", &watch).await.unwrap().is_none());
            assert!(!snapshot_team_visible(&teams, &team.id).await);
            assert!(gate_task(None, &teams, &source.tasks, &task.id)
                .await
                .is_err());
        })
        .await;
    }

    #[tokio::test]
    async fn task_settlement_rejects_outdated_and_inaccessible_authority() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let store = open_tasks(&path).await;
        let teams = SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let alice = Some(ScopeAttribution::personal("alice"));
        let bob = Some(ScopeAttribution::personal("bob"));
        let team = with_scope(
            alice.clone(),
            teams.create_team(NewTeam {
                name: "Alice's team".into(),
                description: String::new(),
                leader_id: "leader".into(),
            }),
        )
        .await
        .unwrap();
        let task = create_task(&store, Some(team.id.clone())).await;
        let source = TaskEvents::new(store.clone(), Some(Arc::new(teams)));
        let selector = completed_selector(&task.id);
        assert!(
            with_scope(bob.clone(), source.subscribe("session", selector.clone()))
                .await
                .is_err()
        );
        let watch = with_scope(alice.clone(), source.subscribe("session", selector))
            .await
            .unwrap();
        update_status(&store, &task.id, CoordTaskStatus::Completed).await;
        assert!(with_scope(bob, source.observe("session", &watch))
            .await
            .unwrap()
            .is_none());
        assert!(with_scope(alice.clone(), source.observe("session", &watch))
            .await
            .unwrap()
            .is_some());

        let mut ahead = watch.clone();
        ahead.settlement_cut.as_mut().unwrap().revision = i64::MAX;
        assert!(with_scope(alice.clone(), source.observe("session", &ahead))
            .await
            .unwrap()
            .is_none());

        let mut legacy_watch = serde_json::to_value(&watch).unwrap();
        legacy_watch
            .as_object_mut()
            .unwrap()
            .remove("settlement_cut");
        let legacy_watch = serde_json::from_value(legacy_watch).unwrap();
        assert!(
            with_scope(alice.clone(), source.observe("session", &legacy_watch))
                .await
                .unwrap()
                .is_none()
        );

        let conn = secondary_writer(&path).await;
        conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
        assert!(conn
            .execute(
                "UPDATE coord_tasks SET team_id = NULL WHERE id = ?1",
                [&task.id],
            )
            .is_err());
        // Restore the original timestamp after simulating a new incarnation.
        for delta in [1, -1] {
            conn.execute(
                "UPDATE coord_tasks SET created_at = created_at + ?1 WHERE id = ?2",
                rusqlite::params![delta, task.id],
            )
            .unwrap();
        }
        drop(conn);
        update_status(&store, &task.id, CoordTaskStatus::Pending).await;
        update_status(&store, &task.id, CoordTaskStatus::Completed).await;
        assert!(with_scope(alice, source.observe("session", &watch))
            .await
            .unwrap()
            .is_none());
    }
}
