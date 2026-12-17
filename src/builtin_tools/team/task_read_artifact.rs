//! `TaskReadArtifactTool` — read artifacts submitted for a task.

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tracing::debug;

use crate::builtin_tools::acting_agent::acting_agent_id;
use crate::error::{AlephError, Result};
use crate::sync_primitives::Arc;
use crate::tasks::coordination::CoordTaskStore;
use crate::teams::artifacts::{ArtifactStore, TaskArtifact};
use crate::teams::{task_team_reachable, TeamStore};
use crate::tools::AlephTool;

// =============================================================================
// Args / Output
// =============================================================================

/// Arguments for reading task artifacts.
#[derive(Debug, Clone, Deserialize, Serialize, JsonSchema)]
pub struct TaskReadArtifactArgs {
    /// The task whose artifacts to read
    pub task_id: String,
    /// If provided, read a single artifact by ID; otherwise read all for the task
    #[serde(default)]
    pub artifact_id: Option<String>,
}

/// Output from `task_read_artifact`.
#[derive(Debug, Clone, Serialize)]
pub struct TaskReadArtifactOutput {
    pub artifacts: Vec<TaskArtifact>,
}

// =============================================================================
// Tool
// =============================================================================

/// Tool that reads artifacts submitted for a task.
#[derive(Clone)]
pub struct TaskReadArtifactTool {
    store: Arc<dyn ArtifactStore>,
    /// Optional coord task store — when present, used to look up the
    /// `task_id`'s `team_id` so the ownership gate can be enforced.
    /// `None` falls back to the legacy open-read shape (only safe in
    /// deployments without teams).
    coord_store: Option<Arc<dyn CoordTaskStore>>,
    current_agent_id: String,
    /// Optional team store — when present, used to gate reads by team
    /// membership. Mirrors the same pattern `task_submit` / `task_comment`
    /// / `task_control` / `workflow_step_review` use.
    team_store: Option<Arc<dyn TeamStore>>,
}

impl TaskReadArtifactTool {
    pub fn new(store: Arc<dyn ArtifactStore>) -> Self {
        Self {
            store,
            coord_store: None,
            current_agent_id: String::new(),
            team_store: None,
        }
    }

    /// Wire the optional coord task store and current agent id so the
    /// ownership gate can look up the task's team_id and verify the
    /// caller is a member. Mirrors `TaskSubmitTool::with_team_store`.
    #[must_use]
    pub fn with_team_store(
        mut self,
        coord_store: Option<Arc<dyn CoordTaskStore>>,
        team_store: Option<Arc<dyn TeamStore>>,
        current_agent_id: String,
    ) -> Self {
        self.coord_store = coord_store;
        self.team_store = team_store;
        self.current_agent_id = current_agent_id;
        self
    }

    fn actor(&self) -> String {
        acting_agent_id(&self.current_agent_id)
    }
}

#[async_trait]
impl AlephTool for TaskReadArtifactTool {
    const NAME: &'static str = "task_read_artifact";
    const DESCRIPTION: &'static str = "Read artifacts submitted for a task";

    type Args = TaskReadArtifactArgs;
    type Output = TaskReadArtifactOutput;

