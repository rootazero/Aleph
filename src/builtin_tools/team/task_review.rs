//! `TaskReviewTool` — the team leader's explicit acceptance/verification tool
//! (strategy round 2, group-chat path). After reading a member's submitted
//! deliverable (`task_read_artifact`), the leader accepts or rejects the owning
//! coord_task. Approval unblocks dependents. Rejection requeues ordinary team
//! tasks with feedback and fails Workflow steps until a user requests retry.
//! Mirrors
//! `WorkflowStepReviewTool` but uses a flat verdict arg and carries a soft
//! leader-only guard (a non-leader caller is a no-op — prompt-gating is the
//! primary gate; this is defense-in-depth, R7/R9).

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::builtin_tools::acting_agent::acting_agent_id;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::acceptance::require_grounding;
use crate::tasks::coordination::{
    CoordTaskStatus, CoordTaskStore, TaskReviewDecision, TaskReviewVerdict,
};
use crate::teams::TeamStore;
use crate::tools::AlephTool;
use crate::workflow::{control, WORKFLOW_RUN_ID_KEY};

/// Accept / reject discriminator (snake_case on the wire).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ReviewDecision {
    Approve,
    Reject,
}

/// Reviewer-side anchor evidence backing an approval — a real measurement the
/// reviewer performed (not the submitter's self-report). `kind` uses the same
/// closed truth vocabulary as loop_graph anchor nodes (one anchor language
/// system-wide).
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct GroundingEvidence {
    /// exit_code | numeric | line_count
    pub kind: String,
    /// The real command run / independent data source consulted
    pub source: String,
    /// The measured value (exit code, number, line count)
    pub value: String,
    /// Optional context note
    #[serde(default)]
    pub note: Option<String>,
}

impl GroundingEvidence {
    pub(crate) fn validate(&self) -> std::result::Result<(), String> {
        if !grounding_kind_valid(&self.kind) {
            return Err(format!(
                "grounding.kind '{}' invalid — must be one of exit_code | numeric | line_count",
                self.kind
            ));
        }
        if self.source.trim().is_empty() || self.value.trim().is_empty() {
            return Err("grounding.source and grounding.value must be non-empty".into());
        }
        Ok(())
    }

    /// Keep evidence visible through the existing task trace and comment API.
    pub(crate) fn audit_comment(&self) -> String {
        let mut line = format!(
            "[grounding] kind={} source={} value={}",
            self.kind, self.source, self.value
        );
        if let Some(note) = &self.note {
            line.push_str(" note=");
            line.push_str(note);
        }
        line
    }
}

/// Closed grounding vocabulary — aligned with the loop_graph anchor truth set.
fn grounding_kind_valid(kind: &str) -> bool {
    matches!(kind, "exit_code" | "numeric" | "line_count")
}

/// Whether this review call must be bounced for missing grounding evidence.
/// Only approvals are gated: a rejection is naturally conservative. Pure /
/// host-testable.
#[must_use]
pub(crate) fn needs_grounding_bounce(
    decision: ReviewDecision,
    metadata: &serde_json::Value,
    has_grounding: bool,
) -> bool {
    matches!(decision, ReviewDecision::Approve) && require_grounding(metadata) && !has_grounding
}

/// Arguments for `task_review`.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct TaskReviewArgs {
    /// The coord_task to accept or reject — the id you handed the member when
    /// assigning, which the member echoes back on submit.
    pub task_id: String,
    /// `approve` → the task is completed and downstream dependents unblock;
    /// `reject` → ordinary team tasks are requeued. Workflow steps fail until
    /// the user directs a retry.
    pub decision: ReviewDecision,
    /// Optional feedback, stored on the task (shown to the owner on a reject).
    #[serde(default)]
    pub feedback: Option<String>,
    /// Grounding evidence backing an approval (a measurement you ran yourself,
    /// or one collected via subagent(agent_type='loop-auditor')). Required to
    /// approve when the task carries `require_grounding: true`.
    #[serde(default)]
    pub grounding: Option<GroundingEvidence>,
}

