//! Scheduling logic for the `TeamDispatcher`.
//!
//! `dispatch_once` is the single tick of the dumb loop: reconcile stale state,
//! select schedulable tasks, claim and launch them. It contains **no
//! reasoning** — task decomposition and routing are the leader LLM's job
//! (done via `task_create`); this only drives the DAG mechanically.

mod authority;
mod failure;
mod reclaim;
mod select;
mod settle;

// Production launches only through `authority::AuthorizedLaunch`; the carrier
// primitive is re-exported for `runner.rs`'s N1 test.
#[cfg(test)]
pub(in crate::teams::dispatcher) use authority::spawn_under_authority;
pub use select::{
    is_dispatcher_managed, is_zombie, orphan_reset_status, select_schedulable,
    MANAGED_BY_DISPATCHER, MANAGED_BY_KEY,
};

use std::collections::HashMap;
use std::panic::AssertUnwindSafe;

use tokio::sync::OwnedSemaphorePermit;

use futures::FutureExt;

use super::handoff::build_handoff_context;
use super::runner::{execute_member_task, MemberDispatchTarget, MemberRunStatus};
use super::TeamDispatcher;
use crate::gateway::execution_engine::TaskMode;
use crate::sync_primitives::Arc;
use crate::tasks::coordination::retry::is_retry_eligible;
use crate::tasks::coordination::timeout::effective_timeout_secs;
use crate::tasks::coordination::{
    ClaimedTask, CoordTask, CoordTaskFilter, CoordTaskStatus, CoordTaskUpdate, ScheduledClaim,
    ScheduledRunOutcome, SettlementDisposition,
};
use crate::teams::artifacts::{ArtifactType, NewArtifact, TaskStatus};
use crate::teams::context::InboxContextProvider;
use crate::teams::types::TeamMemberKind;

fn queued_task_mode(metadata: &serde_json::Value) -> crate::error::Result<TaskMode> {
    Ok(TaskMode {
        declared: crate::tasks::coordination::task_execution_mode(metadata)?,
        inherited: None,
    })
}

