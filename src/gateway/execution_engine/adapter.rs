//! `ExecutionAdapter` trait implementation for `ExecutionEngine`.

use crate::sync_primitives::Arc;
use aleph_protocol::metrics::RunRegistration;
use async_trait::async_trait;
use std::collections::HashMap;

use super::{engine::ExecutionEngine, ExecutionError, RunRequest, RunStatus};
use crate::executor::ToolRegistry;
use crate::gateway::agent_instance::AgentInstance;
use crate::gateway::event_emitter::{DynEventEmitter, EventEmitter};
use crate::gateway::execution_adapter::{ChatRunCancellation, ExecutionAdapter};
use crate::thinker::ProviderRegistry as ThinkerProviderRegistry;

/// Implement `ExecutionAdapter` for the `ExecutionEngine`.
///
/// This allows `InboundMessageRouter` to use `ExecutionEngine` via a trait object,
/// enabling routing without being generic over provider and tool registry types.
#[async_trait]
impl<P, R> ExecutionAdapter for ExecutionEngine<P, R>
where
    P: ThinkerProviderRegistry + Send + Sync + 'static,
    R: ToolRegistry + Send + Sync + 'static,
{
    async fn execute(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
    ) -> Result<(), ExecutionError> {
        // Wrap the dyn trait object in DynEventEmitter to make it Sized,
        // then delegate to the existing generic execute method
        let wrapper = Arc::new(DynEventEmitter::new(emitter));
        Self::execute(self, request, agent, wrapper).await
    }

    async fn allows_recovery_tool(
        &self,
        request: &RunRequest,
        agent: &AgentInstance,
        name: &str,
    ) -> bool {
        if let Ok(manager) = crate::gateway::handlers::plugins::get_extension_manager() {
            if manager.ensure_loaded().await.is_err()
                || manager
                    .hook_executor_snapshot()
                    .await
                    .governs_tool_execution()
            {
                return false;
            }
        }
        let turn = self.resolve_turn_permissions(request, agent).await;
        turn.builtin_permission(name) == crate::extension::PermissionAction::Allow
            && super::slash_skill_scope::admits(
                super::slash_skill_scope::from_metadata(&request.metadata).as_ref(),
                name,
            )
            && (!crate::gateway::method_authz::tool_requires_operator(name)
                || crate::tools::turn_context::role_is_operator(
                    request.metadata.get("caller_role").map(String::as_str),
                ))
            && self.capability_policy.as_ref().is_none_or(|policy| {
                !policy.is_configured(&crate::capability::descriptor::CapabilityId {
                    namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                    name: name.into(),
                })
            })
    }

    async fn launch_loop_batch_item(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        dispatch_id: &str,
        input: serde_json::Value,
        cancel: tokio_util::sync::CancellationToken,
    ) -> Result<(), ExecutionError> {
        self.launch_native_loop_batch_item(&request, &agent, dispatch_id, &input, &cancel)
            .await
    }

    fn supports_chat_queue(&self) -> bool {
        true
    }

    async fn withdraw_panel_draft(
        &self,
        session: &crate::routing::session_key::SessionKey,
        issuer: &str,
        run_id: &str,
        action: crate::gateway::busy_queue::recovery::WithdrawAction,
        key: &str,
    ) -> Result<serde_json::Value, &'static str> {
        self.withdraw_panel_draft(session, issuer, run_id, action, key)
            .await
    }

    fn chat_run_cancellation(&self) -> Option<ChatRunCancellation> {
        Some(ChatRunCancellation::default())
    }

    async fn execute_chat_run(
        &self,
        request: RunRequest,
        agent: Arc<AgentInstance>,
        emitter: Arc<dyn EventEmitter + Send + Sync>,
        cancellation: ChatRunCancellation,
    ) -> Result<(), ExecutionError> {
        let emitter = Arc::new(DynEventEmitter::new(emitter));
        self.execute_with_chat_cancellation(request, agent, emitter, Some(&cancellation))
            .await
    }

    async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
        Self::cancel(self, run_id).await
    }

    fn public_harness(
        &self,
    ) -> Option<crate::sync_primitives::Arc<dyn crate::orchestrator::dispatch::HarnessRunner>> {
        self.orchestrator.get().map(|o| o.harness.clone())
    }

    async fn cancel_session(
        &self,
        session_key: &crate::routing::session_key::SessionKey,
    ) -> Result<Option<String>, ExecutionError> {
        Self::cancel_session(self, session_key).await
    }

    async fn session_of_run(
        &self,
        run_id: &str,
    ) -> Option<crate::routing::session_key::SessionKey> {
        Self::session_of_run(self, run_id).await
    }

    async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
        Self::get_status(self, run_id).await
    }

    async fn active_run_count(&self) -> usize {
        Self::active_run_count(self).await
    }

    fn concurrency_snapshot(&self) -> super::ConcurrencySnapshot {
        Self::concurrency_snapshot(self)
    }

    fn running_sessions(&self) -> Vec<String> {
        Self::running_sessions(self)
    }

    async fn wait_for_worktree_runs(
        &self,
        keys: &std::collections::HashSet<String>,
    ) -> Result<(), crate::gateway::execution_adapter::SessionBusy> {
        let tracker = self.subagents.tracker();
        while self.running_sessions().iter().any(|key| keys.contains(key))
            || keys
                .iter()
                .any(|key| !tracker.running_runs_of_session(key).is_empty())
        {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Ok(())
    }

    fn running_sessions_snapshot(&self) -> (Option<u64>, Vec<String>) {
        let (seq, keys) = Self::running_sessions_snapshot(self);
        (Some(seq), keys)
    }

    fn running_registrations_snapshot(&self) -> Option<(u64, HashMap<String, RunRegistration>)> {
        Some(self.session_run_registry.registration_snapshot())
    }

    async fn lock_idle_session(
        &self,
        session_key: &str,
    ) -> Result<
        Option<tokio::sync::OwnedMutexGuard<()>>,
        crate::gateway::execution_adapter::SessionBusy,
    > {
        self.session_run_registry
            .lock_idle_session(session_key)
            .await
            .map(Some)
    }

    async fn lock_session_for_clear(
        &self,
        session_key: &str,
    ) -> Result<
        Option<tokio::sync::OwnedMutexGuard<()>>,
        crate::gateway::execution_adapter::SessionBusy,
    > {
        self.session_run_registry
            .lock_session_for_clear(session_key)
            .await
            .map(Some)
    }

    fn active_run_for_session(&self, session_key: &str) -> Option<String> {
        Self::active_run_for_session(self, session_key)
    }

    async fn run_elapsed_ms(&self, run_id: &str) -> Option<u64> {
        Self::run_elapsed_ms(self, run_id).await
    }
}
