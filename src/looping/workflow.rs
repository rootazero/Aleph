//! Loop-owned and attached runs over the canonical coordination task store.

use crate::workflow::compile::materialize_bound;
use aleph_protocol::loop_wakeups::WorkflowSelection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::error::{AlephError, Result};
use crate::tasks::coordination::{CoordTask, CoordTaskFilter, CoordTaskStatus, TaskRunStatus};
use crate::workflow::clarify::{ClarifyContext, CLARIFY_DELIVERED_AT_KEY, CLARIFY_OWNER};
use crate::workflow::compile::WORKFLOW_RUN_ID_KEY;
use crate::workflow::{
    admission, session_launch as launch, RunInputs, WorkflowDef, WorkflowManifest,
};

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) team_id: Option<String>,
    pub(super) status: String,
    // Old watches kept the plan for the entire run. Never execute it on recovery.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    plan: Option<WorkflowPlan>,
    #[serde(default)]
    owns_run: bool,
    reported_gates: Vec<String>,
    terminal: bool,
}

impl WorkflowWatch {
    fn new(run_id: String, team_id: Option<String>, owns_run: bool) -> Self {
        Self {
            run_id,
            team_id,
            status: "running".into(),
            plan: None,
            owns_run,
            reported_gates: Vec::new(),
            terminal: false,
        }
    }

    fn resolve(selection: WorkflowSelection) -> Result<(WorkflowManifest, admission::LaunchPlan)> {
        match selection {
            WorkflowSelection::Attach { .. } => Err(AlephError::invalid_input(
                "An attachment has no launch plan",
            )),
            WorkflowSelection::Registered { name, input } => {
                let manifest = admission::load_template(&name)?;
                let plan = admission::LaunchPlan::from_manifest(
                    &manifest,
                    RunInputs::from_input(input),
                    true,
                )?;
                Ok((manifest, plan))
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
                // Generated stages are inline even though compilation uses a manifest.
                definition.validate()?;
                let manifest = WorkflowManifest::from_def(&definition);
                let plan = admission::LaunchPlan::inline(
                    definition,
                    RunInputs::from_input(objective),
                    true,
                )?;
                Ok((manifest, plan))
            }
        }
    }

    pub(super) async fn matches_replay(
        &self,
        source: &TaskEvents,
        selection: WorkflowSelection,
    ) -> Result<bool> {
        if !self.owns_run
            || self.team_id.is_some()
            || matches!(selection, WorkflowSelection::Attach { .. })
        {
            return Ok(false);
        }
        let (_, plan) = Self::resolve(selection)?;
        Ok(launch::replay_ordered(source.tasks.as_ref(), &plan)
            .await?
            .is_some_and(|run| run.run_id == self.run_id))
    }

    pub(super) async fn prepare(
        source: &TaskEvents,
        session: &str,
        actor: (&str, &str),
        team_id: Option<String>,
        selection: WorkflowSelection,
        clarification: Option<ClarifyContext>,
    ) -> Result<Self> {
        if let WorkflowSelection::Attach { run_id } = selection {
            let mut watch = Self::new(run_id, team_id, false);
            let tasks = if watch.team_id.is_some() {
                watch.read_tasks(source, session).await?
            } else {
                source
                    .tasks
                    .launch_tasks(session, actor.0, actor.1, &watch.run_id)
                    .await?
            };
            if tasks.is_empty() {
                return Err(AlephError::invalid_input("Workflow run is unavailable"));
            }
            watch.observe(&tasks);
            return Ok(watch);
        }
        if let Some(team_id) = team_id {
            return Self::prepare_team(
                source,
                session,
                team_id,
                selection,
                clarification.map(|ctx| (ctx.channel_id, ctx.conversation_id)),
            )
            .await;
        }
        let (manifest, plan) = Self::resolve(selection)?;
        if plan.definition.steps.iter().any(|step| step.is_clarify()) && clarification.is_none() {
            return Err(AlephError::invalid_input(
                "Clarification stages require a routable originating conversation",
            ));
        }
        let run = launch::launch(
            manifest,
            plan,
            clarification,
            source.tasks.as_ref(),
            |_, _| std::future::ready(None),
        )
        .await?;
        Ok(Self::new(run.run_id, None, true))
    }

