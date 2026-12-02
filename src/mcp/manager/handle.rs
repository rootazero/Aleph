//! MCP Manager Handle
//!
//! Public API for interacting with the `McpManager` actor.
//!
//! The handle provides a thread-safe interface for:
//! - Server lifecycle management (add, remove, start, stop, restart)
//! - Querying server state and capabilities
//! - Aggregating server-provided instructions across healthy servers
//! - Subscribing to manager events

use std::path::PathBuf;

use crate::{
    extension::{plugin_target::PluginAccess, visibility::ScopeKey},
    gateway::mcp_provider::McpProviderRuntime,
    secrets::AsyncSecretResolver,
    sync_primitives::Arc,
};

use tokio::sync::{broadcast, mpsc, oneshot};

#[cfg(test)]
use super::types::McpCommand;
use super::types::{McpManagerConfig, McpManagerEvent, McpServerInfo, McpServerStatusDetail};
use super::{
    provider_definitions::DefinitionOwner, provider_manager::ProviderManager, McpBinding,
    McpPersistentConfig,
};
use crate::error::{AlephError, Result};
#[cfg(test)]
use crate::mcp::McpClient;

/// Handle for interacting with the MCP Manager actor
///
/// This is the public interface for the `McpManager`. It is cheap to clone
/// and can be shared across threads. All operations are non-blocking and
/// communicate with the actor via channels.
///
/// # Example
///
/// ```ignore
/// let handle = mcp_manager.handle();
///
/// // Add a server
/// handle.add_server(config).await?;
///
/// // List all servers
/// let servers = handle.list_servers().await?;
///
/// // Subscribe to events
/// let mut events = handle.subscribe();
/// while let Ok(event) = events.recv().await {
///     println!("Event: {:?}", event);
/// }
/// ```
#[derive(Clone)]
pub struct McpManagerHandle {
    /// Command sender for communicating with the actor
    #[cfg(test)]
    tx: Option<mpsc::Sender<McpCommand>>,
    provider: Option<Arc<ProviderManager>>,
    /// Event broadcast sender for subscribing to changes.
    event_tx: broadcast::Sender<McpManagerEvent>,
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
    /// Create a new handle
    ///
    /// This is typically called by the `McpManager` when spawning.
    #[cfg(test)]
    pub(crate) const fn new(
        tx: mpsc::Sender<McpCommand>,
        event_tx: broadcast::Sender<McpManagerEvent>,
    ) -> Self {
        Self {
            tx: Some(tx),
            provider: None,
            event_tx,
        }
    }

    pub async fn new_provider(
        runtime: McpProviderRuntime,
        config_path: Option<PathBuf>,
        ownership: Arc<crate::capability::ownership::OwnershipTree>,
    ) -> Result<(Self, tokio::task::JoinHandle<()>)> {
        let config_path = config_path.unwrap_or_else(McpPersistentConfig::default_path);
        let config = McpPersistentConfig::load(&config_path).await?;
        let (provider, inbox) = ProviderManager::new(runtime, config, config_path, ownership)
            .map_err(AlephError::other)?;
        let event_tx = provider.events.clone();
        let worker = tokio::spawn(provider.clone().run(inbox));
        Ok((
            Self {
                #[cfg(test)]
                tx: None,
                provider: Some(provider),
                event_tx,
            },
            worker,
        ))
    }

    pub fn install_secret_resolver(&self, resolver: Arc<dyn AsyncSecretResolver>) {
        if let Some(provider) = &self.provider {
            *provider
                .secrets
                .write()
                .expect("MCP secret resolver lock poisoned") = Some(resolver);
        }
    }

    pub(crate) fn resource_leases(
        &self,
        access: &PluginAccess,
    ) -> Vec<crate::capability::facade::BackendLease> {
        use crate::capability::facade::{BackendLease, BackendSourceEvidence};
        let Some(provider) = &self.provider else {
            return Vec::new();
        };
        let definitions = provider.definitions();
        definitions
            .iter()
            .filter_map(|definition| definition.attempt())
            .filter(|attempt| !attempt.cancelled.is_cancelled())
            .filter_map(|attempt| attempt.live.get().map(|live| live.binding.clone()))
            .filter(|binding| binding.allows(access))
            .flat_map(|binding| {
                binding.catalog.resources().into_iter().map(
                    move |(descriptor, owner_generation)| BackendLease {
                        owner: descriptor.owner.clone(),
                        descriptor,
                        owner_generation,
                        source: BackendSourceEvidence::McpResource(binding.key().clone()),
                        required_resources: Vec::new(),
                    },
                )
            })
            .collect()
    }

