//! Reconcile scheduler-owned attempts by their durable executor ID. Lock age
//! is not evidence that an executor did or did not produce an effect.
use super::{
    scheduler::{orphan_reset_status, TaskScheduler},
    ClaimedTask, CoordTask, CoordTaskStatus, CoordTaskUpdate, ScheduledRunOutcome,
    SettlementDisposition, TaskRunStatus,
};
use crate::error::Result;
use crate::teams::dispatcher::{MemberRunOutcome, MemberRunStatus};

pub enum DispatchEvidence {
    NeverSent,
    Finished(ScheduledRunOutcome),
    Unknown,
}

/// A withdrawn intent can return to the scheduler, which must still acquire a
/// new lease, grant, membership, workspace and budget before sending anything.
pub(crate) fn may_requeue(
    config: &crate::ResumeConfig,
    kind: crate::session::continuity::policy::RecoveryKind,
    parent_mode: Option<crate::session::continuity::policy::ResumeMode>,
    claim: &ClaimedTask,
    attempts: u32,
    available: bool,
) -> bool {
    use crate::session::continuity::policy::*;
    let now = TaskScheduler::now_epoch();
    let Some(start) = claim.started_at.filter(|start| *start <= now) else {
        return false;
    };
    let input = RecoveryInput {
        kind,
        parent_mode,
        parent_paused: super::paused_from(&claim.metadata).is_some(),
        readiness: Readiness {
            history_complete: true,
            authority_complete: true,
            protocol_ready: true,
        },
        authorized: claim.owner.is_some(),
        capability_generation_current: available,
        lease_valid: claim.locked_by == claim.owner && claim.locked_at.is_some(),
        disposition: Disposition::Safe,
        age_secs: now - start,
        attempts,
        manual: false,
        paused: claim.status != CoordTaskStatus::InProgress,
        budget_available: config.max_concurrent > 0,
    };
    owner_for(&input) == Some(kind) && decide(config, &input) == Decision::Continue
}

impl TaskScheduler {
    pub(super) async fn reconcile(
        &self,
        claim: &ClaimedTask,
        evidence: DispatchEvidence,
    ) -> Result<SettlementDisposition> {
        let outcome = match evidence {
            DispatchEvidence::Finished(outcome) => outcome,
            DispatchEvidence::NeverSent => {
                use crate::session::continuity::policy::RecoveryKind;
                let spec = self.coord_store.task_run(&claim.id).await?;
                let parent = spec.as_ref().map(|spec| {
                    self.resume.mode(match spec.kind {
                        super::run::RunKind::Workflow => RecoveryKind::Workflow,
                        super::run::RunKind::Swarm => RecoveryKind::Swarm,
                    })
                });
                let kind = if claim.team_id.is_some() {
                    RecoveryKind::Team
                } else {
                    RecoveryKind::Task
                };
                let history = self.coord_store.list_prior_task_runs(claim).await?;
                let attempts = history
                    .iter()
                    .rev()
                    .take_while(|run| run.status == TaskRunStatus::Abandoned)
                    .count() as u32;
                let allow = may_requeue(
                    &self.resume,
                    kind,
                    parent,
                    claim,
                    attempts,
                    self.available(spec.is_some(), claim.team_id.is_none()),
                );
                ScheduledRunOutcome {
                    status: TaskRunStatus::Abandoned,
                    summary: None,
                    error: Some("Dispatcher stopped before send".into()),
                    update: CoordTaskUpdate {
                        status: Some(if allow {
                            orphan_reset_status(claim)
                        } else {
                            CoordTaskStatus::Paused
                        }),
                        ..Default::default()
                    },
                }
            }
            DispatchEvidence::Unknown => {
                unconfirmed(claim, "execution outcome unknown after interruption")
            }
        };
        self.coord_store.settle_scheduled_run(claim, outcome).await
    }

