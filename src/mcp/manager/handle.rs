//! MCP Manager Handle
//!
//! Public API for the outbound MCP provider manager.
//!
//! The handle provides a thread-safe interface for:
//! - Server lifecycle management (add, remove, start, stop, restart)
//! - Querying server state and capabilities
//! - Aggregating server-provided instructions across healthy servers
//! - Subscribing to manager events

use std::path::PathBuf;

use aleph_mcp_provider_ipc::ConnectionKey;
use tokio::sync::{broadcast, mpsc, oneshot};

use crate::{
    capability::{
        descriptor::{CapabilityDescriptor, CapabilityId},
        facade::{BackendLease, BackendSourceEvidence},
    },
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    gateway::mcp_provider::McpProviderRuntime,
    secrets::AsyncSecretResolver,
    sync_primitives::Arc,
};

use super::types::{McpManagerConfig, McpManagerEvent, McpServerInfo, McpServerStatusDetail};
use super::{
    provider_definitions::DefinitionOwner, provider_management::PersistedDefinitions,
    provider_manager::ProviderManager, McpBinding, McpPersistentConfig,
};
use crate::error::{AlephError, Result};

/// Cloneable handle for Core's outbound MCP provider manager.
#[derive(Clone)]
pub struct McpManagerHandle {
    provider: Arc<ProviderManager>,
}

#[derive(Clone)]
pub(crate) struct PluginMcpServer {
    manager: Arc<ProviderManager>,
    owner: DefinitionOwner,
    id: String,
}

impl PluginMcpServer {
    pub(crate) fn id(&self) -> &str {
        &self.id
    }

    pub(crate) async fn remove(&self) -> Result<()> {
        let DefinitionOwner::Transient { scope, token } = &self.owner else {
            unreachable!("plugin MCP server owns a transient definition");
        };
        self.manager
            .remove_transient(&self.id, scope.clone(), *token)
            .await
            .map_err(AlephError::other)
    }

    pub(crate) async fn call_tool(
        &self,
        name: &str,
        args: serde_json::Value,
    ) -> Result<crate::mcp::types::McpToolResult> {
        let access = PluginAccess::for_run();
        let attempt = self
            .manager
            .start_owned(&self.id, &access, false, Some(&self.owner));
        if let Some(attempt) = attempt {
            let _ = tokio::time::timeout(std::time::Duration::from_secs(15), attempt.wait()).await;
        }
        let binding = self
            .manager
            .binding_owned(&self.id, Some(&self.owner))
            .ok_or_else(|| {
                AlephError::other(format!(
                    "memory MCP server '{}' not running (method={name})",
                    self.id
                ))
            })?;
        binding
            .call_tool(&access, name, args)
            .await
            .map_err(|error| AlephError::other(error.to_string()))
    }
}

impl McpManagerHandle {
    pub async fn new_provider(
        runtime: McpProviderRuntime,
        config_path: Option<PathBuf>,
        ownership: Arc<crate::capability::ownership::OwnershipTree>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)> {
        let config_path = config_path.unwrap_or_else(McpPersistentConfig::default_path);
        let config = McpPersistentConfig::load(&config_path).await?;
        let (provider, inbox) = ProviderManager::new(runtime, config, config_path, ownership)
            .map_err(AlephError::other)?;
        let worker = tokio::spawn(provider.clone().run(inbox));
        Ok((Self { provider }, worker))
    }

