//! Loop-owned and attached runs over the canonical coordination task store.

use aleph_protocol::loop_wakeups::WorkflowSelection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::error::{AlephError, Result};
use crate::tasks::coordination::{
    CoordTask, CoordTaskFilter, CoordTaskStatus, CoordTaskUpdate, TaskRunStatus,
};
use crate::workflow::clarify::{ClarifyContext, CLARIFY_DELIVERED_AT_KEY, CLARIFY_OWNER};
use crate::workflow::compile::{materialize_bound, WORKFLOW_RUN_ID_KEY};
use crate::workflow::{RunInputs, WorkflowDef, WorkflowManifest};

use super::task_events::TaskEvents;
use super::wakeups::WakeReason;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct WorkflowPlan {
    #[serde(default)]
    launch: Option<crate::tasks::coordination::run::RunSpec>,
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
        let registered = matches!(selection, WorkflowSelection::Registered { .. });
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
        use crate::workflow::launch::{LaunchDecision, LaunchService};
        let service = LaunchService::new(
            source.tasks.as_ref(),
            source.teams.as_deref(),
            &manifest,
            &def,
        )
        .ordered(registered);
        let decision = service
            .launch(crate::tasks::coordination::launch::RunCommand::Workflow {
                name: manifest.name.clone(),
                team: Some(watch.team_id.clone()),
                input: input.clone(),
                args: Default::default(),
                role_mapping: Default::default(),
            })
            .await?;
        let launch = match decision {
            LaunchDecision::Scheduled(spec) => spec,
            LaunchDecision::Started(receipt) => {
                watch.run_id = receipt.run_id;
                let tasks = watch.read_tasks(source).await?;
                watch.observe(&tasks);
                return Ok(watch);
            }
            LaunchDecision::Declined(reason) => return Err(AlephError::invalid_input(reason)),
            _ => return Err(AlephError::invalid_input("Workflow approval incomplete")),
        };
        drop(service);
        watch.run_id = launch.request_id.clone();
        watch.plan = Some(WorkflowPlan {
            launch: Some(launch),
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
            let launch = plan
                .launch
                .as_ref()
                .filter(|l| {
                    l.origin.session == session
                        && l.request_id == self.run_id
                        && l.snapshot["revision"] == revision
                        && l.snapshot["request"]["input"] == plan.input
                        && l.snapshot["request"]["team_id"] == self.team_id
                })
                .ok_or_else(|| {
                    AlephError::invalid_input("Missing or invalid ordered workflow authorization")
                })?;
            let teams = source
                .teams
                .as_ref()
                .ok_or_else(|| AlephError::invalid_input("Workflow teams unavailable"))?;
            let team = teams.get_team(&self.team_id).await?;
            let mut members = teams.get_members(&self.team_id).await?;
            members.sort_by(|a, b| a.agent_id.cmp(&b.agent_id));
            if launch.snapshot["access"]["roster"]
                != crate::tasks::coordination::launch::digest(serde_json::json!([team, members]))
                || (launch.snapshot["registered"] == true
                    && crate::workflow::store::load(&plan.manifest.name)? != plan.manifest)
            {
                return Err(AlephError::invalid_input(
                    "Workflow or roster changed. Request a new launch.",
                ));
            }
            materialize_bound(
                &def,
                &RunInputs::from_input(&plan.input),
                &self.team_id,
                source.tasks.as_ref(),
                clarification.as_ref(),
                Some(&pins),
                None,
                Some(session),
                Some(launch.clone()),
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_primitives::Arc;
    use crate::tasks::coordination::{store::SqliteCoordTaskStore, CoordTaskStore};
    use crate::teams::{types::NewTeam, SqliteTeamStore, TeamStore};
    use rusqlite::Connection;

    #[tokio::test]
    async fn launch_requires_original_human_loop_attach_only_observes() {
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        tasks.migrate().await.unwrap();
        let teams = Arc::new(SqliteTeamStore::new(Connection::open_in_memory().unwrap()));
        teams.migrate().await.unwrap();
        let team = teams
            .create_team(NewTeam {
                name: "loop".into(),
                description: String::new(),
                leader_id: "leader".into(),
            })
            .await
            .unwrap();
        let source = TaskEvents::new(tasks.clone(), Some(teams));
        let selection = WorkflowSelection::Registered {
            name: "report".into(),
            input: "chosen".into(),
        };
        assert!(crate::workflow::launch::check_loop_selection(&team.id, &selection).is_err());
        let def: WorkflowDef=serde_json::from_value(serde_json::json!({"name":"report","steps":[{"id":"one","agent":"leader","prompt":"summarize"}]})).unwrap();
        let run = crate::workflow::materialize(
            &def,
            &RunInputs::default(),
            &team.id,
            tasks.as_ref(),
            None,
            None,
            None,
            None,
        )
        .await
        .unwrap();
        let watch = WorkflowWatch::prepare(
            &source,
            team.id,
            WorkflowSelection::Attach {
                run_id: run.run_id.clone(),
            },
            None,
        )
        .await
        .unwrap();
        assert!(!watch.owned_pending());
        assert_eq!(watch.run_id, run.run_id);
        assert_eq!(tasks.list_tasks(Default::default()).await.unwrap().len(), 1);
    }
    #[tokio::test]
    async fn launch_round1_confirmed_loop_survives_pause_and_restart() {
        use crate::looping::{LoopRegistry, LoopState, LoopStatus, LoopStore};
        use crate::teams::types::NewTeamMember;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.db");
        let tasks = Arc::new(SqliteCoordTaskStore::new(Connection::open(&path).unwrap()));
        tasks.migrate().await.unwrap();
        let teams = Arc::new(SqliteTeamStore::new(Connection::open_in_memory().unwrap()));
        teams.migrate().await.unwrap();
        let team = teams
            .create_team(NewTeam {
                name: "loop".into(),
                description: String::new(),
                leader_id: "leader".into(),
            })
            .await
            .unwrap();
        teams
            .add_member(NewTeamMember::for_agent(
                team.id.clone(),
                "writer",
                "writer",
            ))
            .await
            .unwrap();
        let (dispatcher, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), tasks.clone()).await;
        let source = TaskEvents::new(tasks.clone(), Some(teams)).with_dispatcher(Some(dispatcher));
        let selection = WorkflowSelection::Stages {
            objective: "report".into(),
            stages: vec![aleph_protocol::loop_wakeups::OrderedStage {
                agent: "writer".into(),
                prompt: "write".into(),
            }],
        };
        let text = format!(
            "/loop {}",
            serde_json::json!({"action":"start","trigger":{"kind":"workflow","team_id":team.id,"selection":selection}})
        );
        let watch = crate::workflow::launch::tests::human_turn(
            &text,
            true,
            crate::scope::with_scope(
                Some(crate::scope::ScopeAttribution::personal(
                    crate::gateway::visibility::owner_or_legacy(None),
                )),
                WorkflowWatch::prepare(&source, team.id, selection, None),
            ),
        )
        .await
        .unwrap();
        let session = watch
            .plan
            .as_ref()
            .unwrap()
            .launch
            .as_ref()
            .unwrap()
            .origin
            .session
            .clone();
        let mut state = LoopState::new(&session, "report", watch.cadence(), 0);
        state.workflow_watch = Some(watch.clone());
        let registry = || {
            LoopRegistry::with_store(LoopStore::open(&dir.path().join("loops.db")).unwrap())
                .unwrap()
        };
        let reg = registry();
        let instance = reg.try_put(state, None).unwrap().unwrap().state.instance;
        reg.transition_for(&session, instance, LoopStatus::Paused, None);
        drop(reg);
        let reg = registry();
        let paused = reg.read(&session).unwrap().unwrap().state;
        assert_eq!(paused.status, LoopStatus::Paused);
        let persisted = paused.workflow_watch.unwrap();
        persisted
            .advance(&source, &session, paused.status == LoopStatus::Active)
            .await
            .unwrap();
        assert!(tasks
            .list_tasks(Default::default())
            .await
            .unwrap()
            .is_empty());
        // Move the preview deadline into the past without waiting ten minutes.
        use crate::tasks::coordination::run::LaunchAction;
        let sql = Connection::open(path).unwrap();
        let spec = persisted.plan.as_ref().unwrap().launch.as_ref().unwrap();
        let mut expired = spec.clone();
        expired.request_id = Uuid::new_v4().to_string();
        tasks
            .record_launch(&expired, LaunchAction::Prepare)
            .await
            .unwrap();
        sql.execute("UPDATE coord_launch_requests SET expires_at=0", [])
            .unwrap();
        assert!(tasks
            .record_launch(&expired, LaunchAction::Schedule)
            .await
            .is_err());
        assert!(tasks
            .record_launch(spec, LaunchAction::Schedule)
            .await
            .unwrap()
            .is_none());
        reg.transition_for(&session, instance, LoopStatus::Active, None);
        let resumed = reg.read(&session).unwrap().unwrap().state;
        assert_eq!(resumed.status, LoopStatus::Active);
        let ready = resumed.workflow_watch.unwrap();
        sql.execute_batch("CREATE TRIGGER fail_graph BEFORE INSERT ON coord_tasks BEGIN SELECT RAISE(ABORT, 'rollback graph'); END;").unwrap();
        let error = ready.advance(&source, &session, true).await.unwrap_err();
        assert!(error.to_string().contains("rollback graph"), "{error}");
        assert_eq!(
            sql.query_row("SELECT count(*) FROM coord_runs", [], |r| r
                .get::<_, u64>(0))
                .unwrap(),
            0
        );
        sql.execute_batch("DROP TRIGGER fail_graph").unwrap();
        ready
            .advance(&source, &session, resumed.status == LoopStatus::Active)
            .await
            .unwrap();
        ready.advance(&source, &session, true).await.unwrap();
        let receipt = tasks
            .record_launch(spec, LaunchAction::Prepare)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.run_id, ready.run_id);
        assert_eq!(receipt.task_ids.len(), 1);
        assert_eq!(tasks.list_tasks(Default::default()).await.unwrap().len(), 1);
    }
}
