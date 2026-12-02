//! Observations of canonical coordination tasks used by session wakeups.

use aleph_protocol::loop_wakeups::{TaskOutcome, TaskSettlementSelector};
use serde::{Deserialize, Serialize};

use crate::agents::swarm::tasks::{CoordTask, CoordTaskStore, TaskObservationCut};
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use crate::teams::TeamStore;

#[derive(Clone)]
pub struct TaskEvents {
    pub(super) tasks: Arc<dyn CoordTaskStore>,
    teams: Option<Arc<dyn TeamStore>>,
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
    source_cut: Option<TaskObservationCut>,
    pub(crate) status: String,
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
            && crate::teams::task_team_reachable(self.teams.as_ref(), Some(id)).await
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

    async fn read(&self, id: &str) -> Result<Option<(CoordTask, Option<TaskObservationCut>)>> {
        let Some((task, cut)) = self.tasks.read_task_with_cut(id).await? else {
            return Ok(None);
        };
        if task.team_id.is_some() && self.teams.is_none() {
            return Ok(None);
        }
        Ok(
            crate::teams::task_team_reachable(self.teams.as_ref(), task.team_id.as_deref())
                .await
                .then_some((task, cut)),
        )
    }

    pub(crate) async fn subscribe(&self, selector: TaskSettlementSelector) -> Result<TaskWatch> {
        let (task, source_cut) = self
            .read(&selector.id)
            .await?
            .ok_or_else(|| AlephError::invalid_input("Task is unavailable for a session wakeup"))?;
        Ok(TaskWatch {
            task_id: task.id,
            team_id: task.team_id,
            created_at: task.created_at,
            settled: task.status.is_terminal(),
            outcomes: selector.outcomes,
            source_cut,
            status: task.status.as_str().into(),
        })
    }

    pub(super) async fn observe(&self, watch: &TaskWatch) -> Result<Option<CoordTask>> {
        Ok(self.read(&watch.task_id).await?.and_then(|(task, cut)| {
            let same_authority = match (watch.source_cut, cut) {
                (Some(baseline), Some(current)) => {
                    baseline.epoch == current.epoch && current.revision >= baseline.revision
                }
                (Some(_), None) => false,
                (None, _) => true,
            };
            (same_authority && task.team_id == watch.team_id && task.created_at == watch.created_at)
                .then_some(task)
        }))
    }
}