    pub(crate) async fn guard_definition(
        &self,
        expected: &McpManagerConfig,
        instance: uuid::Uuid,
        retire: super::provider_manager::RetireDefinition,
    ) -> bool {
        let _mutation = self.provider.mutation.write().await;
        let config = self.provider.config.lock().await;
        let id = &expected.id;
        let Ok(expected) = serde_json::to_value(expected) else {
            return false;
        };
        if config.definition_instances.get(id) != Some(&instance)
            || !config
                .servers
                .get(id)
                .is_some_and(|stored| serde_json::to_value(stored).ok().as_ref() == Some(&expected))
            || !self.provider.definitions().get(id).is_some_and(|row| {
                row.owner == DefinitionOwner::Persisted
                    && serde_json::to_value(&row.config).ok().as_ref() == Some(&expected)
            })
        {
            return false;
        }
        let Ok(mut guard) = self.provider.definition_guards.lock() else {
            return false;
        };
        if !self.provider.definitions().restrict_callbacks(id) {
            return false;
        }
        guard.insert(id.clone(), retire);
        true
    }

    /// A disabled or replaced definition has no authority, even when offline.
    /// The callback receives a live binding only for a verified provider generation.
    pub(crate) fn with_active_definition<T>(
        &self,
        id: &str,
        revision: &str,
        check: impl FnOnce(
            Option<&McpBinding>,
            tokio::sync::watch::Ref<'_, crate::gateway::mcp_provider::ProviderSnapshot>,
        ) -> T,
    ) -> Option<T> {
        let definitions = self.provider.definitions();
        let row = definitions.active_persisted(id)?;
        let provider = self.provider.provider_status.borrow();
        if !provider.enabled
            || provider
                .provider_revision
                .as_deref()
                .is_some_and(|desired| desired != revision)
            || provider
                .active_revision
                .as_deref()
                .is_some_and(|active| active != revision)
        {
            return None;
        }
        let binding = if provider.accepting && provider.active_revision.is_some() {
            row.live_binding(&PluginAccess::global())
                .filter(|binding| provider.generation == binding.key().provider_generation)
        } else {
            None
        };
        Some(check(binding, provider))
    }

    /// Apply committed per-server admission before admitting new work.
    pub fn apply_server_activation(&self, enabled: &std::collections::BTreeMap<String, bool>) {
        self.provider.definitions().apply_server_activation(enabled);
    }

    pub fn install_secret_resolver(&self, resolver: Arc<dyn AsyncSecretResolver>) {
        *self
            .provider
            .secrets
            .write()
            .expect("MCP secret resolver lock poisoned") = Some(resolver);
    }

    pub(crate) fn resource_descriptors(
        &self,
        access: &PluginAccess,
        visible: impl Fn(&CapabilityDescriptor) -> bool,
    ) -> Vec<CapabilityDescriptor> {
        self.provider
            .definitions()
            .iter()
            .filter_map(|definition| definition.live_binding(access))
            .flat_map(|binding| binding.catalog.resources(&visible))
            .collect()
    }

    pub(crate) fn resource_lease(
        &self,
        access: &PluginAccess,
        id: &CapabilityId,
        key: Option<&ConnectionKey>,
        visible: impl Fn(&CapabilityDescriptor) -> bool,
    ) -> Option<BackendLease> {
        let definitions = self.provider.definitions();
        let lease_for = |binding: &McpBinding| {
            let (descriptor, owner_generation) = binding.catalog.resource(id)?;
            visible(&descriptor).then(|| BackendLease {
                owner: descriptor.owner.clone(),
                descriptor,
                owner_generation,
                source: BackendSourceEvidence::McpResource(binding.key().clone()),
                required_resources: Vec::new(),
            })
        };
        if let Some(key) = key {
            let binding = definitions
                .get(&key.server_id)?
                .live_binding(access)
                .filter(|binding| binding.key() == key)?;
            return lease_for(binding);
        }
        let lease = definitions
            .iter()
            .find_map(|definition| lease_for(definition.live_binding(access)?));
        lease
    }

    pub(crate) fn provider_runtime(&self) -> &McpProviderRuntime {
        &self.provider.runtime
    }

    pub(crate) fn scoped_server_ids(&self, access: &PluginAccess) -> Vec<String> {
        self.provider
            .definitions()
            .iter()
            .filter(|row| access.allows(row.scope()))
            .map(|row| row.config.id.clone())
            .collect()
    }

