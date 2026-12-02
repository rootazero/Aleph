//! MCP Manager Module
//!
//! Provides the `McpManager` actor for orchestrating multiple MCP server connections.
//!
//! # Architecture
//!
//! The MCP Manager is implemented as an actor pattern:
//! - `McpManagerHandle` - Public API for interacting with the manager
//! - `McpManagerActor` - Internal actor that processes commands
//! - `McpCommand` - Command enum for actor communication
//! - `McpManagerEvent` - Events emitted by the manager
//! - `McpPersistentConfig` - Configuration persistence layer
//!
//! # Features
//!
//! - **Server Lifecycle**: Add, remove, start, stop, restart servers
//! - **Health Monitoring**: Circuit breaker pattern with automatic restarts
//! - **Instructions Aggregation**: Server `instructions` from all healthy servers
//! - **Configuration Persistence**: Save/load server configurations with env var expansion
//! - **Event Broadcasting**: Notify subscribers of state changes
//!
//! # Example
//!
//! ```ignore
//! use alephcore::mcp::manager::{McpManagerActor, McpManagerHandle, McpManagerConfig};
//!
//! // Create the actor (loads config from default path)
//! let (actor, handle) = McpManagerActor::new(None).await?;
//!
//! // Spawn the actor task
//! tokio::spawn(actor.run());
//!
//! // Add a server
//! let server_config = McpManagerConfig::stdio("my-server", "My Server", "npx")
//!     .with_args(vec!["@modelcontextprotocol/server-filesystem".to_string()])
//!     .with_runtime("node");
//!
//! handle.add_server(server_config).await?;
//!
//! // List all servers
//! let servers = handle.list_servers().await?;
//!
//! // Subscribe to events
//! let mut events = handle.subscribe();
//! while let Ok(event) = events.recv().await {
//!     println!("Event: {:?}", event);
//! }
//!
//! // Graceful shutdown
//! handle.shutdown().await?;
//! ```

#[cfg(test)]
mod actor;
mod config;
mod connection;
mod handle;
pub(crate) use connection::McpConnection;
mod provider_binding;
mod provider_catalog;
mod provider_credentials;
mod provider_definitions;
mod provider_inline;
mod provider_management;
mod provider_manager;
mod provider_resources;
pub use provider_binding::McpBinding;
pub(crate) use provider_inline::carry_inline_mcp_owner;
mod secret_resolver;
mod types;

#[cfg(test)]
pub use actor::{HealthCheckConfig, McpManagerActor};
pub use config::McpPersistentConfig;
pub use handle::McpManagerHandle;
pub(crate) use handle::PluginMcpServer;
#[cfg(test)]
pub use types::McpCommand;
pub use types::{
    HealthStatus, McpManagerConfig, McpManagerEvent, McpServerInfo, McpServerStatusDetail,
    McpTransportType, ServerHealth,
};