    pub fn provider_runtime(&self) -> Option<&McpProviderRuntime> {
        self.provider.as_ref().map(|provider| &provider.runtime)
    }

    pub(crate) fn scoped_server_ids(&self, access: &PluginAccess) -> Vec<String> {
        self.provider.as_ref().map_or_else(Vec::new, |provider| {
            provider
                .definitions()
                .iter()
                .filter(|row| access.allows(row.scope()))
                .map(|row| row.config.id.clone())
                .collect()
        })
    }

    pub(crate) fn server_in_scope(&self, id: &str, access: &PluginAccess) -> bool {
        self.provider.as_ref().is_some_and(|provider| {
            provider
                .definitions()
                .get(id)
                .is_some_and(|row| access.allows(row.scope()))
        })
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
        if let Some(provider) = &self.provider {
            provider.prepare_scope(access, only, deadline).await;
        }
        Ok(())
    }

    pub(crate) fn install_tool_projection_barrier(
        &self,
    ) -> Option<mpsc::Receiver<oneshot::Sender<()>>> {
        let provider = self.provider.as_ref()?;
        let (sender, receiver) = mpsc::channel(32);
        provider.tool_barriers.set(sender).ok()?;
        Some(receiver)
    }

    pub(crate) async fn wait_for_tool_projection(
        &self,
        deadline: tokio::time::Instant,
    ) -> Result<()> {
        let Some(provider) = &self.provider else {
            return Ok(());
        };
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
        Ok(self
            .provider
            .as_ref()
            .and_then(|provider| provider.binding(server_id.as_ref())))
    }