/// Output from `task_review`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskReviewOutput {
    pub task_id: String,
    pub status: String,
    /// On approve: the subjects of tasks whose dependencies are now all
    /// satisfied, so the leader knows what to assign next. Empty on reject /
    /// when nothing newly unblocks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub newly_unblocked: Vec<String>,
    /// Human-facing note (e.g. why a non-leader call was ignored).
    pub message: String,
}

impl TaskReviewOutput {
    fn not_found(task_id: String) -> Self {
        Self {
            task_id,
            status: "not_found".into(),
            newly_unblocked: Vec::new(),
            message: "no coord_task with that id — nothing to review".into(),
        }
    }
}

/// Keep the response paired with the transition submitted to the store.
/// Only ordinary team rejections may schedule another attempt immediately.
fn team_verdict(
    decision: ReviewDecision,
    legacy_workflow: bool,
    feedback: Option<&str>,
) -> (TaskReviewVerdict, CoordTaskStatus, &'static str) {
    match decision {
        ReviewDecision::Approve => (
            TaskReviewVerdict::Approve,
            CoordTaskStatus::Completed,
            "approved → completed",
        ),
        ReviewDecision::Reject if legacy_workflow => (
            TaskReviewVerdict::Fail {
                replacement_result: feedback.map(str::to_owned),
            },
            CoordTaskStatus::Failed,
            "Workflow step rejected. A retry requires user direction.",
        ),
        ReviewDecision::Reject => (
            TaskReviewVerdict::Requeue,
            CoordTaskStatus::Pending,
            "rejected → re-queued (pending)",
        ),
    }
}

/// Soft leader-only guard. `leader` is the resolved team leader.
///
/// `None` may ONLY mean "this task carries no team". It must never reach here
/// meaning "the team could not be read", which is what `ScopedTeamStore`
/// returns — `Ok(None)` — for a team the caller does not own. Consuming that
/// fail-closed answer as `leader == None` inverted it into a permission: any
/// caller could flip any other user's coord task to Completed/ReQueued, unblock
/// its dependents and write feedback into it.
///
/// The ownership question is therefore answered BEFORE this predicate, by
/// `teams::task_team_reachable`, which distinguishes the two cases the way this
/// function cannot. Pure / host-testable.
#[must_use]
fn is_authorized(caller: &str, leader: Option<&str>) -> bool {
    leader.is_none_or(|l| l == caller)
}

#[derive(Clone)]
pub struct TaskReviewTool {
    coord_store: Arc<dyn CoordTaskStore>,
    team_store: Arc<dyn TeamStore>,
    current_agent_id: String,
}

impl TaskReviewTool {
    /// The agent acting in THIS call — the identity of the running turn, not
    /// the one this tool was constructed with. See [`acting_agent_id`].
    fn actor(&self) -> String {
        acting_agent_id(&self.current_agent_id)
    }

    pub fn new(
        coord_store: Arc<dyn CoordTaskStore>,
        team_store: Arc<dyn TeamStore>,
        current_agent_id: String,
    ) -> Self {
        Self {
            coord_store,
            team_store,
            current_agent_id,
        }
    }
}

#[async_trait]
impl AlephTool for TaskReviewTool {
    const NAME: &'static str = "task_review";
    const DESCRIPTION: &'static str =
        "Accept or reject a team member's submitted deliverable (leader only). \
         Call this after reading the member's artifact (task_read_artifact) for \
         a task the member submitted: decision='approve' marks the task \
         completed and unblocks dependents; decision='reject' requeues ordinary \
         team tasks and fails Workflow steps until the user requests a retry. \
         Put what to fix in `feedback`. The \
         member's result is a self-report, not a verified fact: before approving \
         claims with external side-effects (files written, requests sent, things \
         published), verify the handle it returned (path, URL, id) yourself. \
         Tasks created with require_grounding=true bounce approvals lacking the \
         `grounding` evidence field (kind: exit_code | numeric | line_count).";

