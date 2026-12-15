//! A workflow delegates through the native batch adapter. The binding lives
//! only for this call. Neither tool input nor request metadata can mint it.
use super::{CancellationToken, ExecutionAdapter, SubagentsCapability};
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::execution_engine::{ExecutionError, RunRequest};
use crate::sync_primitives::Arc;
use crate::workflow::scheduler::DispatchGuard;
use aleph_protocol::subagents_provider::GenerationId;

tokio::task_local! {
    static WORKFLOW: (GenerationId, DispatchGuard);
}

/// Prevent a second clock on this Core from interpreting the gap between
/// reservation and native intent as a crash. SQLite remains the send fence.
pub(crate) struct Handoff<'a>(&'a SubagentsCapability, &'a str);

impl Drop for Handoff<'_> {
    fn drop(&mut self) {
        self.0
            .workflow_handoffs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(self.1);
    }
}

impl SubagentsCapability {
    pub(crate) fn begin_handoff<'a>(&'a self, id: &'a str) -> Option<Handoff<'a>> {
        self.workflow_handoffs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned())
            .then(|| Handoff(self, id))
    }

    pub(crate) async fn dispatch_workflow(
        &self,
        adapter: &dyn ExecutionAdapter,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        guard: DispatchGuard,
        input: serde_json::Value,
        cancel: CancellationToken,
    ) -> Result<(), ExecutionError> {
        let id = guard.dispatch.dispatch_id.clone();
        let lease = self
            .acquire(&cancel)
            .await
            .map_err(|e| ExecutionError::Failed(format!("Subagents admission failed: {e:?}")))?
            .ok_or_else(|| ExecutionError::Failed("Subagents provider is unavailable".into()))?;
        WORKFLOW
            .scope(
                (lease.generation(), guard),
                adapter.launch_loop_batch_item(request, agent, &id, input, cancel),
            )
            .await
    }
}

/// Called after native tool and role resolution, immediately before the
/// generation-checked intent commit. Ordinary batches have no extra binding.
pub(crate) async fn check_workflow_dispatch(
    dispatch_id: &str,
    root: Option<&str>,
    role: &str,
    generation: GenerationId,
) -> Result<(), String> {
    let Ok((expected, guard)) = WORKFLOW.try_with(Clone::clone) else {
        return Ok(());
    };
    let authorized = guard.check().await.is_ok();
    if guard.dispatch.dispatch_id != dispatch_id
        || root != Some(guard.dispatch.root.as_str())
        || role != guard.role
        || !may_commit(expected, generation, authorized)
    {
        return Err("Workflow authority, role, root or provider generation changed".into());
    }
    Ok(())
}

pub(crate) fn is_workflow_dispatch(id: &str) -> bool {
    WORKFLOW
        .try_with(|(_, guard)| guard.dispatch.dispatch_id == id)
        .unwrap_or(false)
}

pub(crate) fn workflow_effort() -> Option<crate::agents::thinking::ThinkLevel> {
    WORKFLOW.try_with(|(_, guard)| guard.effort).ok().flatten()
}

fn may_commit(expected: GenerationId, current: GenerationId, authorized: bool) -> bool {
    authorized && expected == current
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scheduler_revoked_generation() {
        let expected = GenerationId {
            core_instance: uuid::Uuid::new_v4(),
            sequence: 1,
        };
        let replacement = GenerationId {
            sequence: 2,
            ..expected
        };
        let restart = GenerationId {
            core_instance: uuid::Uuid::new_v4(),
            ..expected
        };
        use crate::gateway::security::store::{SecurityStore, UserRole, UserStatus};
        use crate::scope::authority::{resolve_with, FireAuthority, FireSubject};
        let users = SecurityStore::in_memory().unwrap();
        users
            .create_user("workflow-author", "Author", UserRole::Member)
            .unwrap();
        let subject = FireSubject {
            owner: Some("workflow-author"),
            scope: Some("personal:workflow-author"),
            author: Some("workflow-author"),
            carried_role: Some("member"),
        };
        let prior = resolve_with(Some(&users), &subject);
        assert!(matches!(prior, FireAuthority::Granted(_)));
        users
            .update_user("workflow-author", None, None, Some(UserStatus::Deactivated))
            .unwrap();
        let post_revocation_sends = [expected, replacement, restart]
            .into_iter()
            .filter(|current| {
                may_commit(
                    expected,
                    *current,
                    resolve_with(Some(&users), &subject) == prior,
                )
            })
            .count();
        assert_eq!(post_revocation_sends, 0);
        assert!(!may_commit(expected, replacement, true));
        assert!(!may_commit(expected, restart, true));
        assert!(may_commit(expected, expected, true));
    }
}