    async fn call(&self, args: Self::Args) -> Result<Self::Output> {
        let unavailable =
            || AlephError::invalid_input(format!("task '{}' not found", args.task_id));
        let task = match &self.coord_store {
            Some(store) => store.get_task(&args.task_id).await?,
            None => None,
        };
        let legacy = task.is_none();
        if let (Some(store), Some(task)) = (&self.coord_store, task) {
            crate::teams::task_access(
                store.as_ref(),
                self.team_store.as_deref(),
                &task,
                crate::teams::TaskAccess::Read,
            )
            .await
            .map_err(|_| unavailable())?;
            if let (Some(teams), Some(id)) = (&self.team_store, task.team_id.as_deref()) {
                super::require_team_auth(teams.as_ref(), id, &self.actor())
                    .await
                    .map_err(|_| unavailable())?;
            }
        } else if !task_team_reachable(self.team_store.as_deref(), None).await {
            return Err(unavailable());
        }

        if let Some(ref artifact_id) = args.artifact_id {
            debug!(
                task_id = %args.task_id,
                artifact_id = %artifact_id,
                "task_read_artifact: reading single artifact"
            );

            let artifact = self
                .store
                .get_artifact(artifact_id)
                .await
                .map_err(|e| AlephError::other(format!("Failed to read artifact: {e}")))?
                .ok_or_else(|| {
                    if legacy {
                        unavailable()
                    } else {
                        AlephError::other(format!("Artifact '{artifact_id}' not found"))
                    }
                })?;

            // Verify the artifact belongs to the requested task
            if artifact.task_id != args.task_id {
                if legacy {
                    return Err(unavailable());
                }
                return Err(AlephError::other(format!(
                    "Artifact '{}' does not belong to task '{}'",
                    artifact_id, args.task_id
                )));
            }

            Ok(TaskReadArtifactOutput {
                artifacts: vec![artifact],
            })
        } else {
            debug!(
                task_id = %args.task_id,
                "task_read_artifact: reading all artifacts for task"
            );

            let artifacts = self
                .store
                .get_artifacts_for_task(&args.task_id)
                .await
                .map_err(|e| AlephError::other(format!("Failed to read artifacts: {e}")))?;

            // A freeform task has no coordination row. Only its artifacts establish it exists.
            if legacy && artifacts.is_empty() {
                return Err(unavailable());
            }
            Ok(TaskReadArtifactOutput { artifacts })
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::security::store::OWNER_USER_ID;
    use crate::scope::{with_scope, ScopeAttribution};
    use crate::tasks::coordination::store::SqliteCoordTaskStore;
    use crate::teams::{
        artifacts::{ArtifactType, NewArtifact, SqliteArtifactStore},
        SqliteTeamStore,
    };
    use rusqlite::Connection;

    #[tokio::test]
    async fn legacy_owner_artifact_reads_preserve_freeform_records() {
        let tasks = SqliteCoordTaskStore::new(Connection::open_in_memory().unwrap());
        tasks.migrate().await.unwrap();
        let teams = SqliteTeamStore::new(Connection::open_in_memory().unwrap());
        teams.migrate().await.unwrap();
        let artifacts = Arc::new(SqliteArtifactStore::new_in_memory().await);
        let record = artifacts
            .create_artifact(NewArtifact {
                task_id: "legacy".into(),
                agent_id: "writer".into(),
                artifact_type: ArtifactType::Report,
                title: "Report".into(),
                content: "Existing report".into(),
                status: Default::default(),
                blocked_by: vec![],
                assignee: None,
                priority: 0,
                metadata: serde_json::json!({}),
            })
            .await
            .unwrap();
        let tool = TaskReadArtifactTool::new(artifacts).with_team_store(
            Some(Arc::new(tasks)),
            Some(Arc::new(teams)),
            "parent".into(),
        );
        with_scope(Some(ScopeAttribution::personal(OWNER_USER_ID)), async {
            for artifact_id in [None, Some(record.id.clone())] {
                let result = tool
                    .call(TaskReadArtifactArgs {
                        task_id: record.task_id.clone(),
                        artifact_id,
                    })
                    .await
                    .unwrap();
                assert_eq!(result.artifacts.len(), 1);
                assert_eq!(result.artifacts[0].id, record.id);
            }
            let wrong = tool
                .call(TaskReadArtifactArgs {
                    task_id: "absent".into(),
                    artifact_id: Some(record.id),
                })
                .await
                .unwrap_err();
            assert_eq!(
                wrong.to_string(),
                AlephError::invalid_input("task 'absent' not found").to_string()
            );
        })
        .await;
    }
}
