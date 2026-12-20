//! `TaskCreateTool` — create a new coordination task.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::error::Result;
use crate::sync_primitives::Arc;
use crate::tasks::coordination::acceptance::{with_acceptance_criteria, with_require_grounding};
use crate::tasks::coordination::retry::with_max_retries;
use crate::tasks::coordination::timeout::with_task_timeout;
use crate::tasks::coordination::{CoordTaskStore, NewCoordTask, Priority};
use crate::teams::dispatcher::{MANAGED_BY_DISPATCHER, MANAGED_BY_KEY};
use crate::tools::AlephTool;

// =============================================================================
// Args / Output
// =============================================================================

/// Arguments for creating a coordination task.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct TaskCreateArgs {
    /// Short subject line for the task
    pub subject: String,
    /// Detailed description of the task
    #[serde(default)]
    pub description: Option<String>,
    /// Team ID to associate the task with
    #[serde(default)]
    pub team_id: Option<String>,
    /// Agent ID of the task owner
    #[serde(default)]
    pub owner: Option<String>,
    /// List of task IDs that must complete before this task can start
    #[serde(default)]
    pub blocked_by: Option<Vec<String>>,
    /// Priority: low, normal, high, critical (default: normal)
    #[serde(default)]
    pub priority: Option<String>,
    /// Definition of done: a checklist the task must satisfy before it counts as
    /// complete. Each item is surfaced to the executing agent (so it knows the
    /// bar up front) and to the reviewer at the approval gate (so the verdict is
    /// grounded). Optional — omit for tasks with no explicit acceptance bar.
    #[serde(default)]
    pub acceptance_criteria: Option<Vec<String>>,
    /// Require the reviewer to attach grounding evidence (a real measurement:
    /// exit_code / numeric / line_count) before this task can be approved.
    /// Use for tasks with verifiable side effects (tests, builds, published
    /// output); leave off for tasks with nothing measurable (prose review).
    #[serde(default)]
    pub require_grounding: Option<bool>,
    /// How many times the dispatcher should automatically re-run this task if an
    /// attempt fails or times out, before marking it failed for good. Each retry
    /// resumes with the prior attempts' context (run log + exit journal), so the
    /// re-run continues rather than starting over. Omit to use the team
    /// dispatcher's default; `0` makes the first failure terminal.
    #[serde(default)]
    pub max_retries: Option<u32>,
    /// Per-task wall-clock timeout in seconds (defaults to the global
    /// `task_timeout_secs`). Accepts the legacy `timeout_secs` spelling.
    #[serde(default, alias = "timeout_secs")]
    pub timeout_seconds: Option<u64>,
    /// Optional metadata. Set `execution_mode` to a concrete Aleph mode ID for
    /// native agents. Omit it for the default Chat mode. ACP does not support it.
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
}

/// Output from task creation.
#[derive(Debug, Clone, Serialize)]
pub struct TaskCreateOutput {
    pub task_id: String,
    pub subject: String,
    pub status: String,
    pub owner: Option<String>,
    pub message: String,
}

// =============================================================================
// Tool
// =============================================================================

/// Tool that creates a new coordination task.
///
/// Only explicit team tasks are scheduled. Session tasks track progress.
#[derive(Clone)]
pub struct TaskCreateTool {
    store: Arc<dyn CoordTaskStore>,
    /// Shared wake handle for the dispatcher loop (None outside the server).
    dispatch_signal: Option<Arc<tokio::sync::Notify>>,
    /// The ownership gate — see [`crate::teams::task_team_reachable`].
    ///
    /// `teams/scoped.rs`'s census splits coord-task surfaces into LIST (retain)
    /// and ADDRESSED (refuse). This is a third shape it did not name: a
    /// CREATION surface that addresses a team by a caller-supplied id. Without
    /// the gate, `task_create { team_id: "<someone else's team>" }` writes a
    /// row onto that person's task board — the dispatcher then picks it up and
    /// runs it under their team. Worse than the read this census was written
    /// for, and invisible for the same reason: the write succeeds.
    team_store: Option<Arc<dyn crate::teams::TeamStore>>,
}