    pub(super) async fn recover_dispatch(
        self: &std::sync::Arc<Self>,
        task: CoordTask,
    ) -> Result<()> {
        let Some(id) = task.claim_id.clone() else {
            return Ok(());
        };
        let claim = ClaimedTask { task, claim: id };
        let evidence = self.coord_store.dispatch_evidence(&claim).await?;
        if matches!(evidence, DispatchEvidence::Unknown) && claim.team_id.is_none() {
            if let Some(spec) = self.coord_store.task_run(&claim.id).await? {
                let subagents = self.context.subagents();
                // Delivery lazily reopens the sidecar index. A cold empty index
                // is not evidence that the previous child left no result.
                if subagents.configured_admission() && !subagents.ensure_initialized().await {
                    return Ok(());
                }
                let tracker = subagents.tracker();
                let id = claim.claim_id().as_str();
                let scope = Some(spec.origin.session.as_str());
                if tracker.running_meta(id, scope).is_some() {
                    self.track_recovered(&claim, Some(spec.origin.session))
                        .await;
                    return Ok(());
                } else if let Some(run) = tracker.store().lookup(id, scope) {
                    if let Some(outcome) = personal_terminal(&run.record) {
                        self.settle_attempt(claim, None, outcome).await;
                        return Ok(());
                    }
                }
            }
        }
        if claim.team_id.is_some() && matches!(evidence, DispatchEvidence::Unknown) {
            if self.member_running(claim.claim_id()).await {
                self.track_recovered(&claim, None).await;
                return Ok(());
            }
            if !self.repair_and_stamp_orphan(&claim).await {
                return Ok(());
            }
        }
        let artifact = match &evidence {
            DispatchEvidence::Finished(outcome)
                if claim.team_id.is_some() && outcome.status == TaskRunStatus::Completed =>
            {
                outcome.update.result.clone()
            }
            _ => None,
        };
        if self.reconcile(&claim, evidence).await? == SettlementDisposition::Applied {
            if let (Some(owner), Some(result)) = (claim.owner.as_deref(), artifact) {
                self.persist_artifact(&claim.id, owner, &claim.subject, &result)
                    .await;
            }
        }
        Ok(())
    }
}

fn personal_terminal(
    record: &crate::agents::background_persistence::PersistedRun,
) -> Option<MemberRunOutcome> {
    use crate::agents::background_persistence::settled_label;
    record.generation.as_ref()?;
    let (status, reply, error) = match settled_label(record) {
        "completed" => (
            MemberRunStatus::Completed,
            Some(record.dispatch_output.clone()?),
            None,
        ),
        "cancelled" => (
            MemberRunStatus::Cancelled,
            None,
            Some("Child cancelled".into()),
        ),
        "failed" => (MemberRunStatus::Failed, None, Some("Child failed".into())),
        "timed_out" => (
            MemberRunStatus::Timeout,
            None,
            Some("Child timed out".into()),
        ),
        _ => return None,
    };
    Some(MemberRunOutcome {
        status,
        reply,
        error,
    })
}

pub(super) fn unconfirmed(claim: &ClaimedTask, reason: &str) -> ScheduledRunOutcome {
    let id = claim.claim_id().as_str();
    let message = if claim.team_id.is_none() {
        format!("Personal dispatch {id}: {reason}. Verify the child with check_status (request_id: {id}) in the original session before resuming.")
    } else {
        format!("Team dispatch {id}: {reason}. Verify task {} in the team task run history and check external effects before resuming.",claim.id)
    };
    ScheduledRunOutcome {
        status: TaskRunStatus::Abandoned,
        summary: None,
        error: Some(message.clone()),
        update: CoordTaskUpdate {
            status: Some(CoordTaskStatus::Paused),
            result: Some(message),
            ..Default::default()
        },
    }
}
#[cfg(test)]
pub(crate) mod tests {
    use super::super::*;
    use std::{path::Path, sync::Arc};
    use store::SqliteCoordTaskStore;

