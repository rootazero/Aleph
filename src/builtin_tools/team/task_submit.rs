//! `TaskSubmitTool` — submit a structured artifact as the output of a task.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::builtin_tools::acting_agent::acting_agent_id;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::{CoordTaskStatus, CoordTaskStore, CoordTaskUpdate};
use crate::teams::artifacts::{ArtifactStore, ArtifactType, NewArtifact, TaskStatus};
use crate::tools::AlephTool;

// =============================================================================
// Args / Output
// =============================================================================

/// Arguments for submitting a task artifact.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct TaskSubmitArgs {
    /// The task this artifact belongs to
    pub task_id: String,
    /// Kind of artifact being submitted
    pub artifact_type: ArtifactType,
    /// Short title for the artifact
    pub title: String,
    /// Markdown content body
    pub content: String,
    /// Arbitrary structured metadata (optional)
    #[serde(default)]
    pub metadata: serde_json::Value,
}

/// Output from `task_submit`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskSubmitOutput {
    pub artifact_id: String,
    pub task_id: String,
    pub message: String,
}

// =============================================================================
// Tool
// =============================================================================

/// Tool that submits a structured artifact (report, code, review, discovery,
/// challenge) as the output of a task.
#[derive(Clone)]
pub struct TaskSubmitTool {
    store: Arc<dyn ArtifactStore>,
    /// Strategy round 2 (F2): when present and the submitted `task_id` is a real
    /// coord_task, the submit flips it to `WaitingReview` so the leader's
    /// `task_review` picks it up. `None` (no CoordTaskStore wired) keeps the
    /// legacy artifact-only behavior.
    coord_store: Option<Arc<dyn CoordTaskStore>>,
    current_agent_id: String,
    team_store: Option<Arc<dyn crate::teams::TeamStore>>,
}

impl TaskSubmitTool {
    /// The agent acting in THIS call — the identity of the running turn, not
    /// the one this tool was constructed with. See [`acting_agent_id`].
    fn actor(&self) -> String {
        acting_agent_id(&self.current_agent_id)
    }

    pub fn new(
        store: Arc<dyn ArtifactStore>,
        coord_store: Option<Arc<dyn CoordTaskStore>>,
        current_agent_id: String,
    ) -> Self {
        Self {
            store,
            coord_store,
            current_agent_id,
            team_store: None,
        }
    }

    /// Wire the ownership gate — see [`crate::teams::task_team_reachable`].
    #[must_use]
    pub fn with_team_store(mut self, store: Option<Arc<dyn crate::teams::TeamStore>>) -> Self {
        self.team_store = store;
        self
    }
}

#[async_trait]
impl AlephTool for TaskSubmitTool {
    const NAME: &'static str = "task_submit";
    const DESCRIPTION: &'static str =
        "Submit a structured artifact (report, code, review, discovery, challenge) \
         as the output of a task";

    type Args = TaskSubmitArgs;
    type Output = TaskSubmitOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        debug!(
            task_id = %args.task_id,
            artifact_type = %args.artifact_type.as_str(),
            title = %args.title,
            agent_id = %self.actor(),
            "task_submit: creating artifact"
        );

        // Ownership gate, BEFORE the artifact is written. `task_id` here may be
        // freeform (not a coord task at all) — that case is legacy-legal and
        // stays open. What must not happen is submitting into a coord task that
        // exists and belongs to someone else: it would both file an artifact
        // under their task and, below, flip their task to WaitingReview.
        //
        // Fail closed on a store error. The gate used to live in the body of
        // `if let Ok(Some(task)) = …`, so a locked database skipped it
        // entirely — the foreign write the gate exists to prevent. A store
        // error is a denial, never a pass (same rule as
        // `crate::teams::task_team_reachable`).
        let coord_task = match &self.coord_store {
            Some(coord_store) => coord_store.get_task(&args.task_id).await?,
            None => None,
        };
        if let (Some(coord_store), Some(task)) = (&self.coord_store, &coord_task) {
            if crate::teams::task_access(
                coord_store.as_ref(),
                self.team_store.as_deref(),
                task,
                crate::teams::TaskAccess::Edit,
            )
            .await
            .is_err()
            {
                return Err(AlephError::invalid_input(format!(
                    "task '{}' not found",
                    args.task_id
                )));
            }
            let session = crate::routing::session_key::SessionKey::task(
                &self.actor(),
                crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
                &task.id,
            );
            let replaced_attempt = crate::tools::turn_context::TURN_CONTEXT
                .try_with(|turn| {
                    turn.session_key == session
                        && !turn.run_id.is_empty()
                        && crate::tasks::coordination::managed_by_dispatcher(&task.metadata)
                        && (task
                            .claim_id
                            .as_ref()
                            .is_none_or(|claim| claim.as_str() != turn.run_id)
                            || !matches!(
                                task.status,
                                CoordTaskStatus::InProgress | CoordTaskStatus::WaitingReview
                            ))
                })
                .unwrap_or(false);
            if replaced_attempt {
                return Err(AlephError::invalid_input(
                    "task submission conflict: the task attempt changed",
                ));
            }
        }

