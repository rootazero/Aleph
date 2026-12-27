use super::*;
use crate::gateway::{
    channel::{ChannelId, OutboundMessage},
    execution_engine::{
        continuation_request, ExecutionError, TaskMode, CHANNEL_TOOL_PERMISSIONS_KEY,
    },
    goal_budget::{check_and_enroll_delegation, DelegationBudget},
};
use crate::tasks::coordination::{
    retry::{
        budget_failures_since, is_retry_eligible, jittered_backoff_secs, read_max_retries,
        read_retry_budget_reset_at, retry_decision, with_retry_not_before, RetryDecision,
        MAX_RETRIES_CEILING,
    },
    timeout::{effective_timeout_secs, TASK_TIMEOUT_CEILING_SECS},
    ClaimedTask, ScheduledClaim, ScheduledRunOutcome, SettlementDisposition, TaskMetadataUpdate,
    TaskRunStatus,
};
use crate::workflow::{
    clarify::{ClarifyTaskMeta, CLARIFY_DELIVERED_AT_KEY, CLARIFY_DELIVERY_PENDING_KEY},
    def::{render_prompt, CollectReduce, RunInputs},
};
use serde_json::json;

fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}

fn reduce(mode: CollectReduce, values: Vec<&str>) -> String {
    match mode {
        CollectReduce::Concat => values.join("\n\n"),
        CollectReduce::JsonArray => json!(values).to_string(),
        CollectReduce::First => values
            .into_iter()
            .find(|s| !s.is_empty())
            .unwrap_or_default()
            .to_owned(),
    }
}

fn upstream<'a>(
    step: &WorkflowStepDef,
    tasks: &HashMap<&str, &'a CoordTask>,
) -> Option<Vec<&'a str>> {
    let sources = if step.kind.is_collect() {
        &step.collect_from
    } else {
        &step.depends_on
    };
    sources
        .iter()
        .map(|id| {
            let t = tasks.get(id.as_str())?;
            (t.status.satisfies_dependency()
                || step.tolerate_failed_deps
                    && matches!(t.status, Status::Failed | Status::Cancelled))
            .then_some(t.result.as_deref().unwrap_or_default())
        })
        .collect()
}