    pub(crate) async fn add_scoped_server(
        &self,
        config: McpManagerConfig,
        scope: ScopeKey,
    ) -> Result<PluginMcpServer> {
        let manager = self
            .provider
            .clone()
            .ok_or_else(|| AlephError::other("MCP provider is unavailable"))?;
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

    #[cfg(test)]
    fn legacy_tx(&self) -> Result<&mpsc::Sender<McpCommand>> {
        self.tx
            .as_ref()
            .ok_or_else(|| AlephError::other("MCP operation requires a scoped provider binding"))
    }

    // ===== Lifecycle Methods =====

    /// Adds a persisted MCP definition. The provider connects on eligible demand.
    pub async fn add_server(&self, config: McpManagerConfig) -> Result<()> {
        if let Some(provider) = &self.provider {
            return provider
                .save_definition(config)
                .await
                .map_err(AlephError::other);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::AddServer { config, respond_to })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
                .map_err(AlephError::other)
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    /// Remove a server by ID
    ///
    /// This will stop the server if running and remove it from the manager.
    pub async fn remove_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        if let Some(provider) = &self.provider {
            return provider
                .remove_definition(&server_id)
                .await
                .map_err(AlephError::other);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::RemoveServer {
                    server_id,
                    respond_to,
                })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
                .map_err(AlephError::other)
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    /// Add a **transient** (runtime-only) MCP server.
    ///
    /// Like [`Self::add_server`] but the config is never persisted to disk and
    /// disappears when the process exits. Intended for plugin-owned servers
    /// whose lifecycle is governed by the plugin system. Idempotent: a no-op if
    /// a server with the same ID is already running.
    #[cfg(test)]
    pub async fn add_transient_server(&self, config: McpManagerConfig) -> Result<()> {
        let (respond_to, rx) = oneshot::channel();

        self.legacy_tx()?
            .send(McpCommand::AddTransientServer { config, respond_to })
            .await
            .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

        rx.await
            .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
            .map_err(AlephError::other)
    }

    /// Enqueue a transient server start and return the actor's eventual
    /// answer instead of awaiting it.
    ///
    /// `add_transient_server` blocks its caller for the child's `initialize`
    /// handshake (`actor.rs:603` → `start_server_internal`); the plugin
    /// lifecycle runs on the boot path and must not. The command is on the
    /// actor's single queue once this returns, so a `remove_transient_server`
    /// sent afterwards is processed after it — the caller may dispose
    /// immediately without racing the start.
    ///
    /// `Err` only when the actor is gone (command channel closed).
    #[cfg(test)]
    pub async fn add_transient_server_detached(
        &self,
        config: McpManagerConfig,
    ) -> Result<oneshot::Receiver<std::result::Result<(), String>>> {
        let (respond_to, rx) = oneshot::channel();
        self.legacy_tx()?
            .send(McpCommand::AddTransientServer { config, respond_to })
            .await
            .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;
        Ok(rx)
    }

    /// Remove a transient server by ID without touching the persisted config.
    ///
    /// Stops the running client (if any). Safe to call for plugin-owned servers
    /// on plugin unload/uninstall — the user's MCP config file is never read or
    /// written.
    #[cfg(test)]
    pub async fn remove_transient_server(&self, server_id: impl Into<String>) -> Result<()> {
        let (respond_to, rx) = oneshot::channel();

        self.legacy_tx()?
            .send(McpCommand::RemoveTransientServer {
                server_id: server_id.into(),
                respond_to,
            })
            .await
            .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

        rx.await
            .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
            .map_err(AlephError::other)
    }

    /// Restart a specific server
    ///
    /// This will stop the server (if running) and start it again.
    pub async fn restart_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        if let Some(provider) = &self.provider {
            provider
                .stop_server(&server_id)
                .await
                .map_err(AlephError::other)?;
            return provider
                .start_server(&server_id)
                .await
                .map_err(AlephError::other);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::RestartServer {
                    server_id,
                    respond_to,
                })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
                .map_err(AlephError::other)
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    /// Start a stopped server
    ///
    /// Returns an error if the server is already running.
    pub async fn start_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        if let Some(provider) = &self.provider {
            return provider
                .start_server(&server_id)
                .await
                .map_err(AlephError::other);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::StartServer {
                    server_id,
                    respond_to,
                })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
                .map_err(AlephError::other)
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    /// Stop a running server
    ///
    /// Returns an error if the server is not running.
    pub async fn stop_server(&self, server_id: impl Into<String>) -> Result<()> {
        let server_id = server_id.into();
        if let Some(provider) = &self.provider {
            return provider
                .stop_server(&server_id)
                .await
                .map_err(AlephError::other);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::StopServer {
                    server_id,
                    respond_to,
                })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))?
                .map_err(AlephError::other)
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    // ===== Query Methods =====

    /// Get the `McpClient` for a specific server
    ///
    /// Returns `None` if the server doesn't exist or is not running.
    #[cfg(test)]
    pub async fn get_client(&self, server_id: impl Into<String>) -> Result<Option<Arc<McpClient>>> {
        let (respond_to, rx) = oneshot::channel();

        self.legacy_tx()?
            .send(McpCommand::GetClient {
                server_id: server_id.into(),
                respond_to,
            })
            .await
            .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

        rx.await
            .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
    }

    /// List all registered servers
    ///
    /// Returns a lightweight summary of each server.
    pub async fn list_servers(&self) -> Result<Vec<McpServerInfo>> {
        if let Some(provider) = &self.provider {
            return Ok(provider.list_servers());
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::ListServers { respond_to })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    /// List all persisted server configurations (full config).
    ///
    /// Unlike [`Self::list_servers`] (lightweight `McpServerInfo`), this returns
    /// the complete `McpManagerConfig` for each persisted server — enough to
    /// render and edit command/args/env. Transient plugin-owned servers are not
    /// included.
    pub async fn list_server_configs(&self) -> Result<Vec<McpManagerConfig>> {
        if let Some(provider) = &self.provider {
            let mut configs: Vec<_> = provider
                .config
                .lock()
                .await
                .servers
                .values()
                .cloned()
                .collect();
            configs.sort_by(|left, right| left.id.cmp(&right.id));
            return Ok(configs);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::ListServerConfigs { respond_to })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    /// Get detailed status for a specific server
    ///
    /// Returns `None` if the server doesn't exist.
    pub async fn get_status(
        &self,
        server_id: impl Into<String>,
    ) -> Result<Option<McpServerStatusDetail>> {
        let server_id = server_id.into();
        if let Some(provider) = &self.provider {
            return Ok(provider.status(&server_id));
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::GetStatus {
                    server_id,
                    respond_to,
                })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    // ===== Aggregation =====

    /// Get aggregated server-provided `instructions` from all healthy servers.
    ///
    /// Used by the prompt builder to populate `McpInstructionsLayer` so each
    /// connected server's usage guidance reaches the system prompt.
    pub async fn aggregate_instructions(
        &self,
    ) -> Result<Vec<crate::thinker::prompt_layer::McpServerInstruction>> {
        if let Some(provider) = &self.provider {
            return Ok(provider.instructions(&PluginAccess::for_run()));
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::AggregateInstructions { respond_to })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
    }

    // ===== Control Methods =====

    /// Gracefully shutdown the manager
    ///
    /// This will stop all running servers and terminate the actor.
    pub async fn shutdown(&self) -> Result<()> {
        if let Some(provider) = &self.provider {
            return provider.shutdown().await.map_err(AlephError::other);
        }
        #[cfg(test)]
        {
            let (respond_to, rx) = oneshot::channel();

            self.legacy_tx()?
                .send(McpCommand::Shutdown { respond_to })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;

            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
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
        if let Some(provider) = &self.provider {
            *provider
                .sampling
                .write()
                .expect("MCP sampling lock poisoned") = Some(Arc::new(boxed));
            return Ok(());
        }
        #[cfg(test)]
        {
            let (tx, rx) = oneshot::channel();
            self.legacy_tx()?
                .send(McpCommand::SetSamplingCallback {
                    callback: Arc::new(boxed),
                    respond_to: tx,
                })
                .await
                .map_err(|_| AlephError::channel_closed("McpManager command channel closed"))?;
            rx.await
                .map_err(|_| AlephError::channel_closed("McpManager response channel closed"))
        }
        #[cfg(not(test))]
        Err(AlephError::other("MCP provider is unavailable"))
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
        self.event_tx.subscribe()
    }

    /// Whether the manager's worker is still accepting commands.
    #[must_use]
    pub(crate) fn is_running(&self) -> bool {
        #[cfg(test)]
        if let Some(tx) = &self.tx {
            return !tx.is_closed();
        }
        self.provider
            .as_ref()
            .is_some_and(|provider| provider.is_running())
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
mod tests {
    use super::*;

    #[test]
    fn test_handle_debug() {
        let (tx, _rx) = mpsc::channel(1);
        let (event_tx, _) = broadcast::channel(16);
        let handle = McpManagerHandle::new(tx, event_tx);

        let debug = format!("{:?}", handle);
        assert!(debug.contains("McpManagerHandle"));
        assert!(debug.contains("is_running"));
    }

    #[tokio::test]
    async fn test_handle_is_running() {
        let (tx, rx) = mpsc::channel(1);
        let (event_tx, _) = broadcast::channel(16);
        let handle = McpManagerHandle::new(tx, event_tx);

        assert!(handle.is_running());

        // Drop the receiver to close the channel
        drop(rx);

        // After dropping, is_running should return false
        // (though it may take a moment for the channel to be marked as closed)
        // We need to try to send something to detect the closure
        let _ = handle
            .tx
            .as_ref()
            .unwrap()
            .try_send(McpCommand::ListServers {
                respond_to: oneshot::channel().0,
            });

        // Now it should be detected as closed
        assert!(!handle.is_running());
    }

    #[test]
    fn test_handle_clone() {
        let (tx, _rx) = mpsc::channel(1);
        let (event_tx, _) = broadcast::channel(16);
        let handle = McpManagerHandle::new(tx, event_tx);

        let handle2 = handle.clone();
        assert!(handle.is_running());
        assert!(handle2.is_running());
    }

    #[tokio::test]
    async fn test_channel_closed_errors() {
        let (tx, rx) = mpsc::channel(1);
        let (event_tx, _) = broadcast::channel(16);
        let handle = McpManagerHandle::new(tx, event_tx);

        // Drop the receiver immediately
        drop(rx);

        // All methods should return ChannelClosed errors
        let result = handle.list_servers().await;
        assert!(matches!(result, Err(AlephError::ChannelClosed(_))));

        let result = handle
            .add_server(McpManagerConfig::stdio("test", "Test", "/bin/true"))
            .await;
        assert!(matches!(result, Err(AlephError::ChannelClosed(_))));
    }

    #[test]
    fn test_subscribe() {
        let (tx, _rx) = mpsc::channel(1);
        let (event_tx, _) = broadcast::channel(16);
        let handle = McpManagerHandle::new(tx, event_tx);

        // Should be able to subscribe multiple times
        let _sub1 = handle.subscribe();
        let _sub2 = handle.subscribe();
    }

    #[tokio::test]
    async fn add_transient_server_detached_returns_the_actors_answer_on_the_receiver() {
        use super::super::McpManagerActor;
        let dir = tempfile::tempdir().unwrap();
        let (actor, handle) = McpManagerActor::new(Some(dir.path().join("mcp.json")))
            .await
            .unwrap();
        tokio::spawn(actor.run());
        let rx = handle
            .add_transient_server_detached(McpManagerConfig::stdio(
                "plugin:qa/never",
                "never",
                "qa-nonexistent-mcp-binary-9f3a",
            ))
            .await
            .expect("enqueue");
        let answer = tokio::time::timeout(std::time::Duration::from_secs(30), rx)
            .await
            .expect("actor answers within the spawn timeout")
            .expect("sender not dropped");
        assert!(
            answer.is_err(),
            "a nonexistent binary fails to start: {answer:?}"
        );
    }
}