    pub(crate) fn server_in_scope(&self, id: &str, access: &PluginAccess) -> bool {
        self.provider
            .definitions()
            .get(id)
            .is_some_and(|row| access.allows(row.scope()))
    }

    pub(crate) async fn prepare_scope(
        &self,
        access: &PluginAccess,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        self.prepare_servers(access, None, deadline).await
    }

    pub(crate) async fn prepare_servers(
        &self,
        access: &PluginAccess,
        only: Option<&[String]>,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        self.provider.prepare_scope(access, only, deadline).await;
        Ok(())
    }

    pub(crate) fn install_tool_projection_barrier(
        &self,
    ) -> Option<mpsc::Receiver<oneshot::Sender<()>>> {
        let provider = &self.provider;
        let (sender, receiver) = mpsc::channel(32);
        provider.tool_barriers.set(sender).ok()?;
        Some(receiver)
    }

    pub(crate) async fn wait_for_tool_projection(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let provider = &self.provider;
        let sender = provider
            .tool_barriers
            .get()
            .ok_or_else(|| AlephError::other("MCP tool projection is unavailable"))?;
        tokio::time::timeout_at(deadline, async {
            let (ack, wait) = oneshot::channel();
            sender
                .send(ack)
                .await
                .map_err(|_| AlephError::channel_closed("MCP tool bridge closed"))?;
            wait.await
                .map_err(|_| AlephError::channel_closed("MCP tool bridge closed"))
        })
        .await
        .map_err(|_| AlephError::other("MCP tool projection did not settle by its deadline"))?
    }

    pub async fn get_binding(&self, server_id: impl AsRef<str>) -> Result<Option<McpBinding>> {
        Ok(self.provider.binding(server_id.as_ref()))
    }

    pub(crate) async fn add_scoped_server(
        &self,
        config: McpManagerConfig,
        scope: ScopeKey,
    ) -> Result<PluginMcpServer> {
        let manager = self.provider.clone();
        let id = config.id.clone();
        let token = manager
            .add_transient(config, scope.clone())
            .await
            .map_err(AlephError::other)?;
        Ok(PluginMcpServer {
            manager,
            owner: DefinitionOwner::Transient { scope, token },
            id,
        })
    }

    // ===== Lifecycle Methods =====

    /// Adds a persisted MCP definition. The provider connects on eligible demand.
    pub async fn add_server(&self, config: McpManagerConfig) -> Result<()> {
        self.provider
            .save_definition(config)
            .await
            .map_err(AlephError::other)
    }