    pub(crate) async fn reopen(path: &Path) -> Arc<SqliteCoordTaskStore> {
        let store = Arc::new(SqliteCoordTaskStore::new(
            rusqlite::Connection::open(path).unwrap(),
        ));
        store.migrate().await.unwrap();
        store
    }
    pub(crate) async fn claim(store: &SqliteCoordTaskStore) -> ClaimedTask {
        let task = store
            .create_task(NewCoordTask {
                team_id: Some("T".into()),
                owner: Some("worker".into()),
                subject: "send invoice".into(),
                description: String::new(),
                priority: Priority::Normal,
                blocked_by: vec![],
                metadata: serde_json::json!({"managed_by":"dispatcher"}),
            })
            .await
            .unwrap();
        store
            .claim_scheduled_task(&task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap()
    }
    #[tokio::test]
    async fn restart_does_not_replay_unknown_effects() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sqlite");
        let before = reopen(&path).await;
        let sent = claim(&before).await;
        assert!(before.begin_dispatch(&sent).await.unwrap());
        assert!(!before.begin_dispatch(&sent).await.unwrap());
        drop(before);
        let after = reopen(&path).await;
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), after.clone()).await;
        scheduler.dispatch_once().await;
        let task = after.get_task(&sent.id).await.unwrap().unwrap();
        assert_eq!(task.status, CoordTaskStatus::Paused);
        assert!(task.result.unwrap().contains(sent.claim_id().as_str()));
    }

    fn completed(status: CoordTaskStatus, text: &str) -> ScheduledRunOutcome {
        ScheduledRunOutcome {
            status: TaskRunStatus::Completed,
            summary: Some(text.into()),
            error: None,
            update: CoordTaskUpdate {
                status: Some(status),
                result: Some(text.into()),
                ..Default::default()
            },
        }
    }

    #[tokio::test]
    async fn interrupted_dispatch_is_scoped_to_current_claim_and_excludes_unsent_intent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sqlite");
        let before = reopen(&path).await;
        let sent = claim(&before).await;
        let unsent = claim(&before).await;
        assert!(before.begin_dispatch(&sent).await.unwrap());
        drop(before);
        let db = reopen(&path).await;
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
        for prior in [&sent, &unsent] {
            let evidence = db.dispatch_evidence(prior).await.unwrap();
            scheduler.reconcile(prior, evidence).await.unwrap();
            if prior.id == sent.id {
                db.control_task(&prior.id, TaskControl::Resume)
                    .await
                    .unwrap();
            }
            let task = db.get_task(&prior.id).await.unwrap().unwrap();
            let next = db
                .claim_scheduled_task(&task, ScheduledClaim::Run)
                .await
                .unwrap()
                .unwrap();
            let expected = (prior.id == sent.id).then(|| sent.claim_id().as_str().to_owned());
            assert_eq!(db.interrupted_dispatch(&next).await.unwrap(), expected);
            assert!(db.interrupted_dispatch(prior).await.is_err());
        }
    }

    #[tokio::test]
    async fn restart_does_not_replay_unknown_effects_at_claim_and_result_boundaries() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sqlite");
        let before = reopen(&path).await;
        let unsent = claim(&before).await;
        let returned = claim(&before).await;
        let interrupted = claim(&before).await;
        for task in [&returned, &interrupted] {
            assert!(before.begin_dispatch(task).await.unwrap());
        }
        let result = completed(CoordTaskStatus::WaitingReview, "invoice 218 delivered");
        assert!(before
            .record_dispatch_result(&returned, &result)
            .await
            .unwrap());
        assert!(!before
            .record_dispatch_result(
                &returned,
                &completed(CoordTaskStatus::Completed, "duplicate")
            )
            .await
            .unwrap());
        drop(before);
        let db = reopen(&path).await;
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
        let evidence = db.dispatch_evidence(&unsent).await.unwrap();
        assert!(matches!(evidence, super::DispatchEvidence::NeverSent));
        assert!(!db.begin_dispatch(&unsent).await.unwrap());
        assert_eq!(
            scheduler.reconcile(&unsent, evidence).await.unwrap(),
            SettlementDisposition::Applied
        );
        let pending = db.get_task(&unsent.id).await.unwrap().unwrap();
        let next = db
            .claim_scheduled_task(&pending, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        assert_ne!(next.claim_id(), unsent.claim_id());
        assert!(db.begin_dispatch(&next).await.unwrap());
        assert_eq!(
            db.settle_scheduled_run(&next, completed(CoordTaskStatus::Completed, "accepted"))
                .await
                .unwrap(),
            SettlementDisposition::Applied
        );
        assert_eq!(
            db.settle_scheduled_run(&unsent, completed(CoordTaskStatus::Completed, "late"))
                .await
                .unwrap(),
            SettlementDisposition::Stale
        );
        assert_eq!(
            db.get_task(&unsent.id)
                .await
                .unwrap()
                .unwrap()
                .result
                .as_deref(),
            Some("accepted")
        );
        scheduler.dispatch_once().await;
        scheduler.dispatch_once().await;
        let redispatched_unknown = db.list_task_runs(&interrupted.id).await.unwrap().len() - 1;
        assert_eq!(redispatched_unknown, 0);
        assert_eq!(
            db.get_task(&interrupted.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Paused
        );
        drop(scheduler);
        drop(db);
        let db = reopen(&path).await;
        let review = db.get_task(&returned.id).await.unwrap().unwrap();
        assert_eq!(review.status, CoordTaskStatus::WaitingReview);
        assert_eq!(review.result.as_deref(), Some("invoice 218 delivered"));
        let approve = |name: &str| TaskReviewDecision {
            verdict: TaskReviewVerdict::Approve,
            reviewer_kind: ReviewerKind::LeadAgent,
            reviewer_id: Some(name.into()),
        };
        assert!(db.submit_review(&review, approve("worker")).await.is_err());
        let other = reopen(&path).await;
        let (a, b) = tokio::join!(
            db.submit_review(&review, approve("lead")),
            other.submit_review(&review, approve("lead"))
        );
        assert_eq!(
            [a.unwrap(), b.unwrap()]
                .into_iter()
                .filter(|v| *v == ReviewDisposition::Applied)
                .count(),
            1
        );
        assert_eq!(
            db.get_task(&returned.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Completed
        );
    }

    #[tokio::test]
    async fn restart_preserves_pause_and_does_not_reactivate_cancelled_attempts() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sqlite");
        let db = reopen(&path).await;
        let paused = claim(&db).await;
        let cancelled = claim(&db).await;
        assert!(db.begin_dispatch(&cancelled).await.unwrap());
        db.update_task(
            &paused.id,
            CoordTaskUpdate {
                metadata: Some(TaskMetadataUpdate(
                    serde_json::json!({PAUSED_FROM_KEY:PAUSED_FROM_IN_PROGRESS}),
                )),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        db.update_task(
            &cancelled.id,
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Cancelled),
                ..Default::default()
            },
        )
        .await
        .unwrap();
        drop(db);
        let db = reopen(&path).await;
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
        scheduler.dispatch_once().await;
        assert_eq!(
            db.get_task(&paused.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Paused
        );
        assert_eq!(
            db.get_task(&cancelled.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Cancelled
        );
        assert_eq!(
            db.list_task_runs(&cancelled.id).await.unwrap()[0].status,
            TaskRunStatus::Abandoned
        );
        assert!(scheduler.running.lock().await.is_empty());
    }

    #[tokio::test]
    async fn restart_recovers_existing_queue_without_a_new_write() {
        use super::super::runtime::{CoordRuntime, Source};
        let dir = tempfile::tempdir().unwrap();
        let db = reopen(&dir.path().join("coord.db")).await;
        let sent = claim(&db).await;
        assert!(db.begin_dispatch(&sent).await.unwrap());
        drop(db);
        let runtime = CoordRuntime::new(
            Some(dir.path().to_owned()),
            Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
        );
        let store = runtime.entry();
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), store.clone()).await;
        runtime.install_dispatcher(&scheduler);
        for name in ["tasks", "teams", "workflow"] {
            runtime
                .mount(
                    name,
                    Source {
                        provider: crate::capability::collaboration::ingress(name),
                        calls: Default::default(),
                        withdrawn: Default::default(),
                        retired: Default::default(),
                    },
                )
                .unwrap();
        }
        assert!(runtime.connection_weak().await.upgrade().is_none());
        runtime.recover_existing();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                if runtime.connection_weak().await.upgrade().is_some()
                    && store.get_task(&sent.id).await.unwrap().unwrap().status
                        == CoordTaskStatus::Paused
                {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
        })
        .await
        .unwrap();
        assert!(scheduler.running.lock().await.is_empty());
        runtime.stop().await.unwrap();
        assert!(runtime.connection_weak().await.upgrade().is_none());
    }
    #[derive(Clone, Copy)]
    enum MemberReply {
        Timeout,
        Missing,
        DelayedStamp,
        CancelDuringStamp,
        Current,
    }

    struct MemberAdapter {
        reply: MemberReply,
        cancel: Option<(std::sync::Weak<SqliteCoordTaskStore>, String)>,
        sessions: Arc<dyn crate::gateway::session_store::SessionStore>,
        calls: std::sync::atomic::AtomicUsize,
    }
    #[async_trait::async_trait]
    impl crate::gateway::ExecutionAdapter for MemberAdapter {
        async fn execute(
            &self,
            request: crate::gateway::execution_engine::RunRequest,
            _: Arc<crate::gateway::agent_instance::AgentInstance>,
            _: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync>,
        ) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            match self.reply {
                MemberReply::Timeout => {
                    Err(crate::gateway::execution_engine::ExecutionError::Timeout)
                }
                MemberReply::Missing => Ok(()),
                MemberReply::DelayedStamp | MemberReply::CancelDuringStamp => {
                    let cancel = self.cancel.clone();
                    crate::gateway::session_projector::tests::delay_member_stamp(
                        self.sessions.clone(),
                        &request.session_key,
                        &request.run_id,
                        async move {
                            if let Some((store, id)) = cancel {
                                store
                                    .upgrade()
                                    .unwrap()
                                    .update_task(
                                        &id,
                                        CoordTaskUpdate {
                                            status: Some(CoordTaskStatus::Cancelled),
                                            ..Default::default()
                                        },
                                    )
                                    .await
                                    .unwrap();
                            }
                        },
                    )
                    .await;
                    Ok(())
                }
                MemberReply::Current => {
                    self.sessions
                        .append_message(
                            &request.session_key,
                            reply_record(&request.run_id, "current dispatch", 2),
                        )
                        .await
                        .unwrap();
                    Ok(())
                }
            }
        }
        async fn cancel(
            &self,
            _: &str,
        ) -> Result<(), crate::gateway::execution_engine::ExecutionError> {
            unreachable!()
        }
        async fn get_status(&self, _: &str) -> Option<crate::gateway::execution_engine::RunStatus> {
            None
        }
        async fn active_run_count(&self) -> usize {
            0
        }
    }
    fn reply_record(
        id: &str,
        text: &str,
        timestamp: i64,
    ) -> crate::gateway::session_store::types::MessageRecord {
        crate::gateway::session_store::types::MessageRecord {
            id: id.into(),
            role: "assistant".into(),
            content: text.into(),
            timestamp,
            metadata: Some(serde_json::json!({"run_id":id})),
            input_tokens: 0,
            output_tokens: 0,
            tool_call_id: None,
            tool_name: None,
        }
    }

    async fn verify_member_reply(reply: MemberReply) {
        use crate::gateway::{
            agent_instance::{AgentInstance, AgentInstanceConfig},
            context::GatewayContext,
            execution_engine::TaskMode,
        };
        use crate::teams::dispatcher::{execute_member_task, MemberDispatchTarget};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tasks.sqlite");
        let db = reopen(&path).await;
        let sent = claim(&db).await;
        assert!(db.begin_dispatch(&sent).await.unwrap());
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
        assert!(scheduler.config.default_max_retries > 0);
        let sessions = scheduler.context.session_store().clone();
        let adapter = Arc::new(MemberAdapter {
            reply,
            cancel: matches!(reply, MemberReply::CancelDuringStamp)
                .then(|| (Arc::downgrade(&db), sent.id.clone())),
            sessions: sessions.clone(),
            calls: Default::default(),
        });
        let context = GatewayContext::new(
            sessions.clone(),
            Arc::new(crate::gateway::AgentRegistry::new()),
            adapter.clone(),
            Arc::new(crate::gateway::inter_agent_policy::AgentToAgentPolicy::permissive()),
        );
        let agent = AgentInstance::new(
            AgentInstanceConfig {
                agent_id: "worker".into(),
                workspace: dir.path().join("workspace"),
                agent_dir: dir.path().join("worker"),
                ..Default::default()
            },
            sessions.clone(),
        )
        .unwrap();
        let key = crate::routing::session_key::SessionKey::task(
            "worker",
            crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
            &sent.id,
        );
        agent.ensure_session(&key).await.unwrap();
        sessions
            .append_message(&key, reply_record("old", "previous dispatch", 1))
            .await
            .unwrap();
        context.agent_registry().register(agent).await;
        let outcome = execute_member_task(
            &context,
            &MemberDispatchTarget::Agent {
                agent_id: "worker".into(),
            },
            "T",
            &sent.id,
            "send invoice".into(),
            sent.claim_id().as_str().into(),
            10,
            None,
            None,
            None,
            TaskMode::default(),
            None,
        )
        .await;
        scheduler
            .settle_attempt(sent.clone(), Some("worker".into()), outcome)
            .await;
        drop(scheduler);
        drop(db);
        let db = reopen(&path).await;
        let row = db.get_task(&sent.id).await.unwrap().unwrap();
        if matches!(reply, MemberReply::CancelDuringStamp) {
            assert_eq!(row.status, CoordTaskStatus::Cancelled);
            assert_ne!(row.result.as_deref(), Some("hello"));
        } else if matches!(reply, MemberReply::DelayedStamp) {
            assert_eq!(row.status, CoordTaskStatus::Completed, "{:?}", row.result);
            assert_eq!(row.result.as_deref(), Some("hello"));
        } else if matches!(reply, MemberReply::Current) {
            assert_eq!(row.status, CoordTaskStatus::Completed);
            assert_eq!(row.result.as_deref(), Some("current dispatch"));
        } else {
            assert_eq!(row.status, CoordTaskStatus::Paused, "{:?}", row.result);
            assert!(row
                .result
                .as_deref()
                .unwrap()
                .contains(sent.claim_id().as_str()));
        }
        let (scheduler, _) =
            crate::teams::dispatcher::lifecycle_tests::dispatcher(dir.path(), db.clone()).await;
        scheduler.dispatch_once().await;
        let runs = db.list_task_runs(&sent.id).await.unwrap();
        assert_eq!(runs.len(), 1);
        assert_ne!(runs[0].summary.as_deref(), Some("previous dispatch"));
        assert_eq!(adapter.calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    }
    #[tokio::test]
    async fn task10_round1_internal_timeout_cannot_retry() {
        verify_member_reply(MemberReply::Timeout).await;
    }
    #[tokio::test]
    async fn task10_round1_previous_reply_cannot_settle_current_dispatch() {
        verify_member_reply(MemberReply::Missing).await;
    }
    #[tokio::test]
    async fn task10_round1_current_reply_survives_restart() {
        verify_member_reply(MemberReply::Current).await;
    }
    #[tokio::test]
    async fn task10_round2_settles_once_after_delayed_member_stamp() {
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        verify_member_reply(MemberReply::DelayedStamp).await;
    }
    #[tokio::test]
    async fn task10_round2_cancellation_wins_while_stamp_is_pending() {
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        verify_member_reply(MemberReply::CancelDuringStamp).await;
    }
}
