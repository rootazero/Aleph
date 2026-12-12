//! Convert retry decisions into a task update for atomic run settlement.

use crate::tasks::coordination::retry::{
    budget_failures_since, jittered_backoff_secs, read_max_retries, read_retry_budget_reset_at,
    retry_decision, with_retry_not_before, RetryDecision,
};
use crate::tasks::coordination::{
    CoordTask, CoordTaskStatus, CoordTaskUpdate, TaskMetadataUpdate, TaskRunStatus,
};

use super::TeamDispatcher;

impl TeamDispatcher {
    pub(super) async fn failed_run_update(
        &self,
        task: &CoordTask,
        status: TaskRunStatus,
        error: &str,
    ) -> (CoordTaskUpdate, u64) {
        let metadata = self
            .coord_store
            .get_task(&task.id)
            .await
            .ok()
            .flatten()
            .map(|current| current.metadata)
            .unwrap_or_else(|| task.metadata.clone());
        let reset_at = read_retry_budget_reset_at(&metadata);
        let max_retries = read_max_retries(&metadata).unwrap_or(self.config.default_max_retries);
        let runs = match self.coord_store.list_task_runs(&task.id).await {
            Ok(runs) => runs,
            Err(store_error) => {
                tracing::warn!(task_id = %task.id, error = %store_error, "dispatcher: run history unreadable; exhausting retry budget");
                return (failure_update(error.to_owned()), 0);
            }
        };
        // This run is still open. Count it exactly once alongside the finished history.
        let spends_retry = matches!(status, TaskRunStatus::Failed | TaskRunStatus::Timeout)
            && task.started_at.unwrap_or_default() >= reset_at.unwrap_or_default();
        let failures = budget_failures_since(&runs, reset_at) + u32::from(spends_retry);
        if retry_decision(failures, max_retries) == RetryDecision::GiveUp {
            return (failure_update(error.to_owned()), 0);
        }
        let seed = {
            use std::hash::{Hash, Hasher};
            let mut hasher = std::collections::hash_map::DefaultHasher::new();
            task.id.hash(&mut hasher);
            hasher.finish()
        };
        let backoff = jittered_backoff_secs(
            failures,
            self.config.retry_backoff_base_secs,
            self.config.retry_backoff_cap_secs,
            seed,
        );
        let not_before = Self::now_epoch().saturating_add(backoff);
        let metadata =
            TaskMetadataUpdate(with_retry_not_before(serde_json::Value::Null, not_before));
        (
            CoordTaskUpdate {
                status: Some(CoordTaskStatus::Pending),
                result: Some(format!(
                    "retry {failures}/{max_retries} in {backoff}s after: {error}"
                )),
                metadata: Some(metadata),
                ..Default::default()
            },
            backoff,
        )
    }

    pub(in crate::teams::dispatcher) async fn fail_task(&self, task: &CoordTask, error: &str) {
        self.persist_failure(task, error, false).await;
    }

    pub(in crate::teams::dispatcher) async fn fail_claim(&self, task: &CoordTask, error: &str) {
        self.persist_failure(task, error, true).await;
    }

    async fn persist_failure(&self, task: &CoordTask, error: &str, release_claim: bool) {
        if task.status.is_terminal() {
            return;
        }
        let update = failure_update(error.to_owned());
        let result = if release_claim {
            self.coord_store.complete_claim(task, update).await
        } else {
            self.coord_store.update_task_if_current(task, update).await
        };
        if let Err(error) = result {
            tracing::warn!(task_id = %task.id, %error, "dispatcher: failed to persist task failure state");
        }
    }
}

fn failure_update(error: String) -> CoordTaskUpdate {
    CoordTaskUpdate {
        status: Some(CoordTaskStatus::Failed),
        result: Some(error),
        ..Default::default()
    }
}