    /// Remove a server by ID
    ///
    /// This will stop the server if running and remove it from the manager.
    pub async fn remove_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        self.provider
            .remove_definition(&server_id)
            .await
            .map_err(AlephError::other)
    }

    /// Restart a specific server
    ///
    /// This will stop the server (if running) and start it again.
    pub async fn restart_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        self.provider
            .stop_server(&server_id)
            .await
            .map_err(AlephError::other)?;
        self.provider
            .start_server(&server_id)
            .await
            .map_err(AlephError::other)
    }

    /// Starts a configured server or joins its current connection attempt.
    pub async fn start_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        self.provider
            .start_server(&server_id)
            .await
            .map_err(AlephError::other)
    }

    /// Stops a configured server and suppresses automatic discovery until explicitly started.
    pub async fn stop_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        self.provider
            .stop_server(&server_id)
            .await
            .map_err(AlephError::other)
    }

    // ===== Query Methods =====

    /// List all registered servers
    ///
    /// Returns a lightweight summary of each server.
    pub async fn list_servers(&self) -> Result<Vec<McpServerInfo>> {
        Ok(self.provider.list_servers())
    }

    pub(crate) fn settings_servers(&self, access: &PluginAccess) -> Vec<(McpServerInfo, ScopeKey)> {
        self.provider.settings_servers(Some(access))
    }

    /// List all persisted server configurations (full config).
    ///
    /// Unlike [`Self::list_servers`] (lightweight `McpServerInfo`), this returns
    /// the complete `McpManagerConfig` for each persisted server — enough to
    /// render and edit command/args/env. Transient plugin-owned servers are not
    /// included.
    pub async fn list_server_configs(&self) -> Result<Vec<McpManagerConfig>> {
        let mut configs: Vec<_> = self
            .provider
            .config
            .lock()
            .await
            .servers
            .values()
            .cloned()
            .collect();
        configs.sort_by(|left, right| left.id.cmp(&right.id));
        Ok(configs)
    }

    pub(crate) async fn get_server_config(&self, id: &str) -> Option<McpManagerConfig> {
        self.provider.config.lock().await.servers.get(id).cloned()
    }

    pub(crate) async fn lock_persisted_definitions(&self) -> PersistedDefinitions<'_> {
        self.provider.lock_persisted_definitions().await
    }

    /// Get detailed status for a specific server
    ///
    /// Returns `None` if the server doesn't exist.
    pub async fn get_status(
        &self,
        server_id: impl Into<String>,
    ) -> Result<Option<McpServerStatusDetail>> {
        let server_id = server_id.into();
        Ok(self.provider.status(&server_id))
    }

    // ===== Aggregation =====

    /// Get aggregated server-provided `instructions` from all healthy servers.
    ///
    /// Used by the prompt builder to populate `McpInstructionsLayer` so each
    /// connected server's usage guidance reaches the system prompt.
    pub async fn aggregate_instructions(
        &self,
    ) -> Result<Vec<crate::thinker::prompt_layer::McpServerInstruction>> {
        Ok(self.provider.instructions(&PluginAccess::for_run()))
    }

    // ===== Control Methods =====

    /// Gracefully shutdown the manager
    ///
    /// This will stop all running servers and stop the provider worker.
    pub async fn shutdown(&self) -> Result<()> {
        self.provider.shutdown().await.map_err(AlephError::other)
    }

    // ===== Sampling Methods =====

    /// Set callback for handling sampling requests from MCP servers
    ///
    /// This callback will be invoked when any MCP server sends a
    /// sampling/createMessage request to use the host's LLM.
    pub async fn set_sampling_callback<F, Fut>(&self, callback: F) -> Result<()>
    where
        F: Fn(crate::mcp::jsonrpc::mcp::SamplingRequest) -> Fut + Send + Sync + 'static,
        Fut: std::future::Future<
                Output = crate::error::Result<crate::mcp::jsonrpc::mcp::SamplingResponse>,
            > + Send
            + 'static,
    {
        let boxed: crate::mcp::sampling::SamplingCallback =
            Box::new(move |req| Box::pin(callback(req)));
        *self
            .provider
            .sampling
            .write()
            .expect("MCP sampling lock poisoned") = Some(Arc::new(boxed));
        Ok(())
    }

    // ===== Event Subscription =====

    /// Subscribe to manager events
    ///
    /// Returns a receiver that will receive all events emitted by the manager.
    /// Events include server lifecycle changes, capability updates, and manager status.
    ///
    /// # Example
    ///
    /// ```ignore
    /// let mut events = handle.subscribe();
    /// tokio::spawn(async move {
    ///     while let Ok(event) = events.recv().await {
    ///         match event {
    ///             McpManagerEvent::ServerStarted { server_id, .. } => {
    ///                 println!("Server {} started", server_id);
    ///             }
    ///             _ => {}
    ///         }
    ///     }
    /// });
    /// ```
    #[must_use]
    pub fn subscribe(&self) -> broadcast::Receiver<McpManagerEvent> {
        self.provider.events.subscribe()
    }

    /// Whether the manager's worker is still running.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        self.provider.is_running()
    }
}

impl std::fmt::Debug for McpManagerHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("McpManagerHandle")
            .field("is_running", &self.is_running())
            .finish()
    }
}

#[cfg(test)]
#[path = "test_support.rs"]
pub(crate) mod test_support;
