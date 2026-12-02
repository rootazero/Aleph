//! Core MCP policy, ownership, credentials and typed Provider bindings.

pub mod auth;
#[cfg(test)]
mod client;
#[cfg(test)]
mod context_injector;
pub mod error_class;
#[cfg(test)]
pub mod external;
pub mod jsonrpc;
pub mod manager;
#[cfg(test)]
pub mod modern;
#[cfg(test)]
mod preflight;
pub mod presets;
mod prompts;
pub mod protocol;
mod redact;
mod resources;
pub mod sampling;
pub mod sampling_bridge;
pub(crate) mod tool_bridge;
mod tool_sanitize;
#[cfg(test)]
pub mod transport;
pub mod types;

pub use auth::{
    CallbackResult, CallbackServer, ClientInfo, OAuthEntry, OAuthProvider, OAuthServerMetadata,
    OAuthStorage, OAuthTokens,
};
#[cfg(test)]
pub use client::{ExternalServerConfig, McpClient};
pub use error_class::{classify_mcp_error, McpErrorKind};
#[cfg(test)]
pub use external::{check_runtime, McpServerConnection, RuntimeKind};
#[cfg(test)]
pub use preflight::preflight_remote_url;
pub use prompts::{McpPrompt, McpPromptArgument, PromptContent, PromptMessage, PromptResult};
pub use protocol::IncludeContext;
pub use redact::redact_mcp_error;
pub use resources::ResourceContent;
pub use sampling::SamplingCallback;
#[cfg(test)]
pub use sampling::SamplingHandler;
pub use sampling_bridge::{decline_sampling_llm, register_sampling_llm, serve_sampling};
pub use tool_bridge::spawn_tool_bridge;
#[cfg(test)]
pub(crate) use tool_bridge::CAPABILITY_READ_BUILTIN_NAMES;
pub use tool_sanitize::{normalize_tool_schema, scan_description_for_injection};
#[cfg(test)]
pub use transport::{
    HttpTransport, HttpTransportConfig, McpTransport, NotificationCallback, SseTransport,
    SseTransportConfig, StdioTransport,
};
pub use types::{
    McpRemoteServerConfig, McpResource, McpTool, McpToolFilter, McpToolResult, TransportPreference,
};

#[cfg(test)]
pub use manager::{HealthCheckConfig, McpCommand, McpManagerActor};
pub use manager::{
    HealthStatus, McpBinding, McpManagerConfig, McpManagerEvent, McpManagerHandle,
    McpPersistentConfig, McpServerInfo, McpServerStatusDetail, McpTransportType, ServerHealth,
};
pub use presets::{McpPreset, PresetCategory, PresetEnvVar, PresetTransport};
