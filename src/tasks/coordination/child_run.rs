//! Child authorizations bind a parent run and step, never a template name alone.
use super::{launch::digest, run::*, store::SqliteCoordTaskStore, CoordTaskStore};
use crate::{
    error::{AlephError, Result},
    swarm::Budget,
    workflow::{self, launch::LaunchDecision, WorkflowManifest, WorkflowStepKind},
};
use serde_json::{json, Value};

pub(crate) const CHILD_OWNER: &str = "__child_run__";
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum BudgetDecision {
    Increase { rounds: u32, dispatches: u32 },
    Finish,
    Cancel,
}
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Control {
    Status,
    Approve(String),
    Decline(String),
    Budget(BudgetDecision),
}
pub struct VerifiedControl {
    pub(crate) origin: RunOrigin,
    pub(crate) access: Value,
    pub(crate) request: String,
    pub(crate) id: String,
    pub(crate) action: Control,
}

pub(crate) enum ChildSpec {
    Swarm {
        goal: String,
        budget: Budget,
    },
    Workflow {
        approval_version: Option<u64>,
        manifest: WorkflowManifest,
        input: String,
        budget: Budget,
    },
}
fn denied() -> AlephError {
    AlephError::invalid_input("Child is outside the approved target, depth or input scope")
}
fn team(target: &RunTarget) -> Option<&str> {
    match target {
        RunTarget::Team { team_id, .. } => Some(team_id),
        _ => None,
    }
}

