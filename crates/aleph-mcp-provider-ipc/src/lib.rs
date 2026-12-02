//! Same-host stdio contract between Core and the outbound MCP provider.
//!
//! Core issues the binding identities and decides visibility and authorization.
//! The private JSON frames can contain authorized connection credentials. Write
//! them only to the private pipe. Debug output omits credentials and IPC
//! correlation values. Wire failure diagnoses omit remote error text.

mod framing;
pub mod jsonrpc;
pub mod prompts;
pub mod protocol;
pub mod resources;
pub mod types;

use std::{collections::HashMap, fmt, io, path::PathBuf};

use serde::{Deserialize, Serialize};
use serde_json::Value;

use prompts::{McpPrompt, PromptResult};
use protocol::{SamplingRequest, SamplingResponse};
use resources::ResourceContent;
use types::{McpResource, McpResourceTemplate, McpTool, TransportPreference};

pub use framing::{decode_frame_body, encode_frame_body, frame_len, read_frame, write_frame};

pub const PROTOCOL_VERSION: u16 = 1;
pub const PROVIDER_ID: &str = "aleph-mcp-provider";
pub const MAX_FRAME_BYTES: usize = 16 * 1024 * 1024;

#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Hello {
    pub protocol_version: u16,
    pub provider_id: String,
    pub provider_generation: u64,
}

impl fmt::Debug for Hello {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Hello")
            .field("protocol_version", &self.protocol_version)
            .finish_non_exhaustive()
    }
}

impl Hello {
    pub fn new(provider_generation: u64) -> Self {
        Self {
            protocol_version: PROTOCOL_VERSION,
            provider_id: PROVIDER_ID.to_owned(),
            provider_generation,
        }
    }

    /// Validate the client's hello before adopting its Core-issued generation.
    pub fn validate_protocol(&self) -> Result<(), WireError> {
        if self.protocol_version != PROTOCOL_VERSION {
            return Err(WireError::ProtocolVersion);
        }
        if self.provider_id != PROVIDER_ID {
            return Err(WireError::ProviderId);
        }
        Ok(())
    }

    /// Validate the provider's echo against the generation Core issued.
    pub fn validate(&self, expected_generation: u64) -> Result<(), WireError> {
        self.validate_protocol()?;
        if self.provider_generation != expected_generation {
            return Err(WireError::ProviderGeneration);
        }
        Ok(())
    }
}

/// Compare all fields as a single identity. Scope and owner tokens are opaque to the provider.
#[derive(Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionKey {
    pub provider_generation: u64,
    pub connection_generation: u64,
    pub scope_token: String,
    pub owner_token: String,
    pub server_id: String,
}

impl fmt::Debug for ConnectionKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionKey").finish_non_exhaustive()
    }
}

/// Access material resolved by Core for one connection. Only private IPC
/// should serialize this type. In particular, OAuth refresh tokens stay in Core.
#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(transparent)]
pub struct AccessHeaders(HashMap<String, String>);

impl From<HashMap<String, String>> for AccessHeaders {
    fn from(headers: HashMap<String, String>) -> Self {
        Self(headers)
    }
}

impl From<AccessHeaders> for HashMap<String, String> {
    fn from(headers: AccessHeaders) -> Self {
        headers.0
    }
}

impl fmt::Debug for AccessHeaders {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccessHeaders").finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionSpec {
    pub key: ConnectionKey,
    pub transport: ConnectionTransport,
    pub timeout_seconds: Option<u64>,
    /// Set before MCP initialization only when Core granted a Sampling callback.
    pub sampling_enabled: bool,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConnectionTransport {
    Stdio {
        command: String,
        args: Vec<String>,
        env: HashMap<String, String>,
        #[serde(default, with = "native_path")]
        cwd: Option<PathBuf>,
        requires_runtime: Option<String>,
    },
    Remote {
        url: String,
        headers: AccessHeaders,
        preference: TransportPreference,
    },
}

impl fmt::Debug for ConnectionTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Stdio { .. } => "Stdio",
            Self::Remote { .. } => "Remote",
        };
        f.debug_struct(name).finish_non_exhaustive()
    }
}

