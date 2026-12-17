//! `TaskUpdateTool` — update a coordination task's status, owner, result, or metadata.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::info;

use crate::error::Result;
use crate::sync_primitives::Arc;
use crate::tasks::coordination::{
    CoordTaskStatus, CoordTaskStore, CoordTaskUpdate, TaskMetadataUpdate,
};
use crate::tools::AlephTool;

// =============================================================================
// Args / Output
// =============================================================================

/// Arguments for updating a coordination task.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct TaskUpdateArgs {
    /// ID of the task to update
    pub task_id: String,
    /// New status: pending, `in_progress`, completed, failed, cancelled.
    /// Dispatcher-managed tasks enter `in_progress` through the scheduler.
    #[serde(default)]
    pub status: Option<String>,
    /// New owner agent ID
    #[serde(default)]
    pub owner: Option<String>,
    /// Result summary (typically set when completing or failing)
    #[serde(default)]
    pub result: Option<String>,
    /// Metadata JSON to shallow-merge into the task's existing metadata:
    /// given keys are set, a `null` value deletes a key, and keys you do not
    /// mention are preserved (so dispatcher control keys like `managed_by`,
    /// `max_retries`, `timeout_secs` survive unrelated updates).
    /// Set `execution_mode` to a concrete Aleph mode ID for the next native
    /// dispatch, or `null` to clear it. The patch must preserve dispatcher ownership.
    #[serde(default)]
    pub metadata: Option<serde_json::Value>,
}

/// Output from task update.
#[derive(Debug, Clone, Serialize)]
pub struct TaskUpdateOutput {
    pub task_id: String,
    pub status: String,
    pub message: String,
}

// =============================================================================
// Tool
// =============================================================================

/// Tool that updates a coordination task.
#[derive(Clone)]
pub struct TaskUpdateTool {
    store: Arc<dyn CoordTaskStore>,
    /// The ownership gate. A coord task is addressed by a bare id and lives in
    /// a DIFFERENT database from the teams the `ScopedTeamStore` decorator
    /// wraps, so the decorator structurally cannot see this call — which is why
    /// six sibling `team_*` tools each call `teams::task_team_reachable` by
    /// hand, and why this one and `task_wait` were wide open until 2026-08-08:
    /// they were constructed three lines below `TaskCommentTool`, which already
    /// took the store, in the same function, with `config.team_store` in scope.
    team_store: Option<Arc<dyn crate::teams::TeamStore>>,
}

impl TaskUpdateTool {
    pub fn new(store: Arc<dyn CoordTaskStore>) -> Self {
        Self {
            store,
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
impl AlephTool for TaskUpdateTool {
    const NAME: &'static str = "task_update";
    const DESCRIPTION: &'static str =
        "Update a coordination task's status, owner, result, or metadata. \
         When a task is completed, dependent tasks are automatically unblocked.";

    type Args = TaskUpdateArgs;
    type Output = TaskUpdateOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        // Ownership before anything else, including argument validation: a
        // foreign task id must not be able to tell "that status string is
        // invalid" apart from "that task is not yours", or the error itself
        // becomes the oracle. Same ordering `sessions.patch` uses on the RPC
        // face and for the same reason.
        let unavailable =
            || crate::error::AlephError::other(format!("no coord_task with id '{}'", args.task_id));
        let task = self
            .store
            .get_task(&args.task_id)
            .await?
            .ok_or_else(unavailable)?;
        crate::teams::task_access(
            self.store.as_ref(),
            self.team_store.as_deref(),
            &task,
            crate::teams::TaskAccess::Edit,
        )
        .await
        .map_err(|_| unavailable())?;

        let new_status = args
            .status
            .as_deref()
            .and_then(CoordTaskStatus::from_stored);

        // An unknown/unsettable status string must be a hard error, not a
        // silent no-op: `CoordTaskUpdate.status = None` means "leave status
        // unchanged", so passing e.g. "done" would return success while the
        // task never transitions — misleading the caller. Mirror the sibling
        // `teams.update_task` RPC, which rejects unknown status explicitly.
        if args.status.is_some() && new_status.is_none() {
            return Err(crate::error::AlephError::other(format!(
                "Unknown or unsettable status '{}' (expected one of: pending, \
                 in_progress, waiting_review, completed, failed, cancelled, \
                 skipped, paused; blocked and unsatisfiable are derived, not \
                 stored)",
                args.status.as_deref().unwrap_or("")
            )));
        }

        let update = CoordTaskUpdate {
            status: new_status,
            owner: args.owner,
            result: args.result,
            metadata: args.metadata.map(TaskMetadataUpdate),
        };

        let task = self.store.edit_task(&args.task_id, update).await?;

        info!(task_id = %task.id, status = %task.status, "Task updated");

        // The store's `update_task` broadcasts this transition to the GlobalBus
        // (`TeamTask{Updated,Completed,Failed}`) — where `task_wait` and the
        // team-event logger listen. Dependent tasks are unblocked via
        // dependency-satisfaction inside the store and picked up by the
        // dispatcher, so no extra event needs to be published from here.

        Ok(TaskUpdateOutput {
            message: format!("Task '{}' updated to {}", task.id, task.status),
            task_id: task.id,
            status: task.status.as_str().to_string(),
        })
    }
}