impl WorkflowScheduler {
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn step(
        &self,
        task: &CoordTask,
        step: &WorkflowStepDef,
        tasks: &HashMap<&str, &CoordTask>,
        plan: &Snapshot,
        binding: &Binding,
        grant: &Granted,
        active: &mut HashMap<String, Active>,
    ) -> Result<usize> {
        let Some(inputs) = upstream(step, tasks) else {
            return Ok(0);
        };
        if task.status == Status::Pending && !is_retry_eligible(&task.metadata, now()) {
            return Ok(0);
        }
        let prompt = render_prompt(
            &step.prompt,
            &RunInputs {
                input: plan.input.clone(),
                args: plan.args.clone(),
            },
        );
        if step.is_clarify() {
            self.clarify(task, binding, step, prompt).await?;
            return Ok(0);
        }
        let pending_recovery = task.status != Status::InProgress
            && !step.kind.is_collect()
            && self.store.recovery_pending(&task.id).await?;
        let mut recovery_slot = if pending_recovery {
            let Ok(slot) = self.recovery_slots.clone().try_acquire_owned() else {
                return Ok(0);
            };
            Some(slot)
        } else {
            None
        };
        let claim = if task.status == Status::InProgress {
            SqliteCoordTaskStore::workflow_claim(task.clone())
        } else {
            self.store
                .claim_scoped(&task.scope, task, ScheduledClaim::Run)
                .await?
        };
        let Some(claim) = claim else { return Ok(0) };
        let dispatch = self.store.dispatch_ref(&claim).await?;
        if step.kind.is_collect() {
            Self::finish(
                &self.store,
                self.retries,
                &claim,
                &dispatch,
                step.review,
                Outcome::Success(reduce(step.reduce.unwrap_or_default(), inputs)),
            )
            .await?;
            return Ok(0);
        }
        let id = &dispatch.dispatch_id;
        let Some(_handoff) = self.capability.begin_handoff(id) else {
            return Ok(0);
        };
        let timeout =
            effective_timeout_secs(&claim.metadata, self.timeout.min(TASK_TIMEOUT_CEILING_SECS));
        let expired = claim
            .started_at
            .is_some_and(|start| now().saturating_sub(start) >= timeout);
        match self.reconcile(&dispatch).await? {
            DispatchState::Active => {
                if expired {
                    self.cancel(&dispatch);
                }
                return Ok(0);
            }
            DispatchState::Unknown => {
                self.pause(
                    &claim, &dispatch,
                    "Subagent delivery unknown. Verify the child or explicitly accept duplicate risk before retrying.",
                    true,
                ).await?;
            }
            DispatchState::Settled(outcome) => {
                let outcome = if expired && outcome == Outcome::Cancelled {
                    Outcome::TimedOut
                } else {
                    outcome
                };
                Self::finish(
                    &self.store,
                    self.retries,
                    &claim,
                    &dispatch,
                    step.review,
                    outcome,
                )
                .await?;
            }
            DispatchState::Unsent => {
                if task.status == Status::InProgress {
                    use crate::session::continuity::policy::RecoveryKind;
                    let config = match &self.resume {
                        Some(config) => config.read().await.resume.clone(),
                        None => crate::ResumeConfig::default(),
                    };
                    if !crate::tasks::coordination::recovery::may_requeue(
                        &config,
                        RecoveryKind::Workflow,
                        Some(config.mode(RecoveryKind::Child)),
                        &claim,
                        dispatch.attempt.saturating_sub(1),
                        self.capability.configured_admission(),
                    ) {
                        self.pause(
                            &claim,
                            &dispatch,
                            "Workflow recovery requires confirmation",
                            false,
                        )
                        .await?;
                        return Ok(0);
                    }
                }
                if expired {
                    Self::finish(
                        &self.store,
                        self.retries,
                        &claim,
                        &dispatch,
                        step.review,
                        Outcome::TimedOut,
                    )
                    .await?;
                    active.remove(id);
                    return Ok(0);
                }
                if task.status == Status::InProgress {
                    let Ok(slot) = self.recovery_slots.clone().try_acquire_owned() else {
                        return Ok(0);
                    };
                    recovery_slot = Some(slot);
                }
                let Some(agent) = self.agents.get(binding.key.agent_id()).await else {
                    self.pause(
                        &claim,
                        &dispatch,
                        "Workflow parent agent unavailable",
                        false,
                    )
                    .await?;
                    return Ok(0);
                };
                let child =
                    crate::agents::subagent_spawner::background_child_session_key(&step.agent, id);
                if !self
                    .store
                    .reserve_workflow_dispatch(&dispatch, &task.id, &child.to_key_string())
                    .await?
                {
                    return Ok(0);
                }
                if let DelegationBudget::Refused(reason) =
                    check_and_enroll_delegation(&self.sessions, &dispatch.root, &child, true).await
                {
                    self.pause(&claim, &dispatch, &reason, false).await?;
                    return Ok(0);
                }
                let mut policy = HashMap::new();
                if let Some(role) = &binding.role {
                    policy.insert("caller_role".into(), role.clone());
                }
                if let Some(permissions) = &plan.channel_tool_permissions {
                    policy.insert(CHANNEL_TOOL_PERMISSIONS_KEY.into(), permissions.clone());
                }
                grant.stamp(&mut policy);
                TaskMode {
                    declared: step.execution_mode,
                    inherited: plan.inherited_mode,
                }
                .stamp(&mut policy);
                let mut text = prompt;
                crate::teams::dispatcher::handoff::append_workflow_context(&mut text, task);
                for (name, result) in step.depends_on.iter().zip(inputs) {
                    text.push_str(&format!(
                        "\n\nUpstream step {name} ({})\n{result}",
                        tasks[name.as_str()].status.as_str()
                    ));
                }
                let request = continuation_request(
                    &binding.key,
                    text.clone(),
                    policy,
                    plan.workspace
                        .clone()
                        .map(crate::sandbox::context::ExecWorkspace::Directory),
                    None,
                );
                let mut input = json!({"agent_type":step.agent,"task":text,"timeout_secs":timeout});
                if let Some(model) = task.metadata[crate::workflow::WORKFLOW_MODEL_KEY].as_str() {
                    input["model"] = json!(model);
                }
                let guard = DispatchGuard {
                    dispatch: dispatch.clone(),
                    role: step.agent.clone(),
                    effort: crate::workflow::workflow_effort_think_level(&task.metadata),
                    store: self.store.clone(),
                    sessions: self.sessions.clone(),
                    binding: binding.clone(),
                    grant: grant.clone(),
                };
                let cancel = CancellationToken::new();
                let prior = self.store.interrupted_dispatch(&claim).await?;
                let launch = self.capability.dispatch_workflow(
                    self.adapter.as_ref(),
                    request,
                    agent,
                    guard,
                    input,
                    cancel.clone(),
                );
                let launch = crate::agents::background_persistence::with_interrupted_dispatch(
                    id, prior, launch,
                );
                tokio::pin!(launch);
                let result = loop {
                    tokio::select! {
                        result = &mut launch => break result,
                        _ = tokio::time::sleep(Duration::from_millis(250)) => {
                            if !self.store.dispatch_current(&dispatch).await?
                                || claim.started_at.is_some_and(|start| now().saturating_sub(start) >= timeout) {
                                cancel.cancel();
                                break Err(ExecutionError::DeliveryUnconfirmed);
                            }
                        }
                    }
                };
                match result {
                    Ok(()) => {
                        active.insert(
                            id.clone(),
                            Active {
                                _recovery_slot: recovery_slot,
                                dispatch: dispatch.clone(),
                                cancel,
                            },
                        );
                        self.store.dispatch_phase(&dispatch, "active").await?;
                        return Ok(1);
                    }
                    Err(ExecutionError::DeliveryUnconfirmed) => return Ok(0),
                    Err(error) => {
                        self.pause(&claim, &dispatch, &error.to_string(), false)
                            .await?
                    }
                }
            }
        }
        active.remove(id);
        Ok(0)
    }

