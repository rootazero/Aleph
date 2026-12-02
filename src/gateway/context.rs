//! Gateway Context
//!
//! Provides a shared context struct containing references to core gateway
//! components. This is passed to session tools (`sessions_list`, `sessions_send`)
//! via `BuiltinToolConfig` to enable agent-to-agent communication.

use crate::sync_primitives::Arc;

use super::agent_instance::AgentRegistry;
use super::execution_adapter::ExecutionAdapter;
use super::inter_agent_policy::AgentToAgentPolicy;
use super::session_store::SessionStore;
use crate::acp::manager::AcpAdapterManager;

/// Gateway context containing references to core components.
///
/// This struct is designed to be passed to builtin tools that need access
/// to gateway functionality, particularly for agent-to-agent communication.
///
/// # Example
///
/// ```rust,ignore
/// use alephcore::gateway::{
///     GatewayContext, SessionStore, AgentRegistry,
///     ExecutionAdapter, AgentToAgentPolicy,
/// };
/// use std::sync::Arc;
///
/// // Create context from existing components
/// let context = GatewayContext::new(
///     session_store,
///     agent_registry,
///     execution_adapter,
///     a2a_policy,
/// );
///
/// // Pass to tool configuration
/// let tool_config = BuiltinToolConfig::with_gateway_context(context);
/// ```
#[derive(Clone)]
pub struct GatewayContext {
    /// Session store for persisting and querying sessions
    session_store: Arc<dyn SessionStore>,

    /// Registry of all agent instances
    agent_registry: Arc<AgentRegistry>,

    /// Execution adapter for running agent requests
    execution_adapter: Arc<dyn ExecutionAdapter>,

    /// Policy controlling agent-to-agent communication
    a2a_policy: Arc<AgentToAgentPolicy>,

    subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
    fanout_teams: Arc<crate::teams::broadcast::FanoutTeams>,

    /// Optional ACP adapter pool — present when `acp.enabled = true` in
    /// app config. Lets the team dispatcher route tasks owned by an
    /// `AcpSession` team member (or legacy `agent_id="acp:<harness>"`
    /// prefix from teams-r2 WIP) to an external coding CLI (Claude Code,
    /// Codex, Gemini CLI, …) instead of the in-process registry.
    acp_manager: Option<Arc<AcpAdapterManager>>,

    /// Immutable trusted lifecycle service; None is explicitly unavailable.
    telecom_lifecycle:
        Option<Arc<crate::gateway::telecom::lifecycle_tools::TelecomLifecycleService>>,
}

impl GatewayContext {
    /// Create a new gateway context.
    ///
    /// # Arguments
    ///
    /// * `session_store` - Session store for session persistence
    /// * `agent_registry` - Registry of agent instances
    /// * `execution_adapter` - Adapter for executing agent runs
    /// * `a2a_policy` - Policy for agent-to-agent communication
    pub fn new(
        session_store: Arc<dyn SessionStore>,
        agent_registry: Arc<AgentRegistry>,
        execution_adapter: Arc<dyn ExecutionAdapter>,
        a2a_policy: Arc<AgentToAgentPolicy>,
    ) -> Self {
        Self {
            session_store,
            agent_registry,
            execution_adapter,
            a2a_policy,
            subagents: Arc::new(crate::gateway::subagents::SubagentsCapability::default()),
            fanout_teams: Arc::default(),
            acp_manager: None,
            telecom_lifecycle: None,
        }
    }

    /// Attach the Core-owned Subagents Capability to this context.
    pub fn with_subagents(
        mut self,
        subagents: Arc<crate::gateway::subagents::SubagentsCapability>,
    ) -> Self {
        self.subagents = subagents;
        self
    }

    pub(crate) fn subagents(&self) -> &crate::gateway::subagents::SubagentsCapability {
        &self.subagents
    }

    pub(crate) fn fanout_teams(&self) -> &crate::teams::broadcast::FanoutTeams {
        &self.fanout_teams
    }

    /// Builder-style setter for the optional ACP adapter pool.
    ///
    /// Backward-compatible: `GatewayContext::new(...)` continues to produce
    /// a context with `acp_manager = None` so existing tests/call-sites
    /// don't need updating. Production startup chains this after `new()`
    /// when `acp.enabled = true`.
    pub fn with_acp_manager(mut self, acp_manager: Arc<AcpAdapterManager>) -> Self {
        self.acp_manager = Some(acp_manager);
        self
    }

    /// Inject before sharing the context. The same service issues run
    /// capabilities and validates them at real builtin dispatch.
    pub fn with_telecom_lifecycle(
        mut self,
        service: Arc<crate::gateway::telecom::lifecycle_tools::TelecomLifecycleService>,
    ) -> Self {
        self.telecom_lifecycle = Some(service);
        self
    }

    pub fn telecom_lifecycle(
        &self,
    ) -> Option<&Arc<crate::gateway::telecom::lifecycle_tools::TelecomLifecycleService>> {
        self.telecom_lifecycle.as_ref()
    }

    /// Get a reference to the session store.
    #[must_use]
    pub fn session_store(&self) -> &Arc<dyn SessionStore> {
        &self.session_store
    }

    /// Get a reference to the agent registry.
    #[must_use]
    pub const fn agent_registry(&self) -> &Arc<AgentRegistry> {
        &self.agent_registry
    }

    /// Get a reference to the execution adapter.
    #[must_use]
    pub fn execution_adapter(&self) -> &Arc<dyn ExecutionAdapter> {
        &self.execution_adapter
    }

