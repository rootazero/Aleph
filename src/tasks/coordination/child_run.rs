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
    Ok(RunSpec {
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
    })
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
            run_id: mat.run_id,
            task_ids: mat.task_ids,
        }))
    }
    pub(crate) async fn advance_children(&self, teams: bool) -> Result<()> {
        for spec in self.ready_children().await? {
            if !teams && team(&spec.target).is_some() {
                continue;
            }
            let budget =
                serde_json::from_value(spec.snapshot["budget"].clone()).map_err(|_| denied())?;
            let child = match spec.kind {
                RunKind::Swarm => ChildSpec::Swarm {
                    goal: spec.snapshot["goal"].as_str().ok_or_else(denied)?.into(),
                    budget,
                },
                RunKind::Workflow => ChildSpec::Workflow {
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
        }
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
    #[tokio::test]
    async fn nested_runs_stay_in_scope_same_names_and_failure() {
        use super::*;
        use crate::tasks::coordination::{CoordTaskStatus, CoordTaskUpdate, TaskControl};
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
}