    pub(super) async fn pause(
        &self,
        claim: &ClaimedTask,
        dispatch: &DispatchRef,
        reason: &str,
        unknown: bool,
    ) -> Result<()> {
        let marker = unknown.then_some(&dispatch.dispatch_id);
        let outcome = ScheduledRunOutcome {
            status: TaskRunStatus::Abandoned,
            summary: None,
            error: Some(reason.into()),
            update: CoordTaskUpdate {
                status: Some(Status::Paused),
                result: Some(reason.into()),
                metadata: Some(TaskMetadataUpdate(
                    json!({"workflow_dispatch_unknown": marker}),
                )),
                ..Default::default()
            },
        };
        if self.store.settle_scheduled_run(claim, outcome).await? == SettlementDisposition::Applied
        {
            self.store
                .dispatch_phase(dispatch, if unknown { "unknown" } else { "refused" })
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn finish(
        store: &SqliteCoordTaskStore,
        default_retries: u32,
        claim: &ClaimedTask,
        dispatch: &DispatchRef,
        review: bool,
        outcome: Outcome,
    ) -> Result<()> {
        use crate::teams::dispatcher::output_contract::{validate_step_output, SchemaOutcome};
        let outcome = match outcome {
            Outcome::Success(text) => match validate_step_output(claim, &text) {
                SchemaOutcome::InvalidJson { reason }
                | SchemaOutcome::SchemaMismatch { reason } => {
                    Outcome::Failed(format!("output does not match schema: {reason}"))
                }
                _ => Outcome::Success(text),
            },
            other => other,
        };
        let mut patch = json!({"workflow_dispatch_unknown": null});
        let (status, run_status, result) = match outcome {
            Outcome::Success(text) => (
                if review {
                    Status::WaitingReview
                } else {
                    Status::Completed
                },
                TaskRunStatus::Completed,
                text,
            ),
            Outcome::Cancelled => (
                Status::Cancelled,
                TaskRunStatus::Abandoned,
                "Subagent cancelled".into(),
            ),
            failure => {
                let failures = budget_failures_since(
                    &store.list_task_runs(&claim.id).await?,
                    read_retry_budget_reset_at(&claim.metadata),
                ) + 1;
                let limit = read_max_retries(&claim.metadata)
                    .unwrap_or(default_retries.min(MAX_RETRIES_CEILING));
                let status = if retry_decision(failures, limit) == RetryDecision::Retry {
                    let config = crate::teams::dispatcher::DispatcherConfig::default();
                    let delay = jittered_backoff_secs(
                        failures,
                        config.retry_backoff_base_secs,
                        config.retry_backoff_cap_secs,
                        rand::random(),
                    );
                    patch = with_retry_not_before(patch, now().saturating_add(delay));
                    Status::Pending
                } else {
                    Status::Failed
                };
                if let Outcome::Failed(error) = failure {
                    (status, TaskRunStatus::Failed, error)
                } else {
                    (
                        status,
                        TaskRunStatus::Timeout,
                        "Workflow step timed out".into(),
                    )
                }
            }
        };
        let ok = matches!(run_status, TaskRunStatus::Completed);
        let outcome = ScheduledRunOutcome {
            status: run_status,
            summary: ok.then(|| result.clone()),
            error: (!ok).then(|| result.clone()),
            update: CoordTaskUpdate {
                status: Some(status),
                result: Some(result),
                metadata: Some(TaskMetadataUpdate(patch)),
                ..Default::default()
            },
        };
        if store.settle_scheduled_run(claim, outcome).await? == SettlementDisposition::Applied {
            store.dispatch_phase(dispatch, "settled").await?;
        }
        Ok(())
    }

    async fn clarify(
        &self,
        task: &CoordTask,
        binding: &Binding,
        step: &WorkflowStepDef,
        prompt: String,
    ) -> Result<()> {
        use crate::workflow::clarify::{self, Delivery};
        let route = ClarifyTaskMeta::from_metadata(&task.metadata).filter(|meta| {
            !meta.channel_id.is_empty()
                && !meta.conversation_id.is_empty()
                && meta.session_key == binding.key.to_key_string()
                && meta.question == prompt
                && meta.choices == step.choices
        });
        let Some(meta) = route else {
            self.store
                .update_task_if_current(
                    task,
                    CoordTaskUpdate {
                        status: Some(Status::Failed),
                        result: Some(
                            "Clarification requires an interactive channel for this session".into(),
                        ),
                        ..Default::default()
                    },
                )
                .await?;
            return Ok(());
        };
        let Some(claim) = self
            .store
            .claim_scoped(&task.scope, task, ScheduledClaim::Clarification)
            .await?
        else {
            return Ok(());
        };
        if binding.authorize(self.sessions.as_ref()).await.is_none() {
            self.store
                .complete_claim(
                    &claim,
                    CoordTaskUpdate {
                        status: Some(Status::Paused),
                        result: Some("Workflow authority unavailable or withdrawn".into()),
                        metadata: Some(TaskMetadataUpdate(json!({
                            CLARIFY_DELIVERY_PENDING_KEY: null,
                        }))),
                        ..Default::default()
                    },
                )
                .await?;
            return Ok(());
        }
        let message = OutboundMessage::text(meta.conversation_id.clone(), meta.rendered_prompt());
        let update = match clarify::send(
            self.store.as_ref(),
            &claim,
            &self.channels,
            &ChannelId::new(&meta.channel_id),
            message,
        )
        .await?
        {
            Delivery::Stale => return Ok(()),
            Delivery::Confirmed => CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(
                    json!({CLARIFY_DELIVERED_AT_KEY: now(), CLARIFY_DELIVERY_PENDING_KEY: null}),
                )),
                ..Default::default()
            },
            Delivery::Unconfirmed => clarify::unconfirmed(&claim),
        };
        self.store.complete_claim(&claim, update).await?;
        Ok(())
    }
}