    /// Get a reference to the A2A policy.
    #[must_use]
    pub const fn a2a_policy(&self) -> &Arc<AgentToAgentPolicy> {
        &self.a2a_policy
    }

    /// Get a reference to the ACP adapter pool, if configured.
    /// Returns `None` for the test / minimal setups that don't run ACP.
    #[must_use]
    pub const fn acp_manager(&self) -> Option<&Arc<AcpAdapterManager>> {
        self.acp_manager.as_ref()
    }
}

impl std::fmt::Debug for GatewayContext {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GatewayContext")
            .field("session_store", &"Arc<dyn SessionStore>")
            .field("agent_registry", &"Arc<AgentRegistry>")
            .field("execution_adapter", &"Arc<dyn ExecutionAdapter>")
            .field("a2a_policy", &self.a2a_policy)
            .field(
                "acp_manager",
                &self
                    .acp_manager
                    .as_ref()
                    .map(|_| "<Arc<AcpAdapterManager>>"),
            )
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::agent_instance::AgentInstance;
    use crate::gateway::event_emitter::EventEmitter;
    use crate::gateway::execution_engine::{ExecutionError, RunRequest, RunState, RunStatus};
    use crate::gateway::session_store::sqlite_backend::{
        SqliteSessionStore, SqliteSessionStoreConfig,
    };
    use async_trait::async_trait;
    use tempfile::tempdir;

    /// Mock execution adapter for testing
    struct MockExecutionAdapter;

    #[async_trait]
    impl ExecutionAdapter for MockExecutionAdapter {
        async fn execute(
            &self,
            _request: RunRequest,
            _agent: Arc<AgentInstance>,
            _emitter: Arc<dyn EventEmitter + Send + Sync>,
        ) -> Result<(), ExecutionError> {
            Ok(())
        }

        async fn cancel(&self, run_id: &str) -> Result<(), ExecutionError> {
            Err(ExecutionError::RunNotFound(run_id.to_string()))
        }

        async fn get_status(&self, run_id: &str) -> Option<RunStatus> {
            Some(RunStatus {
                run_id: run_id.to_string(),
                state: RunState::Completed,
                started_at: Some(chrono::Utc::now()),
                completed_at: Some(chrono::Utc::now()),
                steps_completed: 0,
                current_tool: None,
            })
        }

        async fn active_run_count(&self) -> usize {
            0
        }
    }

    #[tokio::test]
    async fn test_gateway_context_creation() {
        let temp = tempdir().unwrap();

        let session_config = SqliteSessionStoreConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        };
        let session_store: Arc<dyn SessionStore> =
            Arc::new(SqliteSessionStore::new(session_config).unwrap());

        let agent_registry = Arc::new(AgentRegistry::new());

        let execution_adapter: Arc<dyn ExecutionAdapter> = Arc::new(MockExecutionAdapter);

        let a2a_policy = Arc::new(AgentToAgentPolicy::permissive());

        let context = GatewayContext::new(
            Arc::clone(&session_store),
            agent_registry.clone(),
            execution_adapter.clone(),
            a2a_policy.clone(),
        );

        // Verify getters return the same Arc instances
        assert!(Arc::ptr_eq(context.session_store(), &session_store));
        assert!(Arc::ptr_eq(context.agent_registry(), &agent_registry));
        assert!(Arc::ptr_eq(context.a2a_policy(), &a2a_policy));
    }

    #[tokio::test]
    async fn test_gateway_context_clone() {
        let temp = tempdir().unwrap();

        let session_config = SqliteSessionStoreConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        };
        let session_store: Arc<dyn SessionStore> =
            Arc::new(SqliteSessionStore::new(session_config).unwrap());
        let agent_registry = Arc::new(AgentRegistry::new());
        let execution_adapter: Arc<dyn ExecutionAdapter> = Arc::new(MockExecutionAdapter);
        let a2a_policy = Arc::new(AgentToAgentPolicy::permissive());

        let context = GatewayContext::new(
            Arc::clone(&session_store),
            agent_registry.clone(),
            execution_adapter.clone(),
            a2a_policy.clone(),
        );

        let cloned = context.clone();

        // Both should point to the same underlying resources
        assert!(Arc::ptr_eq(context.session_store(), cloned.session_store()));
        assert!(Arc::ptr_eq(
            context.agent_registry(),
            cloned.agent_registry()
        ));
        assert!(Arc::ptr_eq(context.a2a_policy(), cloned.a2a_policy()));
    }

    #[test]
    fn test_gateway_context_debug() {
        let temp = tempdir().unwrap();

        let session_config = SqliteSessionStoreConfig {
            db_path: temp.path().join("sessions.db"),
            ..Default::default()
        };
        let session_store: Arc<dyn SessionStore> =
            Arc::new(SqliteSessionStore::new(session_config).unwrap());
        let agent_registry = Arc::new(AgentRegistry::new());
        let execution_adapter: Arc<dyn ExecutionAdapter> = Arc::new(MockExecutionAdapter);
        let a2a_policy = Arc::new(AgentToAgentPolicy::permissive());

        let context =
            GatewayContext::new(session_store, agent_registry, execution_adapter, a2a_policy);

        let debug_str = format!("{:?}", context);
        assert!(debug_str.contains("GatewayContext"));
        assert!(debug_str.contains("session_store"));
        assert!(debug_str.contains("agent_registry"));
        assert!(debug_str.contains("execution_adapter"));
        assert!(debug_str.contains("a2a_policy"));
    }
}