impl TeamDispatcher {
    /// One scheduling tick: reconcile, select, claim, launch.
    pub(crate) async fn dispatch_once(self: &Arc<Self>) {
        // 1. Release locks held longer than the TTL (crashed-runner safety net).
        if let Err(e) = self
            .coord_store
            .release_stale_locks(self.config.lock_ttl_secs)
            .await
        {
            tracing::warn!(error = %e, "dispatcher: release_stale_locks failed");
        }

        // 2a. Force-fail zombie tasks first — they've already exhausted their
        //     budget and would otherwise be looped back to Pending below.
        //     Order matters: zombie detection inspects `started_at` directly,
        //     so it must run before reclaim_orphaned resets it.
        self.reclaim_zombies().await;

        // 2b. Reclaim orphaned in-progress tasks (restart reconciliation).
        self.reclaim_orphaned().await;

        // 2c. Surface tasks silently stalled awaiting lead review. Non-
        //     destructive: warns only, never advances the verdict (R7 — the
        //     approve/reject call is the lead LLM's, not the dispatcher's).
        self.warn_stale_reviews().await;

        // 2d. Push the terminal summary of any freshly-settled workflow run
        //     to its origin channel (R5 — the launching user hears the end of
        //     an autonomous run instead of polling `status`). Once-only via
        //     in-process claim + durable `workflow_notified` marker.
        self.notify_settled_workflow_runs().await;

        // 2e. Reset clarify tasks stranded Paused by a crash between park and
        //     delivery back to Pending so their question is re-delivered
        //     (runs before step 3, so re-delivery can happen this very tick).
        self.redeliver_stalled_clarify().await;

        // 2h. Fail clarify questions that were delivered but never answered
        //     past the grace window — the no-answer twin of 2e. Without this
        //     a user who walks away leaves a workflow run parked forever with
        //     its dependents stuck in `Blocked`; runs after 2e so a row that
        //     gets re-delivered (and therefore has its delivery stamp reset)
        //     is not also failed in the same tick.
        self.fail_unanswered_clarify().await;

        // 2f. Close `running` run rows whose worker is gone (keyed on the
        //     runs table, not task status — the only pass that can see
        //     cancel-then-crash orphans on already-terminal tasks).
        self.abandon_orphaned_runs().await;

        // 2g. Stop the member runs of tasks that went terminal mid-flight.
        //     `cancel` on either tool face can only write the task row; this
        //     is the single place that can reach the live run behind it, so
        //     every present and future cancel surface inherits the effect.
        self.cancel_runs_of_terminal_tasks().await;

        // 3. List schedulable pending tasks. `derive_status` already excludes
        //    tasks with unsatisfied dependencies (those report as Blocked).
        let available = self.semaphore.available_permits();
        let pending = match self
            .coord_store
            .list_tasks(CoordTaskFilter {
                status: Some(CoordTaskStatus::Pending),
                ..Default::default()
            })
            .await
        {
            Ok(t) => t,
            Err(e) => {
                tracing::warn!(error = %e, "dispatcher: list_tasks failed");
                return;
            }
        };

        // Retry-backoff gate (orthogonal to the fairness selection below): a task
        // re-dispatched after a failure carries a `retry_not_before` deadline in
        // its metadata; skip it until that deadline elapses so a transient
        // failure can clear before the next attempt. Tasks that never failed have
        // no deadline and pass through untouched.
        let now = Self::now_epoch();
        let is_collect = |task: &CoordTask| {
            task.owner.as_deref() == Some(crate::workflow::COLLECT_OWNER)
                && task
                    .metadata
                    .get(crate::workflow::COLLECT_META_KEY)
                    .is_some()
        };
        let (internal, agents): (Vec<_>, Vec<_>) = pending
            .into_iter()
            .filter(|t| is_retry_eligible(&t.metadata, now))
            .partition(|task| crate::workflow::clarify::is_clarify_task(task) || is_collect(task));

        let running_snapshot: HashMap<String, String> = self
            .running
            .lock()
            .await
            .iter()
            .map(|(id, (owner, _))| (id.clone(), owner.clone()))
            .collect();
        // Internal steps still pass the scheduling and authority gates, even at capacity.
        let mut selected =
            select_schedulable(&internal, &running_snapshot, internal.len(), usize::MAX);
        selected.extend(select_schedulable(
            &agents,
            &running_snapshot,
            available,
            self.config.max_per_owner,
        ));

        // 4. Claim + launch each selected task.
        for task in selected {
            let workflow = task.metadata.get("workflow_run_id").is_some();
            if workflow
                && self.runtime.get().is_some_and(|runtime| {
                    !runtime.upgrade().is_some_and(|r| r.workflow_available())
                })
            {
                continue;
            }
            // Fire-time authority (round 11, N1). Resolved BEFORE the claim so
            // a refused or unknown task never takes the lock or a run record,
            // and before the clarify branch so a refused author's workflow
            // does not keep sending questions under a revoked principal:
            // Unknown leaves it Pending for the next tick (R-a), Refused parks
            // it Paused with the reason and the person checked. The returned
            // launch is the only way to start the member run below.
            let Some(launch) = authority::authorize_claim(
                |subject| crate::scope::authority::resolve(&subject),
                self.team_store.as_ref(),
                self.context.session_store().as_ref(),
                self.coord_store.as_ref(),
                &task,
            )
            .await
            else {
                continue;
            };

            // Clarify steps are not agent runs: deliver the question to the
            // user's channel and park the task awaiting their reply. They take
            // no worker slot and skip owner resolution (the owner is a sentinel,
            // not a team member). See [`super::clarify`].
            if crate::workflow::clarify::is_clarify_task(&task) {
                self.handle_clarify_task(&task).await;
                continue;
            }

            if is_collect(&task) {
                self.collect_workflow(&task).await;
                continue;
            }

            let permit = match Arc::clone(&self.semaphore).try_acquire_owned() {
                Ok(p) => p,
                Err(_) => break, // concurrency cap reached
            };

            let owner = match &task.owner {
                Some(o) => o.clone(),
                None => continue, // unreachable: select_schedulable requires an owner
            };

            // Resolve the owner against the team's member roster so we
            // know whether to route in-process (Agent) or via ACP. A
            // task with no team_id or an unknown owner is a configuration
            // error and force-fails the task — never silently stalls.
            let dispatch_target = match self.resolve_dispatch_target(&task, &owner).await {
                Ok(t) => t,
                Err(reason) => {
                    self.fail_task(&task, &reason).await;
                    continue;
                }
            };

            let task = match self
                .coord_store
                .claim_scheduled_task(&task, ScheduledClaim::Run)
                .await
            {
                Ok(Some(claimed)) => claimed,
                Ok(None) => continue,
                Err(error) => {
                    tracing::warn!(task_id = %task.id, %error, "dispatcher: task claim failed");
                    continue;
                }
            };

            let claim_id = task.claim_id().clone();
            self.running
                .lock()
                .await
                .insert(task.id.clone(), (owner.clone(), claim_id.clone()));
            let task_id = task.id.clone();
            let dispatcher = Arc::clone(self);
            let attempt = (task_id.clone(), claim_id.clone());
            let completion = tokio_util::task::TaskTracker::new();
            let execution = completion.clone();
            let child = launch.spawn(completion.track_future(async move {
                let result = AssertUnwindSafe(dispatcher.run_task(
                    task,
                    owner,
                    dispatch_target,
                    permit,
                    &execution,
                ))
                .catch_unwind()
                .await;
                if let Err(panic) = result {
                    tracing::error!(%task_id, ?panic, "dispatcher run_task panicked");
                }
                let mut running = dispatcher.running.lock().await;
                if running.get(&task_id).is_some_and(|(_, id)| id == &claim_id) {
                    running.remove(&task_id);
                }
                drop(running);
                dispatcher.signal();
            }));
            self.track(workflow, Some(attempt), completion, child);
        }
    }

