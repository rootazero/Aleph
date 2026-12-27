//! Resolve the member roster and execute registered agents or ACP sessions.

pub(crate) mod authority;
use super::handoff::build_handoff_context;
use super::runner::{execute_member_task, MemberDispatchTarget, MemberRunOutcome};
use crate::gateway::execution_engine::TaskMode;
use crate::sync_primitives::Arc;
pub use crate::tasks::coordination::scheduler::{
    is_dispatcher_managed, is_zombie, orphan_reset_status, select_schedulable,
    MANAGED_BY_DISPATCHER, MANAGED_BY_KEY,
};
use crate::tasks::coordination::{scheduler::TaskScheduler, ClaimedTask};
use crate::teams::artifacts::{ArtifactType, NewArtifact, TaskStatus};
use crate::teams::context::InboxContextProvider;
use crate::teams::types::TeamMemberKind;
use crate::teams::TeamStore;
#[cfg(test)]
pub(in crate::teams::dispatcher) use authority::spawn_under_authority;

fn queued_task_mode(metadata: &serde_json::Value) -> crate::error::Result<TaskMode> {
    Ok(TaskMode {
        declared: crate::tasks::coordination::task_execution_mode(metadata)?,
        inherited: None,
    })
}

pub(crate) struct PreparedMember {
    target: MemberDispatchTarget,
    teams: Arc<dyn TeamStore>,
}

pub(crate) async fn member_run(
    store: &dyn crate::session::SessionEventStore,
    owner: &str,
    task: &str,
    prior: &str,
) -> Option<crate::session::reduction::RunReduction> {
    use crate::session::{events::SessionEvent, reduction::reduce_recovery_run};

    let session = crate::routing::session_key::SessionKey::task(
        owner,
        crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
        task,
    );
    let mut history = store.load_recovery_events(&session).await.ok()?;
    if history.history_gap {
        return None;
    }
    // The scheduler may already have closed the interrupted marker. Read the
    // original attempt only, including its last confirmed transport change.
    let start = history.events.iter().rposition(
        |row| matches!(&row.event, SessionEvent::RunStarted { run_id, .. } if run_id == prior),
    )?;
    let end = history
        .events
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, row)| {
            matches!(
                &row.event,
                SessionEvent::RunFinished { .. } | SessionEvent::RunStarted { .. }
            )
        })
        .map(|(i, _)| i)
        .unwrap_or(history.events.len());
    history.events.truncate(end);
    let run = reduce_recovery_run(&history).ok()?;
    if !run.contradictions.is_empty() || run.open_run.as_ref()?.run_id != prior {
        return None;
    }
    Some(run)
}

async fn interrupted_member(
    owner: &str,
    task: &str,
    prior: &str,
) -> Option<(
    crate::gateway::model_override::ModelOverride,
    crate::session::events::RunEnvelopeSnapshot,
)> {
    use crate::providers::session_model_handle::{
        pinnable_providers, validate_persisted_model, SessionModelPref,
    };
    let store = crate::session::store::global_session_event_store()?;
    let run = member_run(store.as_ref(), owner, task, prior).await?;
    if !run.dangling.is_empty() || run.unverified_tool_error {
        return None;
    }
    let env = run.open_run?.envelope?;
    if !env.valid_settings() {
        return None;
    }
    let selected =
        crate::gateway::resume_coordinator::snapshot_model(pinnable_providers().as_ref(), &env)?;
    let pref = SessionModelPref {
        provider: env.model_provider.clone(),
        model: env.model.clone()?,
    };
    if validate_persisted_model(&pref).ok()? != pref {
        return None;
    }
    Some((selected, env))
}

impl TaskScheduler {
    pub(crate) async fn prepare_member(
        &self,
        teams: &Arc<dyn TeamStore>,
        team_id: &str,
        owner: &str,
    ) -> Result<PreparedMember, String> {
        let members = teams
            .get_members(team_id)
            .await
            .map_err(|e| format!("team_store.get_members failed: {e}"))?;
        let member = members
            .iter()
            .find(|m| m.agent_id == owner)
            .ok_or_else(|| format!("owner '{owner}' is not a member of team '{team_id}'"))?;

        let target = match member.kind {
            TeamMemberKind::Agent => {
                if self.context.agent_registry().get(owner).await.is_none() {
                    return Err(format!("Owner agent '{owner}' not found in registry"));
                }
                Ok(MemberDispatchTarget::Agent {
                    agent_id: owner.to_string(),
                })
            }
            TeamMemberKind::AcpSession => {
                MemberDispatchTarget::from_member(member).ok_or_else(|| {
                    format!(
                        "ACP member '{owner}' is missing required routing fields (harness_id/cwd)"
                    )
                })
            }
        }?;
        Ok(PreparedMember {
            target,
            teams: teams.clone(),
        })
    }