    type Args = TaskReviewArgs;
    type Output = TaskReviewOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        // Resolve the task + its team leader for the soft authz check. A missing
        // task is a graceful no-op (the id may be freeform, not a coord_task).
        let Some(task) = self
            .coord_store
            .get_task(&args.task_id)
            .await
            .ok()
            .flatten()
        else {
            return Ok(TaskReviewOutput::not_found(args.task_id));
        };
        // Never reveal a foreign task through review errors or evidence validation.
        use crate::tasks::coordination::TaskScope;
        if matches!(task.scope, TaskScope::Workflow { .. }) {
            if control::authorize_step(self.coord_store.as_ref(), &task)
                .await
                .is_err()
            {
                return Ok(TaskReviewOutput::not_found(args.task_id));
            }
            let approve = matches!(args.decision, ReviewDecision::Approve);
            control::review(
                self.coord_store.as_ref(),
                &task,
                approve,
                args.feedback.as_deref(),
                args.grounding.as_ref(),
            )
            .await?;
            return Ok(TaskReviewOutput {
                task_id: args.task_id,
                status: if approve { "completed" } else { "failed" }.into(),
                newly_unblocked: Vec::new(),
                message: if approve {
                    "Workflow step approved"
                } else {
                    "Workflow step rejected. A retry requires user direction."
                }
                .into(),
            });
        }
        if crate::teams::task_access(
            self.coord_store.as_ref(),
            Some(self.team_store.as_ref()),
            &task,
            crate::teams::TaskAccess::Review,
        )
        .await
        .is_err()
        {
            return Ok(TaskReviewOutput::not_found(args.task_id));
        }
        let leader = match task.team_id.as_deref() {
            Some(team_id) => match self.team_store.get_team(team_id).await {
                Ok(Some(t)) => Some(t.leader_id),
                Ok(None) => None,
                Err(e) => {
                    warn!(error = %e, team_id = %team_id, "failed to get team for authorization");
                    return Err(AlephError::tool(format!("team store error: {e}")));
                }
            },
            None => None,
        };
        if !is_authorized(&self.actor(), leader.as_deref()) {
            warn!(
                task_id = %args.task_id,
                caller = %self.actor(),
                "task_review ignored: caller is not the team leader"
            );
            return Ok(TaskReviewOutput {
                task_id: args.task_id,
                status: "forbidden".into(),
                newly_unblocked: Vec::new(),
                message: "only the team leader can review tasks — ignored".into(),
            });
        }

        if let Some(grounding) = &args.grounding {
            grounding
                .validate()
                .map_err(|error| AlephError::tool(format!("task_review: {error}")))?;
        }
        if needs_grounding_bounce(args.decision, &task.metadata, args.grounding.is_some()) {
            return Ok(TaskReviewOutput {
                task_id: args.task_id,
                status: "grounding_required".into(),
                newly_unblocked: Vec::new(),
                message: "this task requires grounding evidence to approve: run a real \
                          measurement yourself (test/probe → exit_code, count → numeric, \
                          output size → line_count) — or spawn \
                          subagent(agent_type='loop-auditor') to collect it independently \
                          — then re-call task_review with the `grounding` field filled"
                    .into(),
            });
        }

        let (verdict, status, message) = team_verdict(
            args.decision,
            task.metadata[WORKFLOW_RUN_ID_KEY].is_string(),
            args.feedback.as_deref(),
        );
        let (reviewer_kind, reviewer_id) = control::shared_reviewer(
            &task,
            matches!(args.decision, ReviewDecision::Approve),
            self.actor(),
        )?;
        debug!(task_id = %args.task_id, ?status, "task_review verdict");
        self.coord_store
            .submit_review(
                &task,
                TaskReviewDecision {
                    verdict,
                    reviewer_kind,
                    reviewer_id: Some(reviewer_id),
                },
            )
            .await?
            .require_applied()?;
        if let Some(fb) = args.feedback.as_deref().filter(|f| !f.trim().is_empty()) {
            let _ = self
                .coord_store
                .add_task_comment(&args.task_id, &self.actor(), fb)
                .await;
        }
        if let Some(grounding) = &args.grounding {
            let _ = self
                .coord_store
                .add_task_comment(&args.task_id, &self.actor(), &grounding.audit_comment())
                .await;
        }

