//! Authorize workflow management against the authenticated root turn.

use super::{clarify, compile::MaterializedWorkflow};
use crate::error::{AlephError, Result};
use crate::tasks::coordination::{
    acceptance, paused_from, CoordTask, CoordTaskStatus, CoordTaskStore, CoordTaskUpdate,
    ReviewerKind, TaskMetadataUpdate, TaskReviewDecision, TaskReviewVerdict, TaskScope,
    PAUSED_FROM_IN_PROGRESS, PAUSED_FROM_KEY, PAUSED_FROM_WAITING_REVIEW,
};

pub(crate) const UNKNOWN: &str = "workflow_dispatch_unknown";

pub(crate) struct WorkflowActor(std::sync::Arc<super::admission::UserTurn>);

impl WorkflowActor {
    pub(crate) fn current() -> Result<Self> {
        crate::tools::turn_context::current_user_turn()
            .map(Self)
            .ok_or_else(unavailable)
    }

    async fn tasks(&self, store: &dyn CoordTaskStore, run: &str) -> Result<Vec<CoordTask>> {
        let turn = &self.0;
        let tasks = store
            .launch_tasks(turn.root(), turn.principal(), turn.scope(), run)
            .await?;
        if tasks.is_empty()
            || tasks.iter().any(|t| {
                !matches!(
                    &t.scope,
                    TaskScope::Workflow { root, run: id, .. } if root == turn.root() && id == run
                )
            })
        {
            return Err(unavailable());
        }
        Ok(tasks)
    }
}