mod native_path {
    use std::{
        ffi::OsString,
        path::{Path, PathBuf},
    };

    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    // Same-host IPC preserves Unix bytes or Windows code units through OsStr.
    pub(super) fn serialize<S: Serializer>(
        path: &Option<PathBuf>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        path.as_deref().map(Path::as_os_str).serialize(serializer)
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<PathBuf>, D::Error> {
        Option::<OsString>::deserialize(deserializer).map(|path| path.map(PathBuf::from))
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum PreflightTarget {
    /// Candidate process readiness check without external connections.
    Provider,
    /// Check the remote endpoint for an authorized binding, including a pending connection.
    Remote {
        key: ConnectionKey,
        url: String,
        headers: AccessHeaders,
    },
}

impl fmt::Debug for PreflightTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Provider => f.write_str("Provider"),
            Self::Remote { key, .. } => f
                .debug_struct("Remote")
                .field("key", key)
                .finish_non_exhaustive(),
        }
    }
}

/// Core uses one forward request ID namespace for the lifetime of the pipe.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CoreFrame {
    Request {
        id: u64,
        request: Request,
    },
    CallbackResponse {
        id: u64,
        key: ConnectionKey,
        result: Result<CallbackResponse, WireFailure>,
    },
}

impl fmt::Debug for CoreFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Request { request, .. } => f
                .debug_struct("Request")
                .field("request", request)
                .finish_non_exhaustive(),
            Self::CallbackResponse { result, .. } => f
                .debug_struct("CallbackResponse")
                .field("result", result)
                .finish_non_exhaustive(),
        }
    }
}

impl CoreFrame {
    /// Match a reply against the provider's pending callback identity.
    pub fn into_callback_response(
        self,
        expected_id: u64,
        expected_key: &ConnectionKey,
    ) -> Result<Result<CallbackResponse, WireFailure>, WireError> {
        let Self::CallbackResponse { id, key, result } = self else {
            return Err(WireError::UnexpectedFrame);
        };
        if id != expected_id {
            return Err(WireError::CorrelationId);
        }
        if &key != expected_key {
            return Err(WireError::ConnectionKey);
        }
        Ok(result)
    }
}

/// Provider callback IDs use a namespace independent of forward request IDs.
#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum ProviderFrame {
    Response {
        id: u64,
        result: Result<Response, WireFailure>,
    },
    CallbackRequest {
        id: u64,
        key: ConnectionKey,
        request: CallbackRequest,
    },
    /// Invalidate the cached catalog after committing a complete revision.
    CatalogChanged { key: ConnectionKey, revision: u64 },
}

impl fmt::Debug for ProviderFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Response { result, .. } => f
                .debug_struct("Response")
                .field("result", result)
                .finish_non_exhaustive(),
            Self::CallbackRequest { request, .. } => f
                .debug_struct("CallbackRequest")
                .field("request", request)
                .finish_non_exhaustive(),
            Self::CatalogChanged { revision, .. } => f
                .debug_struct("CatalogChanged")
                .field("revision", revision)
                .finish_non_exhaustive(),
        }
    }
}

