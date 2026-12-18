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
    Running,
    Finished(ScheduledRunOutcome),
    Unknown,
}

impl TaskScheduler {
    pub(super) async fn reconcile(
        &self,
        claim: &ClaimedTask,
        evidence: DispatchEvidence,
    ) -> Result<SettlementDisposition> {
        let outcome = match evidence {
            DispatchEvidence::Running => {
                // A later tick will look up the same child again. Do not insert a new
                // in-memory worker or consume a second dispatch permit.
                let current = self.coord_store.get_task(&claim.id).await?;
                return Ok(
                    if current.is_some_and(|task| {
                        task.status == CoordTaskStatus::InProgress
                            && task.claim_id.as_ref() == Some(claim.claim_id())
                    }) {
                        SettlementDisposition::Applied
                    } else {
                        SettlementDisposition::Stale
                    },
                );
            }
            DispatchEvidence::Finished(outcome) => outcome,
            DispatchEvidence::NeverSent => ScheduledRunOutcome {
                status: TaskRunStatus::Abandoned,
                summary: None,
                error: Some("Dispatcher stopped before send".into()),
                update: CoordTaskUpdate {
                    status: Some(orphan_reset_status(claim)),
                    ..Default::default()
                },
            },
            DispatchEvidence::Unknown => {
                unconfirmed(claim, "execution outcome unknown after interruption")
            }
        };
        self.coord_store.settle_scheduled_run(claim, outcome).await
    }

    pub(super) async fn recover_dispatch(&self, task: CoordTask) -> Result<()> {
        let Some(id) = task.claim_id.clone() else {
            return Ok(());
        };
        let claim = ClaimedTask { task, claim: id };
        let mut evidence = self.coord_store.dispatch_evidence(&claim).await?;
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
                    evidence = DispatchEvidence::Running;
                } else if let Some(run) = tracker.store().lookup(id, scope) {
                    if let Some(outcome) = personal_terminal(&run.record) {
                        self.settle_attempt(claim, None, outcome).await;
                        return Ok(());
                    }
                }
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
mod tests {
    use super::super::*;
    use std::{path::Path, sync::Arc};
    use store::SqliteCoordTaskStore;

    async fn reopen(path: &Path) -> Arc<SqliteCoordTaskStore> {
        let store = Arc::new(SqliteCoordTaskStore::new(
            rusqlite::Connection::open(path).unwrap(),
        ));
        store.migrate().await.unwrap();
        store
    }
    async fn claim(store: &SqliteCoordTaskStore) -> ClaimedTask {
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
}