pub(crate) fn pinned_child(
    parent: &RunSpec,
    id: &str,
    step: &str,
    child: ChildSpec,
) -> Result<RunSpec> {
    let mut ancestors: Vec<String> = serde_json::from_value(
        parent
            .snapshot
            .get("ancestors")
            .cloned()
            .unwrap_or(json!([])),
    )
    .map_err(|_| denied())?;
    let max_depth = crate::harness::chain_context::ChainContext::new().max_depth as usize;
    if ancestors.len() >= max_depth || step.trim().is_empty() {
        return Err(denied());
    }
    let key = match parent.kind {
        RunKind::Workflow => &parent.snapshot["definition"]["name"],
        RunKind::Swarm => &parent.snapshot["goal"],
    };
    let ancestor_key = |kind: RunKind, name: &str| format!("{kind:?}/{}", name.trim());
    ancestors.push(ancestor_key(parent.kind, key.as_str().ok_or_else(denied)?));
    let (kind, target, mut snapshot) = match child {
        ChildSpec::Swarm { goal, budget } => {
            if parent.kind != RunKind::Workflow
                || goal.trim().is_empty()
                || ancestors.contains(&ancestor_key(RunKind::Swarm, &goal))
            {
                return Err(denied());
            }
            let mut binding = parent.snapshot["swarm_binding"].clone();
            let target = serde_json::from_value(parent.snapshot["swarm_target"].clone())
                .map_err(|_| denied())?;
            if !binding.is_object()
                || binding["access"] != parent.snapshot["access"]
                || team(&target) != team(&parent.target)
            {
                return Err(denied());
            }
            if let (
                RunTarget::Personal {
                    parent_agent: expected,
                },
                RunTarget::Personal {
                    parent_agent: actual,
                },
            ) = (&parent.target, &target)
            {
                if expected != actual || binding["workspace"] != parent.snapshot["workspace"] {
                    return Err(denied());
                }
            }
            binding["goal"] = json!(goal);
            binding["budget"] = json!(budget);
            (RunKind::Swarm, target, binding)
        }
        ChildSpec::Workflow {
            approval_version,
            manifest,
            input,
            budget,
        } => {
            manifest.validate()?;
            let def = manifest.to_def();
            if parent.kind != RunKind::Swarm
                || ancestors.contains(&ancestor_key(RunKind::Workflow, &def.name))
                || !def.referenced_vars().is_empty()
            {
                return Err(denied());
            }
            let mut snapshot = json!({"launch_version":1,"revision":workflow::launch::manifest_revision(&manifest)?,"manifest":manifest,"definition":def,"input":input,"budget":budget,"access":parent.snapshot["access"],"workspace":parent.snapshot["workspace"],"roles":{}});
            // Older approved snapshots have no generation and keep their original digest.
            if let Some(version) = approval_version {
                snapshot["approval_version"] = json!(version);
            }
            if def
                .steps
                .iter()
                .any(|s| matches!(s.kind, WorkflowStepKind::Swarm { .. }))
            {
                if ancestors.len() >= max_depth {
                    return Err(denied());
                }
                snapshot["swarm_binding"] = parent.snapshot.clone();
                snapshot["swarm_target"] = json!(parent.target);
            }
            let mut target = parent.target.clone();
            match &mut target {
                RunTarget::Personal { .. } => {
                    if def.binding != workflow::def::WorkflowBinding::Roles {
                        return Err(denied());
                    }
                    for s in def.steps.iter().filter(|s| s.kind.is_agent()) {
                        snapshot["roles"][&s.id] = parent.snapshot["roles"]
                            .get(&s.agent)
                            .ok_or_else(denied)?
                            .clone();
                    }
                }
                RunTarget::Team { members, .. } => {
                    let mut bound = std::collections::BTreeMap::new();
                    for s in def.steps.iter().filter(|s| s.kind.is_agent()) {
                        if !members.contains_key(&s.agent) {
                            return Err(denied());
                        }
                        bound.insert(s.id.clone(), s.agent.clone());
                    }
                    *members = bound;
                }
            }
            (RunKind::Workflow, target, snapshot)
        }
    };
    snapshot["ancestors"] = json!(ancestors);
    let spec = RunSpec {
        kind,
        request_id: digest(json!(["child", id, step])),
        authorization_digest: digest(json!([
            parent.authorization_digest,
            id,
            step,
            target,
            snapshot
        ])),
        origin: parent.origin.clone(),
        target,
        snapshot,
        parent_run: Some(id.into()),
        parent_step: Some(step.into()),
    };
    // Render before showing a preview, using the same inputs as graph materialization.
    if kind == RunKind::Workflow {
        declared_swarms(&spec, &spec.request_id)?;
    }
    Ok(spec)
}
pub(crate) fn declared_swarms(spec: &RunSpec, id: &str) -> Result<Vec<RunSpec>> {
    let mut children = Vec::new();
    if spec.kind == RunKind::Workflow && spec.snapshot.get("swarm_binding").is_some() {
        let def: crate::workflow::WorkflowDef =
            serde_json::from_value(spec.snapshot["definition"].clone()).map_err(|_| denied())?;
        let inputs = crate::workflow::RunInputs {
            input: spec.snapshot["request"]["input"]
                .as_str()
                .or(spec.snapshot["input"].as_str())
                .unwrap_or_default()
                .into(),
            args: serde_json::from_value(
                spec.snapshot["request"]
                    .get("args")
                    .cloned()
                    .unwrap_or(json!({})),
            )
            .map_err(|_| denied())?,
        };
        for step in def.steps {
            if let crate::workflow::WorkflowStepKind::Swarm { rounds, dispatches } = step.kind {
                let goal = crate::workflow::def::render_prompt(&step.prompt, &inputs);
                let child = pinned_child(
                    spec,
                    id,
                    &step.id,
                    ChildSpec::Swarm {
                        goal,
                        budget: if spec.parent_run.is_some() {
                            Budget::new(rounds, dispatches).bounded(
                                serde_json::from_value(spec.snapshot["budget"].clone())
                                    .map_err(|_| denied())?,
                            )
                        } else {
                            Budget::new(rounds, dispatches)
                        },
                    },
                )?;
                children.push(child);
            }
        }
    }
    Ok(children)
}
impl SqliteCoordTaskStore {
    pub(crate) async fn start_child(
        &self,
        parent_run_id: &str,
        parent_step: &str,
        child: ChildSpec,
    ) -> Result<LaunchDecision> {
        let parent = self.child_parent(parent_run_id).await?;
        let spec = pinned_child(&parent, parent_run_id, parent_step, child)?;
        if let Some(receipt) = self.record_launch(&spec, LaunchAction::Prepare).await? {
            return Ok(LaunchDecision::Started(receipt));
        }
        if spec.kind == RunKind::Swarm {
            return Ok(LaunchDecision::Started(
                self.commit_run(&spec, vec![]).await?,
            ));
        }
        let manifest: WorkflowManifest =
            serde_json::from_value(spec.snapshot["manifest"].clone()).map_err(|_| denied())?;
        let inputs = workflow::RunInputs {
            input: spec.snapshot["input"]
                .as_str()
                .ok_or_else(denied)?
                .to_string(),
            args: Default::default(),
        };
        let ctx = spec.origin.reply_to.as_ref().and_then(|v| {
            Some(workflow::ClarifyContext {
                channel_id: v["channel_id"].as_str()?.into(),
                conversation_id: v["conversation_id"].as_str()?.into(),
                session_key: spec.origin.session.clone(),
            })
        });
        let mat = workflow::compile::materialize_bound(
            &manifest.to_def(),
            &inputs,
            team(&spec.target).unwrap_or_default(),
            self,
            ctx.as_ref(),
            Some(&manifest.step_pins()),
            None,
            Some(&spec.origin.session),
            Some(spec.clone()),
        )
        .await?;
        Ok(LaunchDecision::Started(RunReceipt {
            request_id: spec.request_id.clone(),
            run_id: mat.run_id,
            task_ids: mat.task_ids,
        }))
    }
    pub(crate) async fn advance_children(&self, teams: bool) -> Result<()> {
        for spec in self.ready_children().await? {
            if !teams && team(&spec.target).is_some() {
                continue;
            }
            if let Err(error) = self.start_approved_child(&spec).await {
                tracing::warn!(%error,parent=?spec.parent_run,step=?spec.parent_step,"Child launch failed");
                if matches!(error, AlephError::InvalidConfig { .. }) {
                    self.fail_child_start(&spec, &error.to_string()).await?;
                }
            }
        }
        Ok(())
    }
    async fn start_approved_child(&self, spec: &RunSpec) -> Result<()> {
        let budget =
            serde_json::from_value(spec.snapshot["budget"].clone()).map_err(|_| denied())?;
        let child = match spec.kind {
            RunKind::Swarm => ChildSpec::Swarm {
                goal: spec.snapshot["goal"].as_str().ok_or_else(denied)?.into(),
                budget,
            },
            RunKind::Workflow => ChildSpec::Workflow {
                approval_version: spec.snapshot["approval_version"].as_u64(),
                manifest: serde_json::from_value(spec.snapshot["manifest"].clone())
                    .map_err(|_| denied())?,
                input: spec.snapshot["input"].as_str().ok_or_else(denied)?.into(),
                budget,
            },
        };
        self.start_child(
            spec.parent_run.as_deref().ok_or_else(denied)?,
            spec.parent_step.as_deref().ok_or_else(denied)?,
            child,
        )
        .await?;
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use serde_json::json;
    #[test]
    fn nested_runs_stay_in_scope() {
        let def: crate::workflow::WorkflowDef = serde_json::from_value(json!({"name":"report","binding":"roles","steps":[{"id":"a","kind":{"swarm":{"rounds":8,"dispatches":8}},"prompt":"research {{input}}"}]})).unwrap();
        def.validate().unwrap();
    }
    async fn two_workflows() -> (
        super::SqliteCoordTaskStore,
        Vec<crate::workflow::compile::MaterializedWorkflow>,
    ) {
        use super::*;
        let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let def:workflow::WorkflowDef=serde_json::from_value(json!({"name":"same","steps":[{"id":"a","kind":{"swarm":{"rounds":2,"dispatches":2}},"prompt":"investigate"},{"id":"next","agent":"coder","prompt":"then","depends_on":["a"]}]})).unwrap();
        let manifest = WorkflowManifest::from_def(&def);
        let wire = workflow::render_workflow_js(&manifest);
        assert_eq!(
            workflow::parse_workflow_js(&wire).unwrap().manifest,
            manifest
        );
        let mut runs = Vec::new();
        for request in ["first", "second"] {
            let target = RunTarget::Team {
                team_id: "t".into(),
                members: [("coder".into(), "role".into())].into(),
            };
            let spec = RunSpec {
                kind: RunKind::Workflow,
                origin: RunOrigin {
                    user: "u".into(),
                    session: "s".into(),
                    project: None,
                    reply_to: None,
                },
                target: target.clone(),
                request_id: request.into(),
                authorization_digest: request.into(),
                snapshot: json!({"launch_version":1,"definition":def,"swarm_binding":{"launch_version":1,"coordinator":"lead"},"swarm_target":target}),
                parent_run: None,
                parent_step: None,
            };
            let mut wrong = spec.clone();
            wrong.snapshot["swarm_target"]["team"]["team_id"] = json!("wrong");
            assert!(pinned_child(
                &wrong,
                "id",
                "a",
                ChildSpec::Swarm {
                    goal: "investigate".into(),
                    budget: Budget::default()
                }
            )
            .is_err());
            store
                .record_launch(&spec, LaunchAction::Prepare)
                .await
                .unwrap();
            let mat = workflow::compile::materialize_bound(
                &def,
                &workflow::RunInputs {
                    input: String::new(),
                    args: Default::default(),
                },
                "t",
                &store,
                None,
                None,
                None,
                Some("s"),
                Some(spec),
            )
            .await
            .unwrap();
            runs.push(mat);
        }
        (store, runs)
    }
    #[tokio::test]
    async fn nested_runs_stay_in_scope_pause_after_selection() {
        use crate::tasks::coordination::{CoordTaskStore, TaskControl};
        let (store, runs) = two_workflows().await;
        let selected = store.ready_children().await.unwrap();
        let spec = selected
            .iter()
            .find(|s| s.parent_run.as_ref() == Some(&runs[0].run_id))
            .unwrap();
        let task = &runs[0].task_ids[0];
        store.control_task(task, TaskControl::Pause).await.unwrap();
        let error = store.start_approved_child(spec).await.unwrap_err();
        // A stale permanent error must also recheck the current parent state.
        store
            .fail_child_start(spec, &error.to_string())
            .await
            .unwrap();
        store.advance_children(true).await.unwrap();
        let other = store.next_decision().await.unwrap().unwrap();
        assert_eq!(other.spec.parent_run.as_ref(), Some(&runs[1].run_id));
        assert!(store.next_decision().await.unwrap().is_none());
        // The short-lived prepare receipt can expire during a long pause.
        store.connection_handle().lock().await.execute(
            "UPDATE coord_launch_requests SET expires_at=0 WHERE request_id=?1 AND state='pending'",
            [&spec.request_id],
        ).unwrap();
        store.control_task(task, TaskControl::Resume).await.unwrap();
        assert_eq!(store.ready_children().await.unwrap(), vec![spec.clone()]);
        assert!(!matches!(
            error,
            crate::error::AlephError::InvalidConfig { .. }
        ));
        for _ in 0..2 {
            store.advance_children(true).await.unwrap();
        }
        let resumed = store.next_decision().await.unwrap().unwrap();
        assert_eq!(&resumed.spec, spec);
        assert!(store.next_decision().await.unwrap().is_none());
        store.fail_child_start(spec, "late").await.unwrap();
        assert_eq!(
            store.swarm_snapshot(&resumed.run_id).await.unwrap().state,
            "deciding"
        );
    }
    #[tokio::test]
    async fn nested_runs_stay_in_scope_same_names_and_failure() {
        use super::*;
        use crate::tasks::coordination::{CoordTaskStatus, CoordTaskUpdate, TaskControl};
        let (store, runs) = two_workflows().await;
        store.advance_children(true).await.unwrap();
        let first = store.next_decision().await.unwrap().unwrap();
        let second = store.next_decision().await.unwrap().unwrap();
        assert_ne!(first.spec.parent_run, second.spec.parent_run);
        for s in [&first, &second] {
            assert_eq!(s.spec.parent_step.as_deref(), Some("a"));
            assert!(runs
                .iter()
                .any(|r| Some(&r.run_id) == s.spec.parent_run.as_ref()));
        }
        let run = |s: &crate::swarm::Snapshot| {
            runs.iter()
                .find(|r| Some(&r.run_id) == s.spec.parent_run.as_ref())
                .unwrap()
        };
        let task = &run(&first).task_ids[0];
        store.control_task(task, TaskControl::Pause).await.unwrap();
        assert_ne!(
            store.swarm_snapshot(&first.run_id).await.unwrap().state,
            "deciding"
        );
        assert!(store.next_decision().await.unwrap().is_none());
        store.control_task(task, TaskControl::Resume).await.unwrap();
        assert_eq!(
            store.next_decision().await.unwrap().unwrap().run_id,
            first.run_id
        );
        store
            .update_task(
                task,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Cancelled),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
        assert_eq!(
            store.swarm_snapshot(&first.run_id).await.unwrap().state,
            "cancelled"
        );
        assert_eq!(
            store.swarm_snapshot(&second.run_id).await.unwrap().state,
            "deciding"
        );
        store.wait_for_budget(&second.run_id, None).await.unwrap();
        store
            .control_swarm(&VerifiedControl {
                origin: second.spec.origin.clone(),
                access: Value::Null,
                request: "end".into(),
                id: second.run_id.clone(),
                action: Control::Budget(BudgetDecision::Finish),
            })
            .await
            .unwrap();
        store.advance_children(true).await.unwrap();
        assert_eq!(
            store
                .get_task(&run(&second).task_ids[0])
                .await
                .unwrap()
                .unwrap()
                .status,
            CoordTaskStatus::Failed
        );
        assert_eq!(
            store
                .get_task(&run(&second).task_ids[1])
                .await
                .unwrap()
                .unwrap()
                .status,
            CoordTaskStatus::Unsatisfiable
        );
    }

    #[test]
    fn nested_runs_stay_in_scope_preflight_rendered_goal() {
        use super::*;
        let parent = RunSpec {
            kind: RunKind::Swarm,
            target: RunTarget::Team {
                team_id: "t".into(),
                members: Default::default(),
            },
            origin: RunOrigin {
                user: "u".into(),
                session: "s".into(),
                project: None,
                reply_to: None,
            },
            request_id: "r".into(),
            authorization_digest: "proof".into(),
            snapshot: json!({"goal":"compare"}),
            parent_run: None,
            parent_step: None,
        };
        let def:workflow::WorkflowDef=serde_json::from_value(json!({"name":"fixed","steps":[{"id":"again","kind":{"swarm":{"rounds":2,"dispatches":2}},"prompt":"{input}"}]})).unwrap();
        let check = |goal: &str| {
            pinned_child(
                &parent,
                "p",
                "fixed",
                ChildSpec::Workflow {
                    approval_version: Some(1),
                    manifest: WorkflowManifest::from_def(&def),
                    input: goal.into(),
                    budget: Budget::default(),
                },
            )
        };
        assert!(check("different").is_ok());
        assert!(check("compare").is_err());
    }
}
