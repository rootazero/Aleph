//! Core MCP policy, ownership, credentials and typed Provider bindings.

pub mod auth;
pub mod error_class;
pub mod jsonrpc;
pub mod manager;
pub mod presets;
mod prompts;
pub mod protocol;
mod redact;
mod resources;
pub mod sampling;
pub mod sampling_bridge;
pub(crate) mod tool_bridge;
mod tool_sanitize;
pub mod types;

pub use auth::{
    CallbackResult, CallbackServer, ClientInfo, OAuthEntry, OAuthProvider, OAuthServerMetadata,
    OAuthStorage, OAuthTokens,
};
pub use error_class::{classify_mcp_error, McpErrorKind};
pub use prompts::{McpPrompt, McpPromptArgument, PromptContent, PromptMessage, PromptResult};
pub use protocol::IncludeContext;
pub use redact::redact_mcp_error;
pub use resources::ResourceContent;
pub use sampling::SamplingCallback;
pub use sampling_bridge::{decline_sampling_llm, register_sampling_llm, serve_sampling};
pub use tool_bridge::spawn_tool_bridge;
#[cfg(test)]
pub(crate) use tool_bridge::CAPABILITY_READ_BUILTIN_NAMES;
pub use tool_sanitize::{normalize_tool_schema, scan_description_for_injection};
pub use types::{
    McpRemoteServerConfig, McpResource, McpTool, McpToolFilter, McpToolResult, TransportPreference,
};

pub use manager::{
    HealthStatus, McpBinding, McpManagerConfig, McpManagerEvent, McpManagerHandle,
    McpPersistentConfig, McpServerInfo, McpServerStatusDetail, McpTransportType, ServerHealth,
};
pub use presets::{McpPreset, PresetCategory, PresetEnvVar, PresetTransport};