    async fn prepare_team(
        source: &TaskEvents,
        session: &str,
        team_id: String,
        selection: WorkflowSelection,
        delivery: Option<(String, String)>,
    ) -> Result<Self> {
        source.require_team(&team_id).await?;
        let owns_run = !matches!(selection, WorkflowSelection::Attach { .. });
        let mut watch = Self::new(String::new(), Some(team_id.clone()), owns_run);
        watch.status = "pending".into();
        let registered = matches!(selection, WorkflowSelection::Registered { .. });
        let (manifest, input) = match selection {
            WorkflowSelection::Attach { run_id } => {
                watch.run_id = run_id;
                let tasks = watch.read_tasks(source, session).await?;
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
        source.require_workflow_members(&team_id, &def).await?;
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
                team: Some(team_id),
                input: input.clone(),
                args: Default::default(),
                role_mapping: Default::default(),
            })
            .await?;
        let launch = match decision {
            LaunchDecision::Scheduled(spec) => spec,
            LaunchDecision::Started(receipt) => {
                watch.run_id = receipt.run_id;
                let tasks = watch.read_tasks(source, session).await?;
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
        (self.owns_run || self.plan.is_some()) && !self.terminal && !self.requires_confirmation()
    }

    pub(super) fn team_launch(&self) -> bool {
        self.plan.as_ref().is_some_and(|p| p.launch.is_some())
    }
    pub(super) fn legacy_pending(&self) -> bool {
        self.plan.as_ref().is_some_and(|plan| plan.launch.is_none()) && self.status == "pending"
    }

    pub(super) fn awaiting_confirmation(&self) -> Self {
        let mut next = self.clone();
        next.status = "awaiting_confirmation".into();
        next
    }

    pub(super) fn requires_confirmation(&self) -> bool {
        self.plan.is_some() && self.status == "awaiting_confirmation"
    }

    pub(super) fn terminal(&self) -> bool {
        self.terminal
    }

    async fn read_tasks(&self, source: &TaskEvents, session: &str) -> Result<Vec<CoordTask>> {
        let Some(team_id) = self.team_id.as_deref() else {
            return launch::owned_tasks(source.tasks.as_ref(), session, &self.run_id).await;
        };
        source.require_team(team_id).await?;
        let tasks = source
            .tasks
            .list_tasks(CoordTaskFilter {
                team_id: self.team_id.clone(),
                status: None,
            })
            .await?;
        Ok(tasks
            .into_iter()
            .filter(|task| task.metadata[WORKFLOW_RUN_ID_KEY].as_str() == Some(&self.run_id))
            .collect())
    }

    pub(super) async fn advance_team(
        &self,
        source: &TaskEvents,
        session: &str,
        may_start: bool,
    ) -> Result<(Self, Option<WakeReason>)> {
        let team_id = self
            .team_id
            .as_deref()
            .ok_or_else(|| AlephError::invalid_input("Missing workflow team"))?;
        source.require_team(team_id).await?;
        let mut tasks = self.read_tasks(source, session).await?;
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
            source.require_workflow_members(team_id, &def).await?;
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
                        && l.snapshot["request"]["team_id"] == team_id
                })
                .ok_or_else(|| {
                    AlephError::invalid_input("Missing or invalid ordered workflow authorization")
                })?;
            let teams = source
                .teams
                .as_ref()
                .ok_or_else(|| AlephError::invalid_input("Workflow teams unavailable"))?;
            let team = teams.get_team(team_id).await?;
            let mut members = teams.get_members(team_id).await?;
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
                team_id,
                source.tasks.as_ref(),
                clarification.as_ref(),
                Some(&pins),
                None,
                Some(session),
                Some(launch.clone()),
            )
            .await?;
            source.signal_dispatcher();
            tasks = self.read_tasks(source, session).await?;
        }
        let mut next = self.clone();
        let reason = next.observe(&tasks);
        Ok((next, reason))
    }

    pub(super) async fn advance(
        &self,
        source: &TaskEvents,
        session: &str,
    ) -> Result<(Self, Option<WakeReason>)> {
        if self.owns_run && self.team_id.is_none() && self.plan.is_none() {
            source
                .tasks
                .activate_loop_launch(session, &self.run_id)
                .await?;
        }
        let tasks = match self.read_tasks(source, session).await {
            Ok(tasks) => tasks,
            Err(_) if self.legacy_pending() => return Ok((self.awaiting_confirmation(), None)),
            Err(error) => return Err(error),
        };
        let mut next = self.clone();
        if tasks.is_empty() {
            if self.plan.is_some() {
                return Ok((self.awaiting_confirmation(), None));
            }
            let reason = next.finish("interrupted");
            return Ok((next, Some(reason)));
        }
        let reason = next.observe(&tasks);
        Ok((next, reason))
    }

    pub(super) async fn cancel(&self, source: &TaskEvents, session: &str) -> Result<Option<Self>> {
        if !self.owned_pending() {
            return Ok(None);
        }
        if let Some(team) = &self.team_id {
            source.require_team(team).await?;
        }
        let tasks = self.read_tasks(source, session).await?;
        let mut has_live_run = false;
        for task in tasks {
            if !task.status.is_terminal() {
                crate::workflow::control::cancel_step(source.tasks.as_ref(), &task).await?;
            }
            has_live_run |= source
                .tasks
                .list_task_runs(&task.id)
                .await?
                .iter()
                .any(|run| run.status == TaskRunStatus::Running);
        }
        if self.team_id.is_some() {
            source.signal_dispatcher();
        }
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
    use crate::scope::{with_scope, ScopeAttribution};
    use crate::sync_primitives::Arc;
    use crate::tasks::coordination::{
        store::SqliteCoordTaskStore, CoordTaskStore, NewCoordTask, Priority,
    };
    use crate::teams::{NewTeam, SqliteTeamStore, TeamStore};
    use aleph_protocol::loop_wakeups::{LoopKey, OrderedStage};
    use rusqlite::Connection;
    use serde_json::json;

    #[tokio::test]
    async fn no_launch_bypass_via_registered_or_inline_stages() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        tasks.migrate().await.unwrap();
        let source = TaskEvents::new(tasks.clone(), None);
        let def = serde_json::from_value(json!({
            "name":"audit", "steps":[{"id":"one","agent":"writer","prompt":"inspect"}]
        }))
        .unwrap();
        crate::workflow::store::save(&WorkflowManifest::from_def(&def)).unwrap();
        for selection in [
            WorkflowSelection::Registered {
                name: "audit".into(),
                input: "src".into(),
            },
            WorkflowSelection::Stages {
                objective: "src".into(),
                stages: vec![OrderedStage {
                    agent: "writer".into(),
                    prompt: "inspect".into(),
                }],
            },
        ] {
            let error =
                WorkflowWatch::prepare(&source, "root", ("alice", "scope"), None, selection, None)
                    .await
                    .unwrap_err();
            assert!(
                error.to_string().contains("explicit user intent"),
                "{error}"
            );
            assert!(tasks
                .list_tasks(Default::default())
                .await
                .unwrap()
                .is_empty());
        }
    }

    #[tokio::test]
    async fn launch_loop_equivalence_legacy_attach_only_observes_and_pending_plans_pause() {
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        tasks.migrate().await.unwrap();
        let teams = Arc::new(SqliteTeamStore::new(Connection::open_in_memory().unwrap()));
        teams.migrate().await.unwrap();
        let source = TaskEvents::new(tasks.clone(), Some(teams.clone()));
        with_scope(Some(ScopeAttribution::personal("alice")), async {
            let team = teams
                .create_team(NewTeam {
                    name: "legacy".into(),
                    description: String::new(),
                    leader_id: "leader".into(),
                })
                .await
                .unwrap();
            let team_id = Some(team.id.clone());
            let selection = WorkflowSelection::Stages {
                objective: "goal".into(),
                stages: vec![OrderedStage {
                    agent: "writer".into(),
                    prompt: "write".into(),
                }],
            };
            assert!(WorkflowWatch::prepare(
                &source,
                "root",
                ("alice", "scope"),
                team_id.clone(),
                selection,
                None
            )
            .await
            .is_err());
            let task = tasks
                .create_task(NewCoordTask {
                    team_id: team_id.clone(),
                    subject: "watch".into(),
                    description: String::new(),
                    owner: None,
                    priority: Priority::Normal,
                    blocked_by: vec![],
                    metadata: json!({"workflow_run_id":"old"}),
                })
                .await
                .unwrap();
            let attach = WorkflowSelection::Attach {
                run_id: "old".into(),
            };
            assert!(with_scope(
                Some(ScopeAttribution::personal("bob")),
                WorkflowWatch::prepare(
                    &source,
                    "other",
                    ("alice", "scope"),
                    team_id.clone(),
                    attach.clone(),
                    None
                )
            )
            .await
            .is_err());
            let watch = WorkflowWatch::prepare(
                &source,
                "root",
                ("alice", "scope"),
                team_id.clone(),
                attach,
                None,
            )
            .await
            .unwrap();
            assert!(!watch.owned_pending());
            assert!(watch.cancel(&source, "root").await.unwrap().is_none());
            assert_eq!(
                tasks.get_task(&task.id).await.unwrap().unwrap().status,
                task.status
            );
            let old: WorkflowWatch = serde_json::from_value(json!({
                "team_id":team.id, "run_id":"never-started", "status":"pending",
                "plan":{"manifest":WorkflowManifest::from_def(&serde_json::from_value(json!({
                    "name":"legacy", "steps":[{"id":"one","agent":"writer","prompt":"write"}]
                })).unwrap()), "input":"goal", "delivery":null},
                "reported_gates":[], "terminal":false
            }))
            .unwrap();
            let missing_team = TaskEvents::new(tasks.clone(), None);
            let (held, wake) = old.advance(&missing_team, "root").await.unwrap();
            assert!(held.requires_confirmation() && wake.is_none());
            let mut dispatched = old.clone();
            dispatched.run_id = "old".into();
            let (observed, _) = dispatched.advance(&source, "root").await.unwrap();
            assert!(observed.owned_pending() && !observed.requires_confirmation());
            let registry = crate::looping::LoopRegistry::default();
            let mut state = crate::looping::LoopState::new("root", "watch", old.cadence(), 0);
            state.workflow_watch = Some(old.clone());
            let row = registry.try_put(state, None).unwrap().unwrap();
            let key = LoopKey {
                session_id: "root".into(),
                instance_id: row.state.instance,
            };
            let (next, reason) = old.advance(&source, "root").await.unwrap();
            assert!(reason.is_none());
            registry.commit_workflow(&key, &old, next, reason).unwrap();
            let paused = registry.get("root").unwrap();
            assert!(paused.is_paused());
            assert!(!paused.cleanup_pending());
            assert!(paused.wakeup.is_none());
            assert_eq!(
                tasks
                    .list_tasks(CoordTaskFilter {
                        team_id,
                        status: None
                    })
                    .await
                    .unwrap()
                    .len(),
                1
            );
        })
        .await;
    }

    #[tokio::test]
    async fn initial_attach_requires_original_principal_and_scope_without_ambient_turn() {
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        tasks.migrate().await.unwrap();
        let mut graph = crate::tasks::coordination::CompiledLaunch::new(
            "root",
            "bob",
            "project",
            "m",
            "r",
            ("agent", true),
            json!({}),
        )
        .unwrap();
        graph.tasks.push(NewCoordTask{team_id:None,subject:"step".into(),description:String::new(),priority:Priority::Normal,owner:Some("writer".into()),blocked_by:vec![],metadata:json!({"workflow_run_id":graph.run_id,"workflow_step":"step","workflow_definition_revision":"r"})});
        let run = tasks.commit_launch(&graph).await.unwrap();
        let source = TaskEvents::new(tasks, None);
        for (principal, scope, allowed) in [
            ("alice", "project", false),
            ("bob", "elsewhere", false),
            ("bob", "project", true),
        ] {
            let watch = WorkflowWatch::prepare(
                &source,
                "root",
                (principal, scope),
                None,
                WorkflowSelection::Attach {
                    run_id: run.run_id.clone(),
                },
                None,
            )
            .await;
            assert_eq!(watch.is_ok(), allowed);
        }
    }

    #[tokio::test]
    async fn launch_loop_equivalence_attach_cannot_claim_a_run_by_metadata() {
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        tasks.migrate().await.unwrap();
        let source = TaskEvents::new(tasks.clone(), None);
        with_scope(Some(ScopeAttribution::personal("alice")), async {
            let task = tasks
                .create_task(NewCoordTask {
                    team_id: None,
                    subject: "watch".into(),
                    description: String::new(),
                    owner: None,
                    priority: Priority::Normal,
                    blocked_by: vec![],
                    metadata: json!({"workflow_run_id":"fake", "root_session":"other"}),
                })
                .await
                .unwrap();
            for root in ["root", "other"] {
                assert!(WorkflowWatch::prepare(
                    &source,
                    root,
                    ("alice", "scope"),
                    None,
                    WorkflowSelection::Attach {
                        run_id: "fake".into()
                    },
                    None,
                )
                .await
                .is_err());
            }
            assert_eq!(
                tasks.get_task(&task.id).await.unwrap().unwrap().status,
                task.status
            );
        })
        .await;
    }

    #[test]
    fn launch_loop_equivalence_cadence_and_watch_omit_team_for_new_runs() {
        let watch = WorkflowWatch::new("run".into(), None, true);
        let serialized = serde_json::to_value(&watch).unwrap();
        assert!(serialized.get("team_id").is_none());
        let restored: WorkflowWatch = serde_json::from_value(serialized).unwrap();
        assert!(restored.owned_pending());
        assert_eq!(
            serde_json::to_value(restored.cadence()).unwrap(),
            json!({"workflow":{"run_id":"run"}})
        );
        let legacy: crate::looping::Cadence =
            serde_json::from_value(json!({"workflow":{"run_id":"old", "team_id":"team"}})).unwrap();
        assert_eq!(
            serde_json::to_value(legacy.trigger()).unwrap(),
            json!({"kind":"workflow", "team_id":"team", "selection":{"mode":"attach","run_id":"old"}})
        );
    }
}

#[cfg(test)]
mod team_tests {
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
        let watch = WorkflowWatch::prepare_team(
            &source,
            "session",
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
                WorkflowWatch::prepare_team(&source, "session", team.id, selection, None),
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
            .advance_team(&source, &session, paused.status == LoopStatus::Active)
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
        expired.request_id = uuid::Uuid::new_v4().to_string();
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
        let error = ready
            .advance_team(&source, &session, true)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("rollback graph"), "{error}");
        assert_eq!(
            sql.query_row("SELECT count(*) FROM coord_runs", [], |r| r
                .get::<_, u64>(0))
                .unwrap(),
            0
        );
        sql.execute_batch("DROP TRIGGER fail_graph").unwrap();
        ready
            .advance_team(&source, &session, resumed.status == LoopStatus::Active)
            .await
            .unwrap();
        ready.advance_team(&source, &session, true).await.unwrap();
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