impl TaskCreateTool {
    pub fn new(
        store: Arc<dyn CoordTaskStore>,
        dispatch_signal: Option<Arc<tokio::sync::Notify>>,
    ) -> Self {
        Self {
            store,
            dispatch_signal,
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

/// Reserve the dispatcher marker for explicit team tasks.
fn with_managed_marker(metadata: Option<serde_json::Value>, team: bool) -> serde_json::Value {
    let mut value = match metadata {
        Some(v) if v.is_object() => v,
        _ => serde_json::json!({}),
    };
    if let Some(obj) = value.as_object_mut() {
        if team {
            obj.insert(MANAGED_BY_KEY.to_string(), MANAGED_BY_DISPATCHER.into());
        } else {
            obj.remove(MANAGED_BY_KEY);
        }
    }
    value
}

#[async_trait]
impl AlephTool for TaskCreateTool {
    const NAME: &'static str = "task_create";
    const DESCRIPTION: &'static str =
        "Track a task in this session. Update its progress with task_update. \
         An owner alone never schedules execution. With an explicit team_id, \
         the team dispatcher runs the assigned task once dependencies are met. \
         Supply `acceptance_criteria` \
         (a checklist) to define when the task is done — the executing agent \
         sees it as its bar, and the reviewer judges approval against it. \
         Set `require_grounding` to demand reviewer-side measurement evidence at the \
         approval gate.";

    type Args = TaskCreateArgs;
    type Output = TaskCreateOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        // An unknown priority string must be a hard error, not a silent default
        // to Normal: silently discarding the caller's intent misleads the model.
        // Mirror the sibling `teams.create_task` RPC and the `task_update` status
        // handling, which reject unknown values explicitly. Omitting `priority`
        // still defaults to Normal (unchanged).
        let priority = match args.priority.as_deref() {
            None => Priority::default(),
            Some(p) => Priority::from_stored(p).ok_or_else(|| {
                crate::error::AlephError::other(format!(
                    "unknown priority '{p}' (expected low|normal|high|critical)"
                ))
            })?,
        };

        if args
            .metadata
            .as_ref()
            .is_some_and(crate::tasks::coordination::run::reserves_run_fields)
        {
            return Err(crate::error::AlephError::invalid_input(
                "Workflow and Swarm fields are reserved",
            ));
        }
        // Compose the metadata channel: dispatcher marker first, then fold in
        // the acceptance-criteria contract (a no-op when none were supplied, so
        // the row stays byte-identical to the legacy shape). Finally stamp the
        // `origin_session` anchor so the autonomous dispatcher — which runs with
        // no turn context — can enroll this task's child into the creating
        // session's goal tree budget (a no-op outside a turn context).
        let metadata = crate::gateway::goal_budget::with_origin_session(with_task_timeout(
            with_max_retries(
                with_require_grounding(
                    with_acceptance_criteria(
                        with_managed_marker(args.metadata, args.team_id.is_some()),
                        args.acceptance_criteria.unwrap_or_default(),
                    ),
                    args.require_grounding.unwrap_or(false),
                ),
                args.max_retries,
            ),
            args.timeout_seconds,
        ));

        // Addressed write: refuse, and shape the refusal exactly like a team
        // that does not exist — the same not-found the `ScopedTeamStore`
        // decorator produces for a foreign id, so this opens no existence
        // oracle the rest of the surface does not already close.
        if args.team_id.is_some()
            && !crate::teams::task_team_reachable(
                self.team_store.as_deref(),
                args.team_id.as_deref(),
            )
            .await
        {
            let named = args.team_id.as_deref().unwrap_or("<none>");
            return Err(crate::error::AlephError::tool(format!(
                "Team '{named}' not found"
            )));
        }

        let new_task = NewCoordTask {
            team_id: args.team_id,
            subject: args.subject,
            description: args.description.unwrap_or_default(),
            owner: args.owner,
            priority,
            blocked_by: args.blocked_by.unwrap_or_default(),
            metadata,
        };

        let task = if new_task.team_id.is_some() {
            let task = self.store.create_task(new_task).await?;
            if let Some(signal) = &self.dispatch_signal {
                signal.notify_one();
            }
            task
        } else {
            let scope = super::session_scope().ok_or_else(|| {
                crate::error::AlephError::tool("A session is required to track a task")
            })?;
            self.store.create_scoped(&scope, new_task).await?
        };

        info!(task_id = %task.id, subject = %task.subject, "Task created");

        Ok(TaskCreateOutput {
            message: format!("Task '{}' created (id: {})", task.subject, task.id),
            task_id: task.id,
            subject: task.subject,
            status: task.status.as_str().to_string(),
            owner: task.owner,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn task_create_timeout_accepts_canonical_and_legacy_alias() {
        // New canonical spelling.
        let a: TaskCreateArgs =
            serde_json::from_value(serde_json::json!({ "subject": "x", "timeout_seconds": 45 }))
                .unwrap();
        assert_eq!(a.timeout_seconds, Some(45));
        // Legacy spelling still parses via alias (saved calls / prompts).
        let b: TaskCreateArgs =
            serde_json::from_value(serde_json::json!({ "subject": "x", "timeout_secs": 45 }))
                .unwrap();
        assert_eq!(b.timeout_seconds, Some(45));
    }
}