        let artifact = self
            .store
            .create_artifact(NewArtifact {
                task_id: args.task_id.clone(),
                agent_id: self.actor(),
                artifact_type: args.artifact_type,
                title: args.title,
                content: args.content,
                metadata: args.metadata,
                status: TaskStatus::Pending,
                blocked_by: vec![],
                assignee: None,
                priority: 0,
            })
            .await
            .map_err(|e| AlephError::other(format!("Failed to create artifact: {e}")))?;

        // F2: if this submit is against a real coord_task, flip it to
        // WaitingReview for the leader's task_review. Graceful no-op when the
        // id is freeform (not a coord_task) or no CoordTaskStore is wired (P7).
        //
        // A FAILED flip is not a no-op: the dispatcher only treats a
        // WaitingReview row as reviewable, so swallowing the error made the
        // tool report a handoff that never happened — the leader never
        // reviewed the deliverable and the task was force-failed later.
        // The artifact is already filed at this point, so the error names it.
        if let (Some(coord_store), Some(task)) = (&self.coord_store, &coord_task) {
            let submitted = coord_store
                .update_task_if_current(
                    task,
                    CoordTaskUpdate {
                        status: Some(CoordTaskStatus::WaitingReview),
                        ..Default::default()
                    },
                )
                .await
                .map_err(|error| {
                    AlephError::other(format!(
                        "Artifact '{}' was filed, but task '{}' could not enter waiting_review ({error}).",
                        artifact.id, args.task_id
                    ))
                })?;
            if submitted.is_none() {
                return Err(AlephError::invalid_input(format!(
                    "Artifact '{}' was filed, but task '{}' changed before entering waiting_review.",
                    artifact.id, args.task_id
                )));
            }
        }

        Ok(TaskSubmitOutput {
            artifact_id: artifact.id,
            task_id: artifact.task_id,
            message: format!(
                "Artifact '{}' submitted successfully for task '{}'",
                artifact.title, args.task_id
            ),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The status-flip is store-driven (integration-verified end-to-end); this
    // unit guards the public constructor arity that the registry depends on.
    #[tokio::test]
    async fn replaced_dispatcher_run_cannot_submit_to_the_successor() {
        use crate::routing::session_key::SessionKey;
        use crate::tasks::coordination::{
            store::SqliteCoordTaskStore, NewCoordTask, Priority, ScheduledClaim,
        };
        use crate::teams::artifacts::SqliteArtifactStore;
        use crate::tools::turn_context::{TurnContext, TURN_CONTEXT};
        use rusqlite::Connection;
        use serde_json::json;

        let artifacts = Arc::new(SqliteArtifactStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        artifacts.migrate().await.unwrap();
        let tasks = Arc::new(SqliteCoordTaskStore::new(
            Connection::open_in_memory().unwrap(),
        ));
        tasks.migrate().await.unwrap();
        let task = tasks
            .create_task(NewCoordTask {
                team_id: Some("team".into()),
                subject: "Submit".into(),
                description: String::new(),
                owner: Some("worker".into()),
                priority: Priority::Normal,
                blocked_by: Vec::new(),
                metadata: json!({"managed_by": "dispatcher"}),
            })
            .await
            .unwrap();
        let old = tasks
            .claim_scoped(&task.scope, &task, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        let pending = tasks
            .complete_claim(
                &old,
                CoordTaskUpdate {
                    status: Some(CoordTaskStatus::Pending),
                    ..Default::default()
                },
            )
            .await
            .unwrap()
            .unwrap();
        let new = tasks
            .claim_scoped(&pending.scope, &pending, ScheduledClaim::Run)
            .await
            .unwrap()
            .unwrap();
        let tool = TaskSubmitTool::new(artifacts.clone(), Some(tasks.clone()), "worker".into());
        let args = || TaskSubmitArgs {
            task_id: task.id.clone(),
            artifact_type: ArtifactType::Report,
            title: "Delivery".into(),
            content: "The work".into(),
            metadata: json!({}),
        };
        let turn = |run_id: &str| TurnContext {
            session_key: SessionKey::task(
                "worker",
                crate::teams::run_mode::TEAM_TASK_TASK_TYPE,
                &task.id,
            ),
            run_id: run_id.to_owned(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: None,
            channel_tool_permissions: None,
            unattended: false,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let stale = TURN_CONTEXT
            .scope(turn(old.claim_id().as_str()), tool.call(args()))
            .await;
        assert!(stale
            .unwrap_err()
            .to_string()
            .contains("submission conflict"));
        assert!(artifacts
            .get_artifacts_for_task(&task.id)
            .await
            .unwrap()
            .is_empty());
        let delivered = TURN_CONTEXT
            .scope(turn(new.claim_id().as_str()), tool.call(args()))
            .await;
        assert!(delivered.is_ok());
        assert_eq!(
            tasks.get_task(&task.id).await.unwrap().unwrap().status,
            CoordTaskStatus::WaitingReview
        );
    }

    #[test]
    fn new_takes_optional_coord_store() {
        fn assert_3_arg(
            f: impl Fn(
                Arc<dyn ArtifactStore>,
                Option<Arc<dyn CoordTaskStore>>,
                String,
            ) -> TaskSubmitTool,
        ) {
            let _ = f;
        }
        assert_3_arg(TaskSubmitTool::new);
    }
}