impl ProviderFrame {
    /// Match a reply against Core's pending forward request ID.
    pub fn into_response(
        self,
        expected_id: u64,
    ) -> Result<Result<Response, WireFailure>, WireError> {
        let Self::Response { id, result } = self else {
            return Err(WireError::UnexpectedFrame);
        };
        if id != expected_id {
            return Err(WireError::CorrelationId);
        }
        Ok(result)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Request {
    Hello {
        hello: Hello,
    },
    Connect {
        spec: ConnectionSpec,
    },
    Disconnect {
        key: ConnectionKey,
    },
    Snapshot {
        key: ConnectionKey,
    },
    /// List compact binding summaries. Fetch each complete catalog by exact key.
    List,
    /// Tool name in the catalog for this binding.
    CallTool {
        key: ConnectionKey,
        name: String,
        arguments: Value,
    },
    /// Opaque resource URI or a filled template for this binding.
    ReadResource {
        key: ConnectionKey,
        uri: String,
    },
    /// Prompt name in the catalog for this binding.
    GetPrompt {
        key: ConnectionKey,
        name: String,
        arguments: Option<HashMap<String, Value>>,
    },
    Preflight {
        target: PreflightTarget,
    },
    /// Target a forward request on this pipe. Cancellation does not establish its outcome.
    Cancel {
        request_id: u64,
    },
    Shutdown,
}

impl fmt::Debug for Request {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Hello { .. } => "Hello",
            Self::Connect { .. } => "Connect",
            Self::Disconnect { .. } => "Disconnect",
            Self::Snapshot { .. } => "Snapshot",
            Self::List => "List",
            Self::CallTool { .. } => "CallTool",
            Self::ReadResource { .. } => "ReadResource",
            Self::GetPrompt { .. } => "GetPrompt",
            Self::Preflight { .. } => "Preflight",
            Self::Cancel { .. } => "Cancel",
            Self::Shutdown => "Shutdown",
        };
        f.write_str(name)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum Response {
    Hello {
        hello: Hello,
    },
    Connect {
        binding: BindingSummary,
    },
    Disconnect,
    Snapshot {
        snapshot: CatalogSnapshot,
    },
    List {
        bindings: Vec<BindingSummary>,
    },
    /// Successful MCP tool output. Errors use the frame's `WireFailure` result.
    CallTool {
        content: Value,
    },
    ReadResource {
        content: ResourceContent,
    },
    GetPrompt {
        result: PromptResult,
    },
    Preflight,
    Cancel {
        cancelled: bool,
    },
    Shutdown,
}

impl fmt::Debug for Response {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let name = match self {
            Self::Hello { .. } => "Hello",
            Self::Connect { .. } => "Connect",
            Self::Disconnect => "Disconnect",
            Self::Snapshot { .. } => "Snapshot",
            Self::List { .. } => "List",
            Self::CallTool { .. } => "CallTool",
            Self::ReadResource { .. } => "ReadResource",
            Self::GetPrompt { .. } => "GetPrompt",
            Self::Preflight => "Preflight",
            Self::Cancel { .. } => "Cancel",
            Self::Shutdown => "Shutdown",
        };
        f.write_str(name)
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallbackRequest {
    Sampling {
        request: SamplingRequest,
    },
    /// The provider retains the remote request state and echoes this answer in the next MRTR leg.
    MrtrSampling {
        input_id: String,
        request: SamplingRequest,
    },
    OAuthRefresh,
}

impl fmt::Debug for CallbackRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sampling { .. } => "Sampling",
            Self::MrtrSampling { .. } => "MrtrSampling",
            Self::OAuthRefresh => "OAuthRefresh",
        })
    }
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum CallbackResponse {
    Sampling {
        response: SamplingResponse,
    },
    MrtrSampling {
        input_id: String,
        response: SamplingResponse,
    },
    OAuthRefresh {
        headers: AccessHeaders,
    },
}

impl fmt::Debug for CallbackResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Sampling { .. } => "Sampling",
            Self::MrtrSampling { .. } => "MrtrSampling",
            Self::OAuthRefresh { .. } => "OAuthRefresh",
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case", deny_unknown_fields)]
pub enum ConnectionStatus {
    Connecting,
    Ready,
    NeedsLogin,
    Disconnected,
    Failed { failure: WireFailure },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BindingSummary {
    pub key: ConnectionKey,
    pub revision: u64,
    pub status: ConnectionStatus,
}

/// Full committed catalog of one connection. A new key has its own revision history.
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CatalogSnapshot {
    pub key: ConnectionKey,
    pub revision: u64,
    pub status: ConnectionStatus,
    pub tools: Vec<McpTool>,
    pub resources: Vec<McpResource>,
    pub resource_templates: Vec<McpResourceTemplate>,
    pub prompts: Vec<McpPrompt>,
    pub instructions: Option<String>,
}

impl fmt::Debug for CatalogSnapshot {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CatalogSnapshot")
            .field("key", &self.key)
            .field("revision", &self.revision)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

/// Fixed diagnostic codes for transport, protocol and local failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(rename_all = "snake_case")]
pub enum Diagnosis {
    #[error("authorization rejected")]
    Unauthorized,
    #[error("credentials missing or expired")]
    AuthExpired,
    #[error("MCP session expired")]
    SessionExpired,
    #[error("MCP connection unavailable")]
    ConnectionUnavailable,
    #[error("MCP request is invalid")]
    InvalidRequest,
    #[error("MCP protocol error")]
    ProtocolError,
    #[error("the MCP server returned an error")]
    RemoteError,
    #[error("remote connection preflight failed")]
    PreflightFailed,
    #[error("transport lost")]
    TransportLost,
    #[error("transient MCP failure")]
    Transient,
    #[error("request deadline expired")]
    TimedOut,
    #[error("request cancelled")]
    Cancelled,
    #[error("provider capacity exceeded")]
    Capacity,
    #[error("internal provider error")]
    Internal,
}

/// Bounded text from an official MCP tool failure. Treat its content as untrusted.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(transparent)]
pub struct ToolDiagnostic(String);

impl ToolDiagnostic {
    pub const MAX_BYTES: usize = 2048;