fn unavailable() -> AlephError {
    AlephError::invalid_input("Workflow run is unavailable")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum WorkflowAction {
    Pause,
    Cancel,
    Resume,
    Retry,
}

// Only the complete authenticated text can authorize a new attempt. Treat a
// quoted command, a negation or trailing instructions as an ambiguous request.
fn directed(text: &str, run: &str, action: WorkflowAction, unknown: bool) -> bool {
    let mut words = text.split_whitespace();
    let verb = match words.next() {
        Some("/workflow") => words.next(),
        first => first,
    };
    if words.next() != Some(run) {
        return false;
    }
    match (action, verb, words.next(), words.next()) {
        (WorkflowAction::Resume, Some("resume" | "继续"), None, None) => !unknown,
        (WorkflowAction::Retry, Some("retry" | "rerun_failed" | "重试"), None, None) => !unknown,
        (
            WorkflowAction::Retry,
            Some("retry" | "重试"),
            Some("accept-duplicate-risk" | "接受重复执行风险"),
            None,
        ) => true,
        _ => false,
    }
}

pub(crate) fn shared_reviewer(
    task: &CoordTask,
    approve: bool,
    actor: String,
) -> Result<(ReviewerKind, String)> {
    if task.metadata["human_approval_required"] != true {
        return Ok((ReviewerKind::LeadAgent, actor));
    }
    let turn = crate::tools::turn_context::current_user_turn();
    let user = turn
        .as_ref()
        .filter(|t| {
            crate::tools::turn_context::current_session_key().as_deref() == Some(t.root())
                && crate::gateway::visibility::ambient_principal().as_deref() == Some(t.principal())
                && task.metadata[crate::workflow::WORKFLOW_RUN_ID_KEY]
                    .as_str()
                    .is_some_and(|run| {
                        review_kind(Some(t.text()), run, &task.id, approve, true, false, false)
                            == Some(ReviewerKind::User)
                    })
        })
        .ok_or_else(|| AlephError::invalid_input("Workflow review requires user approval"))?;
    Ok((ReviewerKind::User, user.principal().to_owned()))
}

fn review_kind(
    text: Option<&str>,
    run: &str,
    task: &str,
    approve: bool,
    human: bool,
    required: bool,
    grounded: bool,
) -> Option<ReviewerKind> {
    let text = text?;
    if approve && required && !grounded {
        return None;
    }
    let mut words = text.split_whitespace();
    let verb = match words.next() {
        Some("/workflow") => words.next(),
        first => first,
    };
    match verb {
        Some("approve" | "批准" | "reject" | "拒绝") => {
            (matches!(verb, Some("approve" | "批准")) == approve && words.eq([run, task]))
                .then_some(ReviewerKind::User)
        }
        _ if !human => Some(ReviewerKind::LeadAgent),
        _ => None,
    }
}

pub(crate) async fn authorize_step(
    store: &dyn CoordTaskStore,
    task: &CoordTask,
) -> Result<WorkflowActor> {
    let TaskScope::Workflow { run, .. } = &task.scope else {
        return Err(unavailable());
    };
    let actor = WorkflowActor::current()?;
    if !actor
        .tasks(store, run)
        .await?
        .iter()
        .any(|row| row.id == task.id && row.scope == task.scope)
    {
        return Err(unavailable());
    }
    Ok(actor)
}

// Constructed only after checking the root turn and the submitted evidence.
#[derive(Debug, Clone)]
pub(crate) struct ReviewPermit(Vec<String>);

impl ReviewPermit {
    pub(crate) fn comments(&self) -> &[String] {
        &self.0
    }
}

pub(crate) async fn review(
    store: &dyn CoordTaskStore,
    task: &CoordTask,
    approve: bool,
    feedback: Option<&str>,
    grounding: Option<&crate::builtin_tools::team::task_review::GroundingEvidence>,
) -> Result<()> {
    let actor = authorize_step(store, task).await?;
    let TaskScope::Workflow { run, .. } = &task.scope else {
        return Err(unavailable());
    };
    if task.status != CoordTaskStatus::WaitingReview || clarify::is_clarify_task(task) {
        return Err(AlephError::invalid_input(
            "Workflow step is not awaiting review",
        ));
    }
    if let Some(evidence) = grounding {
        evidence.validate().map_err(AlephError::invalid_input)?;
        let value = evidence.value.trim();
        let valid = match evidence.kind.as_str() {
            "exit_code" => value.parse::<i32>().is_ok(),
            "line_count" => value.parse::<u64>().is_ok(),
            "numeric" => value.parse::<f64>().is_ok_and(f64::is_finite),
            _ => false,
        };
        if !valid {
            return Err(AlephError::invalid_input("Invalid workflow measurement"));
        }
    }
    let kind = review_kind(
        Some(actor.0.text()),
        run,
        &task.id,
        approve,
        task.metadata["human_approval_required"] == true,
        acceptance::require_grounding(&task.metadata),
        grounding.is_some(),
    )
    .ok_or_else(|| {
        AlephError::invalid_input("Workflow review requires user approval or grounding")
    })?;
    let id = if kind == ReviewerKind::User {
        actor.0.principal()
    } else {
        actor.0.root()
    };
    let mut target = store
        .read_review_target(task)
        .await?
        .ok_or_else(|| AlephError::invalid_input("No finished workflow attempt"))?;
    // Persist evidence and feedback in the same transaction as the verdict.
    let mut notes = Vec::new();
    if let Some(evidence) = grounding {
        notes.push(evidence.audit_comment());
    }
    if let Some(note) = feedback.filter(|s| !s.trim().is_empty()) {
        notes.push(note.to_owned());
    }
    target.workflow_permit = Some(ReviewPermit(notes));
    store
        .review_task_attempt(
            target,
            TaskReviewDecision {
                verdict: if approve {
                    TaskReviewVerdict::Approve
                } else {
                    TaskReviewVerdict::Fail {
                        replacement_result: feedback.map(str::to_owned),
                    }
                },
                reviewer_kind: kind,
                reviewer_id: Some(id.into()),
            },
        )
        .await?
        .require_applied()
}

// Legacy team lookups already check membership. They still require an
// explicit instruction before a model can cause another execution.
pub(crate) fn legacy_direction(task: &CoordTask, action: WorkflowAction) -> Result<()> {
    if matches!(task.scope, TaskScope::Team { .. })
        && matches!(action, WorkflowAction::Resume | WorkflowAction::Retry)
    {
        if let Some(run) = task.metadata[super::compile::WORKFLOW_RUN_ID_KEY].as_str() {
            require_direction(run, action, false)?;
        }
    }
    Ok(())
}

#[cfg(test)]
tokio::task_local! { pub(crate) static LEGACY_TEST_TEXT: String; }

pub(crate) fn require_direction(run: &str, action: WorkflowAction, unknown: bool) -> Result<()> {
    #[cfg(test)]
    if let Ok(allowed) = LEGACY_TEST_TEXT.try_with(|text| directed(text, run, action, unknown)) {
        return if allowed {
            Ok(())
        } else {
            Err(direction_error(run, action, unknown))
        };
    }
    if directed(WorkflowActor::current()?.0.text(), run, action, unknown) {
        return Ok(());
    }
    Err(direction_error(run, action, unknown))
}

fn direction_error(run: &str, action: WorkflowAction, unknown: bool) -> AlephError {
    let request = if unknown {
        format!("retry {run} accept-duplicate-risk")
    } else if action == WorkflowAction::Resume {
        format!("resume {run}")
    } else {
        format!("retry {run}")
    };
    AlephError::invalid_input(format!(
        "The initiating user must explicitly request `{request}`"
    ))
}

pub(crate) async fn cancel_step(store: &dyn CoordTaskStore, task: &CoordTask) -> Result<()> {
    change(store, task, Some(CoordTaskStatus::Cancelled), None).await
}

async fn change(
    store: &dyn CoordTaskStore,
    task: &CoordTask,
    status: Option<CoordTaskStatus>,
    metadata: Option<TaskMetadataUpdate>,
) -> Result<()> {
    store
        .update_task_if_current(
            task,
            CoordTaskUpdate {
                status,
                metadata,
                ..Default::default()
            },
        )
        .await?
        .ok_or_else(|| AlephError::invalid_input("Workflow step changed during control"))?;
    Ok(())
}

pub(crate) async fn control(
    actor: &WorkflowActor,
    run_id: &str,
    action: WorkflowAction,
    store: &dyn CoordTaskStore,
) -> Result<MaterializedWorkflow> {
    let tasks = actor.tasks(store, run_id).await?;
    apply_run(store, run_id, action, tasks, actor.0.text()).await
}

// Preflight and individual controls must agree on which rows can change.
// Cancellation retains the dispatch receipt for diagnostics, not for retry.
fn recovery_applies(task: &CoordTask, action: WorkflowAction) -> bool {
    use CoordTaskStatus::*;
    match (action, task.status) {
        (WorkflowAction::Resume, Paused) => {
            !clarify::clarify_delivered(&task.metadata)
                && clarify::clarify_delivery_pending_at(&task.metadata).is_none()
        }
        (WorkflowAction::Resume, status) => {
            !status.is_terminal() && paused_from(&task.metadata).is_some()
        }
        (WorkflowAction::Retry, Failed) => true,
        (WorkflowAction::Retry, Paused) => !task.metadata[UNKNOWN].is_null(),
        _ => false,
    }
}

async fn apply_run(
    store: &dyn CoordTaskStore,
    run_id: &str,
    action: WorkflowAction,
    tasks: Vec<CoordTask>,
    text: &str,
) -> Result<MaterializedWorkflow> {
    let unknown = tasks
        .iter()
        .any(|t| recovery_applies(t, action) && !t.metadata[UNKNOWN].is_null());
    if matches!(action, WorkflowAction::Resume | WorkflowAction::Retry)
        && !directed(text, run_id, action, unknown)
    {
        return Err(direction_error(run_id, action, unknown));
    }
    let mut task_ids = Vec::new();
    for task in tasks {
        if apply_step(store, &task, action).await? {
            task_ids.push(task.id);
        }
    }
    Ok(MaterializedWorkflow {
        run_id: run_id.to_owned(),
        task_ids,
    })
}

pub(crate) async fn apply_step(
    store: &dyn CoordTaskStore,
    task: &CoordTask,
    action: WorkflowAction,
) -> Result<bool> {
    use CoordTaskStatus::*;
    let TaskScope::Workflow { run, .. } = &task.scope else {
        return Err(unavailable());
    };
    if matches!(action, WorkflowAction::Resume | WorkflowAction::Retry) {
        if !recovery_applies(task, action) {
            return Ok(false);
        }
        require_direction(run, action, !task.metadata[UNKNOWN].is_null())?;
    }
    let patch = |from: Option<&str>| {
        Some(TaskMetadataUpdate(
            serde_json::json!({ PAUSED_FROM_KEY: from }),
        ))
    };
    match (action, task.status) {
        (WorkflowAction::Cancel, status) if !status.is_terminal() => {
            // The user already receives the control receipt. Suppress the
            // extra terminal push in the same transaction as cancellation.
            change(store, task, Some(Cancelled), Some(TaskMetadataUpdate(serde_json::json!({
                crate::workflow::WORKFLOW_NOTIFIED_KEY: crate::workflow::compile::now_epoch_secs(),
                crate::workflow::WORKFLOW_NOTIFIED_BY_KEY: crate::workflow::NOTIFIED_BY_CANCEL,
            })))).await?
        }
        (WorkflowAction::Pause, Pending | Blocked) => {
            change(store, task, Some(Paused), patch(None)).await?
        }
        (WorkflowAction::Pause, WaitingReview) => {
            change(
                store,
                task,
                Some(Paused),
                patch(Some(PAUSED_FROM_WAITING_REVIEW)),
            )
            .await?
        }
        (WorkflowAction::Pause, InProgress) => {
            // The store checks the dispatch ledger under the same write lock.
            // An already handed-off attempt keeps running until settlement.
            change(
                store,
                task,
                Some(Paused),
                patch(Some(PAUSED_FROM_IN_PROGRESS)),
            )
            .await?
        }
        (WorkflowAction::Resume, Paused) => {
            let restore = if paused_from(&task.metadata) == Some(PAUSED_FROM_WAITING_REVIEW) {
                WaitingReview
            } else {
                Pending
            };
            change(store, task, Some(restore), patch(None)).await?;
        }
        (WorkflowAction::Resume, _) => change(store, task, None, patch(None)).await?,
        (WorkflowAction::Retry, _) => {
            store.retry_task(task).await?.ok_or_else(|| {
                AlephError::invalid_input("Workflow attempt changed before retry")
            })?;
        }
        _ => return Ok(false),
    }
    Ok(true)
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use crate::tasks::coordination::retry::{retry_decision, RetryDecision};
    use crate::workflow::WorkflowRunBudget;

    #[test]
    fn control_review_matrix() {
        let reviewer = |text, human, grounded| {
            review_kind(text, "run-1", "task-1", true, human, true, grounded)
        };
        assert_eq!(reviewer(None, false, true), None); // A child has no root turn.
        assert_eq!(reviewer(Some("check"), false, false), None);
        assert_eq!(
            reviewer(Some("check"), false, true),
            Some(ReviewerKind::LeadAgent)
        );
        assert_eq!(reviewer(Some("check"), true, true), None);
        assert_eq!(
            reviewer(Some("/workflow approve run-2 task-1"), true, true),
            None
        );
        assert_eq!(
            reviewer(Some("/workflow approve run-1 task-1"), true, true),
            Some(ReviewerKind::User)
        );
        assert_eq!(
            reviewer(Some("/workflow approve run-1 task-1"), true, false),
            None
        );
        assert_eq!(
            reviewer(Some("/workflow reject run-1 task-1"), false, true),
            None
        );
    }

    #[test]
    fn control_unknown_retry() {
        let run = "run-1";
        let mut unknown_attempts = 1;
        for text in [
            "",
            "/workflow resume run-1",
            "/workflow retry run-1",
            "/workflow retry run-10 accept-duplicate-risk",
            "do not /workflow retry run-1 accept-duplicate-risk",
        ] {
            if directed(text, run, WorkflowAction::Retry, true) {
                unknown_attempts += 1;
            }
            assert!(!directed(text, run, WorkflowAction::Resume, true));
        }
        assert_eq!(unknown_attempts, 1);
        assert!(directed(
            "/workflow retry run-1 accept-duplicate-risk",
            run,
            WorkflowAction::Retry,
            true
        ));
        assert!(!directed(
            "/workflow retry run-1 accept-duplicate-risk change-plan",
            run,
            WorkflowAction::Retry,
            true
        ));
        let budget = WorkflowRunBudget::capped(3);
        let mut confirmed_attempts = 0;
        while budget.try_charged(1).is_ok() {
            confirmed_attempts += 1;
            if retry_decision(confirmed_attempts, 1) == RetryDecision::GiveUp {
                break;
            }
        }
        assert_eq!(confirmed_attempts, 2);
        assert_eq!(budget.remaining(), 1);
    }

    #[test]
    fn control_legacy_run() {
        let run = "old-42";
        assert!(!directed("pause old-42", run, WorkflowAction::Pause, false));
        assert!(!directed(
            "cancel old-42",
            run,
            WorkflowAction::Cancel,
            false
        ));
        assert!(directed(
            "/workflow resume old-42",
            run,
            WorkflowAction::Resume,
            false
        ));
        assert!(!directed(
            "/workflow resume template",
            run,
            WorkflowAction::Resume,
            false
        ));
        assert!(!directed(
            "/workflow resume old-41",
            run,
            WorkflowAction::Resume,
            false
        ));
        assert!(!directed(
            "/workflow resume old-42",
            run,
            WorkflowAction::Retry,
            false
        ));
        assert!(directed(
            "/workflow rerun_failed old-42",
            run,
            WorkflowAction::Retry,
            false
        ));
    }
}

#[cfg(test)]
mod stop_tests;

#[cfg(test)]
mod store_tests {
    use super::*;
    use crate::tasks::coordination::{
        store::SqliteCoordTaskStore, NewCoordTask, Priority, ScheduledClaim, ScheduledRunOutcome,
        SettlementDisposition, TaskRunStatus,
    };

    #[tokio::test]
    async fn session_settlement_tracks_failure_reopen_cancel_and_unrouted_runs() {
        use crate::tasks::coordination::store::launch_tests::diamond;
        use rusqlite::Connection;
        use serde_json::json;
        for routed in [true, false] {
            let store = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
            store.migrate().await.unwrap();
            let mut graph = diamond();
            if routed {
                graph.snapshot["notification_origin"] = json!(["telegram", "123"]);
            }
            let run = store.commit_launch(&graph).await.unwrap();
            let set_status = |status: &str| {
                let handle = store.connection_handle();
                let id = run.task_ids[0].clone();
                let status = status.to_owned();
                async move {
                    handle
                        .lock()
                        .await
                        .execute(
                            "UPDATE coord_tasks SET status=?1 WHERE id=?2",
                            rusqlite::params![status, id],
                        )
                        .unwrap();
                }
            };
            set_status("failed").await;
            let mut ready = store.workflow_notifications().await.unwrap();
            if !routed {
                assert!(ready.is_empty());
                continue;
            }
            let (generation, failed) = ready.pop().unwrap();
            assert_eq!(failed.tasks.len(), 4);
            assert!(failed.tasks[1..]
                .iter()
                .all(|t| t.status == CoordTaskStatus::Unsatisfiable));
            set_status("pending").await;
            assert!(!store.claim_workflow_notification(generation).await.unwrap());
            set_status("failed").await;
            let generation = store.workflow_notifications().await.unwrap()[0].0;
            assert!(store.claim_workflow_notification(generation).await.unwrap());
            assert!(!store.claim_workflow_notification(generation).await.unwrap());
            set_status("pending").await;
            let task = store.get_task(&run.task_ids[0]).await.unwrap().unwrap();
            assert!(apply_step(&store, &task, WorkflowAction::Cancel)
                .await
                .unwrap());
            assert!(store.workflow_notifications().await.unwrap().is_empty());
        }
    }

    #[tokio::test]
    async fn control_resume_ignores_cancelled_unknown_dispatch() {
        use crate::tasks::coordination::CompiledLaunch;
        use serde_json::json;

        let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let mut launch = CompiledLaunch::new(
            "root",
            "principal",
            "scope",
            "message",
            "revision",
            ("parent", true),
            json!({}),
        )
        .unwrap();
        for step in ["independent", "unknown"] {
            launch.tasks.push(NewCoordTask {
                team_id: None,
                subject: step.into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: vec![],
                metadata: json!({
                    "workflow_run_id": launch.run_id, "workflow_step": step,
                    "workflow_definition_revision": "revision", "managed_by": "dispatcher"
                }),
            });
        }
        let run = store.commit_launch(&launch).await.unwrap();
        let rows = || store.launch_tasks("root", "principal", "scope", &run.run_id);
        let tasks = rows().await.unwrap();
        let independent = &tasks[0];
        let unknown = &tasks[1];
        apply_step(&store, independent, WorkflowAction::Pause)
            .await
            .unwrap();
        let claim = store
            .claim_scoped(&unknown.scope, unknown, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        let outcome = ScheduledRunOutcome {
            status: TaskRunStatus::Abandoned,
            summary: None,
            error: None,
            update: CoordTaskUpdate {
                status: Some(CoordTaskStatus::Paused),
                metadata: Some(TaskMetadataUpdate(
                    json!({ UNKNOWN: claim.claim_id().as_str() }),
                )),
                ..Default::default()
            },
        };
        assert_eq!(
            store.settle_scheduled_run(&claim, outcome).await.unwrap(),
            SettlementDisposition::Applied
        );

        let text = format!("resume {}", run.run_id);
        LEGACY_TEST_TEXT
            .scope(text.clone(), async {
                // A live unknown dispatch must block the entire run before the first write.
                assert!(apply_run(
                    &store,
                    &run.run_id,
                    WorkflowAction::Resume,
                    rows().await.unwrap(),
                    &text
                )
                .await
                .is_err());
                let paused = rows().await.unwrap();
                assert!(paused.iter().all(|t| t.status == CoordTaskStatus::Paused));
                assert!(apply_step(&store, &paused[1], WorkflowAction::Resume)
                    .await
                    .is_err());
                cancel_step(&store, &paused[1]).await.unwrap();
                let resumed = apply_run(
                    &store,
                    &run.run_id,
                    WorkflowAction::Resume,
                    rows().await.unwrap(),
                    &text,
                )
                .await
                .unwrap();
                assert_eq!(resumed.task_ids, vec![independent.id.clone()]);
                let after = rows().await.unwrap();
                assert_eq!(after[0].status, CoordTaskStatus::Pending);
                assert_eq!(after[1].status, CoordTaskStatus::Cancelled);
                assert_eq!(after[1].metadata[UNKNOWN], claim.claim_id().as_str());
                assert!(!apply_step(&store, &after[1], WorkflowAction::Retry)
                    .await
                    .unwrap());
            })
            .await;
    }

    #[tokio::test]
    async fn control_cancel_late_success() {
        let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let create = |step: &str, blocked_by| NewCoordTask {
            team_id: None,
            subject: step.into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by,
            metadata: serde_json::json!({"managed_by":"dispatcher", "workflow_run_id":"run-1", "workflow_step":step}),
        };
        let scope = |step: &str| TaskScope::Workflow {
            root: "root".into(),
            run: "run-1".into(),
            step: step.into(),
        };
        let first = store
            .create_scoped(&scope("a"), create("a", vec![]))
            .await
            .unwrap();
        let next = store
            .create_scoped(&scope("b"), create("b", vec![first.id.clone()]))
            .await
            .unwrap();
        let claim = store
            .claim_scoped(&first.scope, &first, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        cancel_step(&store, &claim).await.unwrap();
        let outcome = ScheduledRunOutcome {
            status: TaskRunStatus::Completed,
            summary: None,
            error: None,
            update: CoordTaskUpdate {
                status: Some(CoordTaskStatus::Completed),
                ..Default::default()
            },
        };
        assert_eq!(
            store.settle_scheduled_run(&claim, outcome).await.unwrap(),
            SettlementDisposition::Stale
        );
        assert_eq!(
            store.get_task(&first.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Cancelled
        );
        let after_cancel = store.get_task(&next.id).await.unwrap().unwrap();
        assert_eq!(after_cancel.status, CoordTaskStatus::Unsatisfiable);
        let success_edge_starts = usize::from(
            store
                .claim_scoped(&after_cancel.scope, &after_cancel, ScheduledClaim::Run)
                .await
                .unwrap()
                .is_some(),
        );
        assert_eq!(success_edge_starts, 0);
        // A run-level cancellation holds the original blocked snapshot.
        cancel_step(&store, &next).await.unwrap();
        assert_eq!(
            store.get_task(&next.id).await.unwrap().unwrap().status,
            CoordTaskStatus::Cancelled
        );
    }

    #[tokio::test]
    async fn control_untrusted_step_cannot_forge_review_or_retry() {
        use crate::tasks::coordination::{ReviewDisposition, TaskControl};
        let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let scope = TaskScope::Workflow {
            root: "root".into(),
            run: "run".into(),
            step: "step".into(),
        };
        let task = store.create_scoped(&scope, NewCoordTask {
            team_id: None, subject: "step".into(), description: String::new(), owner: Some("worker".into()), priority: Priority::Normal, blocked_by: vec![],
            metadata: serde_json::json!({"managed_by":"dispatcher", "lead_review_required":true, "require_grounding":true}),
        }).await.unwrap();
        assert!(store
            .control_task(&task.id, TaskControl::Pause)
            .await
            .is_err());
        let claim = store
            .claim_scoped(&scope, &task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        let outcome = ScheduledRunOutcome {
            status: TaskRunStatus::Completed,
            summary: None,
            error: None,
            update: CoordTaskUpdate {
                status: Some(CoordTaskStatus::WaitingReview),
                ..Default::default()
            },
        };
        assert_eq!(
            store.settle_scheduled_run(&claim, outcome).await.unwrap(),
            SettlementDisposition::Applied
        );
        let waiting = store.get_task(&task.id).await.unwrap().unwrap();
        assert!(review(&store, &waiting, true, None, None).await.is_err());
        assert_eq!(
            store
                .submit_review(
                    &waiting,
                    TaskReviewDecision {
                        verdict: TaskReviewVerdict::Approve,
                        reviewer_kind: ReviewerKind::User,
                        reviewer_id: Some("worker".into()),
                    }
                )
                .await
                .unwrap(),
            ReviewDisposition::Stale
        );
        assert!(store.retry_task(&waiting).await.is_err());
        assert_eq!(
            store.get_task(&task.id).await.unwrap().unwrap().status,
            CoordTaskStatus::WaitingReview
        );
    }
}