    async fn collect_workflow(&self, task: &CoordTask) {
        use crate::tasks::coordination::acceptance::tolerate_failed_deps;
        use crate::workflow::{WORKFLOW_RUN_ID_KEY, WORKFLOW_STEP_KEY};
        let Some(mut meta) = crate::workflow::collect::collect_task_meta(&task.metadata) else {
            self.fail_task(task, "invalid collect metadata").await;
            return;
        };
        let Some(run) = task.metadata[WORKFLOW_RUN_ID_KEY]
            .as_str()
            .filter(|id| !id.is_empty())
        else {
            self.fail_task(task, "missing collect workflow run").await;
            return;
        };
        // The same deterministic IDs are used by the atomic graph commit.
        fn bound_step<'a>(row: &'a CoordTask, run: &str) -> Option<&'a str> {
            row.metadata[WORKFLOW_STEP_KEY].as_str().filter(|step| {
                !step.is_empty()
                    && crate::tasks::coordination::store::workflow_task_id(run, step) == row.id
            })
        }
        if bound_step(task, run).is_none() || meta.collect_from.is_empty() {
            self.fail_task(task, "invalid collect workflow step").await;
            return;
        }
        let mut outputs = std::collections::BTreeMap::new();
        for id in &task.dependencies {
            let source = match self.coord_store.get_task(id).await {
                Ok(Some(source)) => source,
                Ok(None) => {
                    self.fail_task(task, "missing collect source").await;
                    return;
                }
                Err(error) => {
                    tracing::warn!(%error, task_id=%task.id, "collect source unreadable; left pending");
                    return;
                }
            };
            if source.team_id != task.team_id
                || source.metadata[WORKFLOW_RUN_ID_KEY].as_str() != Some(run)
            {
                self.fail_task(task, "collect source outside workflow run")
                    .await;
                return;
            }
            let Some(step) = bound_step(&source, run).map(str::to_owned) else {
                self.fail_task(task, "invalid collect source step").await;
                return;
            };
            match source.status {
                CoordTaskStatus::Completed => {
                    if let Some(output) = source.result {
                        outputs.insert(step, output);
                    }
                }
                CoordTaskStatus::Failed | CoordTaskStatus::Cancelled
                    if tolerate_failed_deps(&task.metadata) =>
                {
                    meta.collect_from.retain(|id| id != &step);
                }
                CoordTaskStatus::Skipped => {}
                _ => return,
            }
        }
        let result = match meta.reduce_outputs(&outputs) {
            Ok(result) => result,
            Err(error) => {
                self.fail_task(task, &error.to_string()).await;
                return;
            }
        };
        let update = CoordTaskUpdate {
            status: Some(select::completion_status(task)),
            result: Some(result),
            ..Default::default()
        };
        match self.coord_store.update_task_if_current(task, update).await {
            Ok(Some(_)) => self.signal(),
            Ok(None) => {}
            Err(error) => tracing::warn!(%error, task_id=%task.id, "collect settlement failed"),
        }
    }

    /// Resolve a task's `owner` string to a [`MemberDispatchTarget`].
    ///
    /// - For an `Agent` kind we re-check the registry so missing in-process
    ///   agents still fail fast (preserving the pre-A2 behaviour).
    /// - For an `AcpSession` kind we trust the `team_members` row and skip
    ///   the registry check entirely — the ACP runner validates the
    ///   harness id when it tries to spawn.
    /// - Missing team or member rows surface as a fail-task reason so the
    ///   task does not loop forever.
    async fn resolve_dispatch_target(
        &self,
        task: &CoordTask,
        owner: &str,
    ) -> Result<MemberDispatchTarget, String> {
        let team_id = task
            .team_id
            .as_deref()
            .ok_or_else(|| format!("task '{}' has no team_id", task.id))?;

        let members = self
            .team_store
            .get_members(team_id)
            .await
            .map_err(|e| format!("team_store.get_members failed: {e}"))?;
        let member = members
            .iter()
            .find(|m| m.agent_id == owner)
            .ok_or_else(|| format!("owner '{owner}' is not a member of team '{team_id}'"))?;

        match member.kind {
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
        }
    }

    /// Wall-clock helper — extracted so tests can substitute a fixed value
    /// instead of `chrono::Utc::now()` if ever needed.
    pub(super) fn now_epoch() -> u64 {
        chrono::Utc::now().timestamp().max(0) as u64
    }

    /// Run one claimed task end-to-end, then signal the next tick.
    async fn run_task(
        &self,
        task: ClaimedTask,
        owner: String,
        target: MemberDispatchTarget,
        _permit: OwnedSemaphorePermit,
        completion: &tokio_util::task::TaskTracker,
    ) {
        let task_id = task.id.clone();
        let team_id = task.team_id.clone().unwrap_or_default();

        let task_mode = match queued_task_mode(&task.metadata) {
            Ok(mode) => mode,
            Err(error) => {
                self.fail_claim(&task, &error.to_string()).await;
                return;
            }
        };

        // Assemble the deterministic handoff context for the member.
        let inbox: Option<&dyn InboxContextProvider> = self
            .inbox_provider
            .as_deref()
            .map(|p| p as &dyn InboxContextProvider);
        let input = build_handoff_context(
            &self.coord_store,
            &self.team_store,
            self.artifact_store.as_ref(),
            inbox,
            &task,
        )
        .await;

        // ACP members never get a per-task worktree — the external CLI
        // process owns its own cwd. Only in-process agents benefit from
        // git worktree isolation.
        let isolate = matches!(target, MemberDispatchTarget::Agent { .. });
        // A workflow step may pin its member run to a specific model; plain team
        // tasks carry no such key, so this is `None` and the run keeps its
        // default model.
        let model_override = crate::workflow::workflow_model_override(&task.metadata);
        // Same contract for the per-step reasoning-effort override: stamped by
        // `workflow::materialize`, normalised here, delivered to the member run
        // as its `think_level` metadata. Absent → session default depth.
        let think_level = crate::workflow::workflow_effort_think_level(&task.metadata)
            .map(|l| l.id().to_string());
        // A task may override the global single-attempt timeout via its metadata
        // (`timeout_secs`), so a deep research subtask and a quick formatting step
        // no longer share one budget. Absent → the configured global default.
        let timeout_secs = effective_timeout_secs(&task.metadata, self.config.task_timeout_secs);

        // Tree budget (autonomous dispatch): if the task carries an
        // `origin_session` anchor (stamped by the creating tool while it had a
        // live turn context) and this is an in-process member (ACP runs accrue
        // no SessionStore tokens), enroll the child run into the creating
        // session's goal tree budget. Account-ONLY — there is no model turn here
        // to receive a refusal, so the leader's own pursuit budget still stops
        // the tree at its continuation hook; this only makes the autonomous
        // child's spend visible to that accounting. Best-effort.
        if isolate {
            if let Some(origin) =
                crate::gateway::goal_budget::origin_session_from_metadata(&task.metadata)
            {
                let child_key = crate::gateway::router::SessionKey::task(
                    &owner,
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
            isolate.then_some(self.projects.as_ref()),
            model_override,
            think_level,
            task_mode,
            Some(completion),
        )
        .await;

        let status = outcome.status.run_status();
        let summary = outcome.reply.clone();
        let error = outcome.error.clone();
        let (update, backoff, artifact) = match outcome.status {
            MemberRunStatus::Completed => {
                use super::output_contract::SchemaOutcome;
                let reply = outcome.reply.unwrap_or_default();
                let (status, result) = match super::output_contract::validate_step_output(
                    &task, &reply,
                ) {
                    SchemaOutcome::NoSchema | SchemaOutcome::Pass | SchemaOutcome::Valid { .. } => {
                        (select::completion_status(&task), reply)
                    }
                    SchemaOutcome::InvalidJson { reason }
                    | SchemaOutcome::SchemaMismatch { reason } => {
                        tracing::warn!(%task_id, %reason, "dispatcher: workflow step output violates pinned schema");
                        (
                            CoordTaskStatus::Failed,
                            format!("output does not match schema: {reason}"),
                        )
                    }
                };
                let update = CoordTaskUpdate {
                    status: Some(status),
                    result: Some(result.clone()),
                    ..Default::default()
                };
                (update, 0, Some(result))
            }
            MemberRunStatus::Cancelled => (
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Cancelled),
                    result: Some(format!(
                        "cancelled: {}",
                        error.as_deref().unwrap_or("run cancelled")
                    )),
                    ..Default::default()
                },
                0,
                None,
            ),
            MemberRunStatus::Busy | MemberRunStatus::Failed | MemberRunStatus::Timeout => {
                let default_error = if outcome.status == MemberRunStatus::Busy {
                    "agent busy"
                } else {
                    "unknown error"
                };
                let (update, backoff) = self
                    .failed_run_update(&task, status, error.as_deref().unwrap_or(default_error))
                    .await;
                (update, backoff, None)
            }
        };
        let settled = self
            .coord_store
            .settle_scheduled_run(
                &task,
                ScheduledRunOutcome {
                    status,
                    summary,
                    error,
                    update,
                },
            )
            .await;
        match settled {
            Ok(SettlementDisposition::Stale) => {
                tracing::info!(%task_id, "dispatcher: attempt is no longer current")
            }
            Err(error) => tracing::warn!(%task_id, %error, "dispatcher: failed to settle attempt"),
            Ok(SettlementDisposition::Applied) => {
                if let Some(result) = artifact {
                    self.persist_artifact(&task_id, &owner, &task.subject, &result)
                        .await;
                }
                if backoff > 0 {
                    let signal = Arc::clone(&self.signal);
                    let completion = tokio_util::task::TaskTracker::new();
                    let timer = completion.spawn(async move {
                        tokio::time::sleep(std::time::Duration::from_secs(backoff)).await;
                        signal.notify_one();
                    });
                    self.track(
                        task.metadata.get("workflow_run_id").is_some(),
                        None,
                        completion,
                        timer,
                    );
                }
            }
        }
    }

    async fn persist_artifact(&self, task_id: &str, agent_id: &str, subject: &str, content: &str) {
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