    pub fn from_text<'a>(blocks: impl IntoIterator<Item = &'a str>, secrets: &[&str]) -> Self {
        let mut output = String::new();
        'blocks: for line in blocks.into_iter().flat_map(str::lines) {
            if !output.is_empty() {
                if output.len() == Self::MAX_BYTES {
                    break;
                }
                output.push('\n');
            }
            // Avoid retaining or copying arbitrarily large lines from untrusted tool output.
            let line = if line.len() > 4 * Self::MAX_BYTES {
                "[redacted]".to_owned()
            } else {
                line.chars().filter(|ch| !ch.is_control() && !matches!(ch,
                    '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                )).collect::<String>()
            };
            let folded = line.to_ascii_lowercase();
            let secret = [
                "authorization",
                "bearer ",
                "basic ",
                "password",
                "passwd",
                "api_key",
                "api-key",
                "api key",
                "apikey",
                "access_token",
                "access token",
                "refresh_token",
                "refresh token",
                "client_secret",
                "client secret",
                "private key",
                "cookie",
                "secret=",
                "secret:",
                "token=",
                "token:",
                "://",
            ]
            .iter()
            .any(|marker| folded.contains(marker))
                || secrets
                    .iter()
                    .any(|secret| !secret.is_empty() && line.contains(secret));
            let line = if secret { "[redacted]" } else { &line };
            for ch in line.chars() {
                if output.len() + ch.len_utf8() > Self::MAX_BYTES {
                    break 'blocks;
                }
                output.push(ch);
            }
        }
        output.truncate(output.trim_end_matches('\n').len());
        Self(output)
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl<'de> Deserialize<'de> for ToolDiagnostic {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let text = std::borrow::Cow::<str>::deserialize(deserializer)?;
        if text.len() > Self::MAX_BYTES {
            return Err(serde::de::Error::custom(
                "MCP tool diagnostic exceeds the byte limit",
            ));
        }
        Ok(Self::from_text([text.as_ref()], &[]))
    }
}

impl fmt::Debug for ToolDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ToolDiagnostic").finish_non_exhaustive()
    }
}

impl fmt::Display for ToolDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MCP tool diagnostic")
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
#[serde(tag = "outcome", rename_all = "snake_case", deny_unknown_fields)]
pub enum WireFailure {
    /// Rejected before the underlying MCP operation was dispatched.
    #[error("MCP request was not dispatched: {diagnosis}")]
    NotDispatched { diagnosis: Diagnosis },
    /// A conclusive MCP failure was received for the operation.
    #[error("MCP request failed: {diagnosis}")]
    Definitive { diagnosis: Diagnosis },
    /// The tool returned an official `isError: true` result. It is never retryable.
    #[error("MCP tool returned an error")]
    ToolError { diagnostic: ToolDiagnostic },
    /// The operation may have executed without a conclusive reply.
    #[error("MCP request outcome is unknown: {diagnosis}")]
    OutcomeUnknown { diagnosis: Diagnosis },
}

/// A local IPC contract error. Raw decoder and I/O messages can expose payload values.
#[derive(Debug, Clone, Copy, PartialEq, Eq, thiserror::Error)]
pub enum WireError {
    #[error("MCP provider protocol version mismatch")]
    ProtocolVersion,
    #[error("MCP provider identity mismatch")]
    ProviderId,
    #[error("MCP provider generation mismatch")]
    ProviderGeneration,
    #[error("MCP frame exceeds the byte limit")]
    FrameTooLarge,
    #[error("incomplete or invalid MCP frame")]
    InvalidFrame,
    #[error("MCP frame I/O failed: {0:?}")]
    Io(io::ErrorKind),
    #[error("unexpected MCP frame")]
    UnexpectedFrame,
    #[error("MCP frame correlation ID mismatch")]
    CorrelationId,
    #[error("MCP callback connection key mismatch")]
    ConnectionKey,
}

#[cfg(test)]
mod tests;