        let newly_unblocked = match args.decision {
            ReviewDecision::Approve => self
                .coord_store
                .get_newly_unblocked(&args.task_id)
                .await
                .unwrap_or_default()
                .into_iter()
                .map(|t| t.subject)
                .collect(),
            ReviewDecision::Reject => Vec::new(),
        };

        Ok(TaskReviewOutput {
            task_id: args.task_id,
            status: status.as_str().to_string(),
            newly_unblocked,
            message: message.into(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::coordination::{
        store::SqliteCoordTaskStore, CoordTaskUpdate, NewCoordTask, Priority, ScheduledClaim,
        ScheduledRunOutcome, SettlementDisposition, TaskRunStatus, TaskScope,
    };
    use crate::teams::{NewTeam, SqliteTeamStore};
    use serde_json::json;

    async fn review_tool() -> TaskReviewTool {
        let store = SqliteCoordTaskStore::new(rusqlite::Connection::open_in_memory().unwrap());
        store.migrate().await.unwrap();
        let teams = SqliteTeamStore::new(rusqlite::Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        TaskReviewTool::new(Arc::new(store), Arc::new(teams), "lead".into())
    }

    fn submission(team_id: Option<String>, metadata: serde_json::Value) -> NewCoordTask {
        NewCoordTask {
            team_id,
            subject: "deliverable".into(),
            description: String::new(),
            owner: Some("worker".into()),
            priority: Priority::Normal,
            blocked_by: vec![],
            metadata,
        }
    }

    fn reject(task_id: &str) -> TaskReviewArgs {
        TaskReviewArgs {
            task_id: task_id.into(),
            decision: ReviewDecision::Reject,
            feedback: Some("needs tests".into()),
            grounding: None,
        }
    }

    #[tokio::test]
    async fn control_task_review_foreign_workflow_matches_missing() {
        use crate::routing::session_key::SessionKey;
        use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};

        let tool = review_tool().await;
        let task = tool
            .coord_store
            .create_scoped(
                &TaskScope::Workflow {
                    root: SessionKey::main("alice").to_key_string(),
                    run: "run-1".into(),
                    step: "step".into(),
                },
                submission(None, json!({})),
            )
            .await
            .unwrap();
        let other = TurnContext {
            session_key: SessionKey::main("bob"),
            run_id: "other-turn".into(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        TURN_CONTEXT
            .scope(other, async {
                let missing = tool.call(reject("missing")).await.unwrap();
                assert_eq!(missing.status, "not_found");
                let mut foreign = tool.call(reject(&task.id)).await.unwrap();
                assert_eq!(foreign.task_id, task.id);
                // Only the echoed request ID may differ.
                foreign.task_id = missing.task_id.clone();
                assert_eq!(
                    serde_json::to_value(foreign).unwrap(),
                    serde_json::to_value(missing).unwrap()
                );
            })
            .await;
        assert_eq!(
            tool.coord_store
                .get_task(&task.id)
                .await
                .unwrap()
                .unwrap()
                .status,
            CoordTaskStatus::Pending
        );
    }

    #[tokio::test]
    async fn control_task_review_only_legacy_workflow_requires_directed_retry() {
        use crate::builtin_tools::team::workflow_step::{
            WorkflowStepReviewArgs, WorkflowStepReviewTool,
        };
        use crate::workflow::control::LEGACY_TEST_TEXT;

        let tool = review_tool().await;
        let team = tool
            .team_store
            .create_team(NewTeam {
                name: "reviewers".into(),
                description: String::new(),
                leader_id: "lead".into(),
            })
            .await
            .unwrap();
        let store = &tool.coord_store;
        for (metadata, expected) in [
            (json!({}), CoordTaskStatus::Pending),
            (json!({"workflow_run_id":"old-42"}), CoordTaskStatus::Failed),
        ] {
            let task = store
                .create_task(submission(Some(team.id.clone()), metadata))
                .await
                .unwrap();
            let claim = store
                .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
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
            let result = tool.call(reject(&task.id)).await.unwrap();
            assert_eq!(result.status, expected.as_str());
            let current = || store.get_task(&task.id);
            assert_eq!(current().await.unwrap().unwrap().status, expected);
            if expected == CoordTaskStatus::Failed {
                assert!(result.message.contains("retry"));
                let step = WorkflowStepReviewTool::new(Arc::clone(store), "lead".into())
                    .with_team_store(Some(Arc::clone(&tool.team_store)));
                let retry = || {
                    step.call(WorkflowStepReviewArgs::Retry {
                        task_id: task.id.clone(),
                    })
                };
                assert!(LEGACY_TEST_TEXT
                    .scope("retry old-41".into(), retry())
                    .await
                    .is_err());
                assert_eq!(
                    current().await.unwrap().unwrap().status,
                    CoordTaskStatus::Failed
                );
                LEGACY_TEST_TEXT
                    .scope("retry old-42".into(), retry())
                    .await
                    .unwrap();
                assert_eq!(
                    current().await.unwrap().unwrap().status,
                    CoordTaskStatus::Pending
                );
            }
        }
    }

    #[test]
    fn target_status_maps_verdict() {
        for legacy in [false, true] {
            assert!(matches!(
                team_verdict(ReviewDecision::Approve, legacy, None),
                (TaskReviewVerdict::Approve, CoordTaskStatus::Completed, _)
            ));
        }
        assert!(matches!(
            team_verdict(ReviewDecision::Reject, false, None),
            (TaskReviewVerdict::Requeue, CoordTaskStatus::Pending, _)
        ));
        assert!(matches!(
            team_verdict(ReviewDecision::Reject, true, None),
            (TaskReviewVerdict::Fail { .. }, CoordTaskStatus::Failed, _)
        ));
    }

    #[test]
    fn authz_allows_leader_blocks_other_allows_unknown() {
        assert!(is_authorized("alice", Some("alice")), "leader may review");
        assert!(
            !is_authorized("bob", Some("alice")),
            "non-leader is blocked"
        );
        assert!(
            is_authorized("bob", None),
            "unverifiable team → allow (prompt-gating)"
        );
    }

    #[test]
    fn decision_parses_snake_case() {
        let a: ReviewDecision = serde_json::from_str("\"approve\"").unwrap();
        let r: ReviewDecision = serde_json::from_str("\"reject\"").unwrap();
        assert_eq!(a, ReviewDecision::Approve);
        assert_eq!(r, ReviewDecision::Reject);
    }

    #[test]
    fn grounding_bounce_matrix() {
        use serde_json::json;
        let gated = json!({ "require_grounding": true });
        let open = json!({});
        // require on + approve + no evidence → bounce
        assert!(needs_grounding_bounce(
            ReviewDecision::Approve,
            &gated,
            false
        ));
        // require on + approve + evidence → pass
        assert!(!needs_grounding_bounce(
            ReviewDecision::Approve,
            &gated,
            true
        ));
        // require on + reject + no evidence → pass (rejection is conservative)
        assert!(!needs_grounding_bounce(
            ReviewDecision::Reject,
            &gated,
            false
        ));
        // require off + approve + no evidence → pass
        assert!(!needs_grounding_bounce(
            ReviewDecision::Approve,
            &open,
            false
        ));
    }

    #[test]
    fn grounding_kind_is_closed_vocabulary() {
        for k in ["exit_code", "numeric", "line_count"] {
            assert!(grounding_kind_valid(k));
        }
        assert!(!grounding_kind_valid("vibes"));
        assert!(!grounding_kind_valid(""));
    }
}
