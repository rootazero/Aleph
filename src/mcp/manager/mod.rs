//! Core admission, lifecycle, and typed bindings for outbound MCP providers.

mod config;
mod handle;
mod provider_binding;
mod provider_catalog;
mod provider_credentials;
mod provider_definitions;
mod provider_management;
mod provider_manager;
mod provider_resources;
pub use provider_binding::McpBinding;
pub(crate) use provider_binding::McpToolCatalog;
mod secret_resolver;
mod types;

pub use config::McpPersistentConfig;
#[cfg(test)]
pub(crate) use handle::test_support;
pub use handle::McpManagerHandle;
pub(crate) use handle::PluginMcpServer;
pub(crate) use provider_management::PersistedDefinitions;
pub use types::{
    HealthStatus, McpManagerConfig, McpManagerEvent, McpServerInfo, McpServerStatusDetail,
    McpTransportType, ServerHealth,
};
