//! Loop-owned and attached runs over the canonical coordination task store.

use aleph_protocol::loop_wakeups::WorkflowSelection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::agents::swarm::tasks::{
    CoordTask, CoordTaskFilter, CoordTaskStatus, CoordTaskUpdate, TaskRunStatus,
};
use crate::error::{AlephError, Result};
use crate::workflow::clarify::{ClarifyContext, CLARIFY_DELIVERED_AT_KEY, CLARIFY_OWNER};
use crate::workflow::compile::{materialize_ordered, OrderedWorkflowTarget, WORKFLOW_RUN_ID_KEY};
use crate::workflow::{RunInputs, WorkflowDef, WorkflowManifest};

use super::task_events::TaskEvents;
use super::wakeups::WakeReason;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WorkflowPlan {
    manifest: WorkflowManifest,
    input: String,
    delivery: Option<(String, String)>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct WorkflowWatch {
    pub(super) run_id: String,
    pub(super) team_id: String,
    pub(super) status: String,
    plan: Option<WorkflowPlan>,
    reported_gates: Vec<String>,
    terminal: bool,
}

impl WorkflowWatch {
    pub(super) async fn prepare(
        source: &TaskEvents,
        team_id: String,
        selection: WorkflowSelection,
        delivery: Option<(String, String)>,
    ) -> Result<Self> {
        source.require_team(&team_id).await?;
        let mut watch = Self {
            run_id: Uuid::new_v4().to_string(),
            team_id,
            status: "pending".into(),
            plan: None,
            reported_gates: Vec::new(),
            terminal: false,
        };
        let (manifest, input) = match selection {
            WorkflowSelection::Attach { run_id } => {
                watch.run_id = run_id;
                let tasks = watch.read_tasks(source).await?;
                if tasks.is_empty() {
                    return Err(AlephError::invalid_input(
                        "Workflow run is unavailable on this team",
                    ));
                }
                watch.observe(&tasks);
                return Ok(watch);
            }
            WorkflowSelection::Registered { name, input } => {
                (crate::workflow::store::load(&name)?, input)
            }
            WorkflowSelection::Stages { objective, stages } => {
                if objective.trim().is_empty() || !(1..=32).contains(&stages.len()) {
                    return Err(AlephError::invalid_input(
                        "An ordered workflow requires an objective and between 1 and 32 stages",
                    ));
                }
                let steps = stages.into_iter().enumerate().map(|(index, stage)| {
                    let dependencies = if index == 0 { Vec::new() } else { vec![format!("stage_{index}")] };
                    serde_json::json!({"id": format!("stage_{}", index + 1), "agent": stage.agent, "prompt": stage.prompt, "depends_on": dependencies})
                }).collect::<Vec<_>>();
                let definition: WorkflowDef = serde_json::from_value(
                    serde_json::json!({ "name": "ordered-loop", "steps": steps }),
                )
                .map_err(|error| AlephError::invalid_input(error.to_string()))?;
                (WorkflowManifest::from_def(&definition), objective)
            }
        };
        let def = manifest.to_def();
        def.validate_ordered()?;
        if def.steps.iter().any(|step| step.is_clarify()) && delivery.is_none() {
            return Err(AlephError::invalid_input(
                "Clarification stages require a routable originating conversation",
            ));
        }
        source
            .require_workflow_members(&watch.team_id, &def)
            .await?;
        watch.plan = Some(WorkflowPlan {
            manifest,
            input,
            delivery,
        });
        Ok(watch)
    }

    pub(crate) fn cadence(&self) -> super::Cadence {
        super::Cadence::Workflow {
            team_id: self.team_id.clone(),
            run_id: self.run_id.clone(),
        }
    }

    pub(crate) fn owned_pending(&self) -> bool {
        self.plan.is_some() && !self.terminal
    }

    pub(super) fn terminal(&self) -> bool {
        self.terminal
    }

    async fn read_tasks(&self, source: &TaskEvents) -> Result<Vec<CoordTask>> {
        let tasks = source
            .tasks
            .list_tasks(CoordTaskFilter {
                team_id: Some(self.team_id.clone()),
                status: None,
            })
            .await?;
        Ok(tasks
            .into_iter()
            .filter(|task| task.metadata[WORKFLOW_RUN_ID_KEY].as_str() == Some(&self.run_id))
            .collect())
    }

    pub(super) async fn advance(
        &self,
        source: &TaskEvents,
        session: &str,
        may_start: bool,
    ) -> Result<(Self, Option<WakeReason>)> {
        source.require_team(&self.team_id).await?;
        let mut tasks = self.read_tasks(source).await?;
        if tasks.is_empty() {
            let Some(plan) = &self.plan else {
                let mut next = self.clone();
                let reason = next.finish("interrupted");
                return Ok((next, Some(reason)));
            };
            if !may_start {
                return Ok((self.clone(), None));
            }
            let def = plan.manifest.to_def();
            source.require_workflow_members(&self.team_id, &def).await?;
            let bytes = serde_json::to_vec(&plan.manifest)
                .map_err(|error| AlephError::invalid_input(error.to_string()))?;
            let revision = hex::encode(Sha256::digest(bytes));
            let clarification =
                plan.delivery
                    .as_ref()
                    .map(|(channel_id, conversation_id)| ClarifyContext {
                        channel_id: channel_id.clone(),
                        conversation_id: conversation_id.clone(),
                        session_key: session.to_owned(),
                    });
            let pins = plan.manifest.step_pins();
            materialize_ordered(
                &def,
                &RunInputs::from_input(&plan.input),
                &OrderedWorkflowTarget {
                    run_id: &self.run_id,
                    definition_revision: &revision,
                    team_id: &self.team_id,
                    origin_session: session,
                    clarify_ctx: clarification.as_ref(),
                    pins: Some(&pins),
                },
                source.tasks.as_ref(),
            )
            .await?;
            source.signal_dispatcher();
            tasks = self.read_tasks(source).await?;
        }
        let mut next = self.clone();
        let reason = next.observe(&tasks);
        Ok((next, reason))
    }

    pub(super) async fn cancel(&self, source: &TaskEvents) -> Result<Option<Self>> {
        let tasks = self.read_tasks(source).await?;
        let mut has_live_run = false;
        for task in tasks {
            if !task.status.is_terminal() {
                source
                    .tasks
                    .update_task(
                        &task.id,
                        CoordTaskUpdate {
                            status: Some(CoordTaskStatus::Cancelled),
                            ..Default::default()
                        },
                    )
                    .await?;
            }
            has_live_run |= source
                .tasks
                .list_task_runs(&task.id)
                .await?
                .iter()
                .any(|run| run.status == TaskRunStatus::Running);
        }
        source.signal_dispatcher();
        if has_live_run {
            return Ok(None);
        }
        let mut next = self.clone();
        next.finish("cancelled");
        Ok(Some(next))
    }

    fn finish(&mut self, status: &str) -> WakeReason {
        self.status = status.into();
        self.terminal = true;
        self.reason()
    }

    fn reason(&self) -> WakeReason {
        WakeReason::WorkflowObserved {
            run_id: self.run_id.clone(),
            status: self.status.clone(),
        }
    }

    fn observe(&mut self, tasks: &[CoordTask]) -> Option<WakeReason> {
        if self.terminal || tasks.is_empty() {
            return None;
        }
        if tasks
            .iter()
            .all(|task| task.status == CoordTaskStatus::Completed)
        {
            return Some(self.finish("completed"));
        }
        if tasks.iter().any(|task| {
            matches!(
                task.status,
                CoordTaskStatus::Failed
                    | CoordTaskStatus::Cancelled
                    | CoordTaskStatus::Unsatisfiable
            )
        }) {
            return Some(self.finish("failed"));
        }
        for task in tasks {
            let gate = match task.status {
                CoordTaskStatus::WaitingReview => "waiting_review",
                CoordTaskStatus::InProgress
                    if task.owner.as_deref() == Some(CLARIFY_OWNER)
                        && !task.metadata[CLARIFY_DELIVERED_AT_KEY].is_null() =>
                {
                    "waiting_clarification"
                }
                _ => continue,
            };
            self.status = gate.into();
            let marker = format!("{}:{gate}", task.id);
            if !self.reported_gates.contains(&marker) {
                self.reported_gates.push(marker);
                return Some(self.reason());
            }
            return None;
        }
        self.status = "running".into();
        None
    }
}