    pub(crate) async fn execute_prepared_member(
        &self,
        task: &ClaimedTask,
        owner: &str,
        prepared: PreparedMember,
        timeout_secs: u64,
        completion: &tokio_util::task::TaskTracker,
    ) -> Option<MemberRunOutcome> {
        let PreparedMember { target, teams } = prepared;
        let task_id = task.id.clone();
        let team_id = task.team_id.clone().unwrap_or_default();

        let mut task_mode = match queued_task_mode(&task.metadata) {
            Ok(mode) => mode,
            Err(error) => {
                self.fail_claim(task, &error.to_string()).await;
                return None;
            }
        };

        // Assemble the deterministic handoff context for the member.
        let inbox: Option<&dyn InboxContextProvider> = self
            .inbox_provider
            .as_deref()
            .map(|p| p as &dyn InboxContextProvider);
        let input = build_handoff_context(
            &self.coord_store,
            &teams,
            self.artifact_store.as_ref(),
            inbox,
            task,
        )
        .await;

        // ACP members never get a per-task worktree — the external CLI
        // process owns its own cwd. Only in-process agents benefit from
        // git worktree isolation.
        let isolate = matches!(target, MemberDispatchTarget::Agent { .. });
        // A workflow step may pin its member run to a specific model; plain team
        // tasks carry no such key, so this is `None` and the run keeps its
        // default model.
        let mut model_override = crate::workflow::workflow_model_override(&task.metadata);
        // Same contract for the per-step reasoning-effort override: stamped by
        // `workflow::materialize`, normalised here, delivered to the member run
        // as its `think_level` metadata. Absent → session default depth.
        let mut settings =
            crate::workflow::workflow_effort_think_level(&task.metadata).map(|level| {
                crate::session::events::RunEnvelopeSnapshot::from_knobs(
                    None,
                    None,
                    Some(level),
                    None,
                )
            });
        // Tree budget (autonomous dispatch): if the task carries an
        // `origin_session` anchor (stamped by the creating tool while it had a
        // live turn context) and this is an in-process member (ACP runs accrue
        // no SessionStore tokens), enroll the child run into the creating
        // session's goal tree budget. Account-ONLY — there is no model turn here
        // to receive a refusal, so the leader's own pursuit budget still stops
        // the tree at its continuation hook; this only makes the autonomous
        // child's spend visible to that accounting. Best-effort.
        let unavailable = || {
            Some(MemberRunOutcome {
                status: super::runner::MemberRunStatus::Unconfirmed,
                reply: None,
                error: Some("Interrupted member binding unavailable or changed".into()),
            })
        };
        match self.coord_store.interrupted_dispatch(task).await {
            Err(_) => return unavailable(),
            Ok(Some(prior)) => {
                if !isolate {
                    return unavailable();
                }
                let Some((selected, env)) = interrupted_member(owner, &task_id, &prior).await
                else {
                    return unavailable();
                };
                if let Some(mode) = env.session_mode.as_deref() {
                    let Some(mode) = crate::config::types::policies::SessionMode::from_id(mode)
                    else {
                        return unavailable();
                    };
                    if task_mode.declared.is_some_and(|declared| declared != mode) {
                        return unavailable();
                    }
                    task_mode.inherited = Some(mode);
                }
                model_override = Some(selected);
                settings = Some(env);
            }
            Ok(None) => {}
        }
        match self.coord_store.begin_dispatch(task).await {
            Ok(true) => (),
            Ok(false) => return None,
            Err(error) => {
                tracing::warn!(%error, %task_id, "Could not mark member dispatch");
                return None;
            }
        }
        if isolate {
            if let Some(origin) =
                crate::gateway::goal_budget::origin_session_from_metadata(&task.metadata)
            {
                let child_key = crate::gateway::router::SessionKey::task(
                    owner,
                    crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
                    &task_id,
                );
                let _ = crate::gateway::goal_budget::check_and_enroll_delegation(
                    self.context.session_store(),
                    &origin,
                    &child_key,
                    false,
                )
                .await;
            }
        }

        let outcome = execute_member_task(
            &self.context,
            &target,
            &team_id,
            &task_id,
            input,
            task.claim_id().as_str().to_owned(),
            timeout_secs,
            Some((
                self.projects.as_ref(),
                crate::gateway::goal_budget::origin_session_from_metadata(&task.metadata),
            )),
            model_override,
            settings,
            task_mode,
            Some(completion),
        )
        .await;
        Some(outcome)
    }

    pub(crate) async fn persist_artifact(
        &self,
        task_id: &str,
        agent_id: &str,
        subject: &str,
        content: &str,
    ) {
        let Some(store) = &self.artifact_store else {
            return;
        };
        if let Err(e) = store
            .create_artifact(NewArtifact {
                task_id: task_id.to_string(),
                agent_id: agent_id.to_string(),
                artifact_type: ArtifactType::Report,
                title: format!("Task result: {subject}"),
                content: content.to_string(),
                metadata: serde_json::Value::Null,
                status: TaskStatus::Completed,
                blocked_by: vec![],
                assignee: None,
                priority: 0,
            })
            .await
        {
            tracing::warn!(task_id = %task_id, error = %e, "dispatcher: persist_artifact create_artifact failed");
        }
    }
}

#[cfg(test)]
mod mode_tests {
    use super::*;
    use crate::config::types::policies::SessionMode;
    use crate::tools::turn_context::TURN_SESSION_MODE;
    use serde_json::json;

    #[tokio::test]
    async fn queued_does_not_inherit_creator() {
        let mut metadata = json!({
            "origin_session": "leader", "session_mode": "code",
            "inherited_session_mode": "work", "task_execution_mode": "work"
        });
        let mode = TURN_SESSION_MODE
            .scope(SessionMode::Code, async { queued_task_mode(&metadata) })
            .await
            .unwrap();
        assert_eq!(mode, TaskMode::default());
        metadata["execution_mode"] = json!("design");
        let mode = queued_task_mode(&metadata).unwrap();
        assert_eq!(mode.declared, Some(SessionMode::Design));
        assert_eq!(mode.inherited, None);
        metadata["execution_mode"] = json!("auto");
        assert!(queued_task_mode(&metadata).is_err());
    }
}
