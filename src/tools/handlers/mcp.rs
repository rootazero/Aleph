//! A tool handler preserves the MCP binding and the remote dispatch outcome.

#[cfg(test)]
use crate::sync_primitives::Arc;

use aleph_mcp_provider_ipc::{Diagnosis, WireFailure};
use async_trait::async_trait;
use serde_json::Value;

#[cfg(test)]
use crate::error::AlephError;
use crate::extension::plugin_target::PluginAccess;
use crate::mcp::manager::McpConnection;
#[cfg(test)]
use crate::mcp::McpClient;
use crate::session::events::{ToolOutput, ToolOutputMetadata};
use crate::tools::handlers::ToolHandler;
use crate::tools::service::{ToolDefinition, ToolDefinitionMetadata, ToolError, ToolSource};

pub struct McpHandler {
    binding: McpConnection,
    server_id: String,
    tool_name: String,
    description: String,
    input_schema: Value,
    /// Scheduling/approval flags derived from the server's `ToolAnnotations`
    /// (see `McpTool`): `concurrent_safe` ← readOnlyHint, `idempotent` ←
    /// idempotentHint, `requires_approval` ← destructiveHint. Defaults are
    /// all-false (whole-world exclusive, no auto-retry, no confirmation).
    ///
    /// `max_duration_ms` is seeded from the MCP client's own request timeout
    /// (see [`Self::with_timeout_seconds`]) — never `None`, so the harness
    /// cannot mistake an MCP tool for an unbudgeted one and abort the run on
    /// a slow call.
    metadata: ToolDefinitionMetadata,
}

impl McpHandler {
    #[cfg(test)]
    pub fn new(
        client: Arc<McpClient>,
        server_id: String,
        tool_name: String,
        description: String,
        input_schema: Value,
    ) -> Self {
        Self::from_binding(
            McpConnection::Legacy(client),
            server_id,
            tool_name,
            description,
            input_schema,
        )
    }

    pub(crate) fn from_binding(
        binding: McpConnection,
        server_id: String,
        tool_name: String,
        description: String,
        input_schema: Value,
    ) -> Self {
        Self {
            binding,
            server_id,
            tool_name,
            description,
            input_schema,
            metadata: ToolDefinitionMetadata {
                max_duration_ms: Some(crate::tools::budget::mcp_tool_budget_ms(None)),
                ..ToolDefinitionMetadata::default()
            },
        }
    }

    /// Attach annotation-derived scheduling/approval flags.
    #[must_use]
    pub const fn with_flags(
        mut self,
        read_only: bool,
        idempotent: bool,
        requires_approval: bool,
    ) -> Self {
        self.metadata.concurrent_safe = read_only;
        self.metadata.idempotent = idempotent;
        self.metadata.requires_approval = requires_approval;
        self
    }

    /// Declare the owning server's configured request timeout (`None` = the
    /// client's own remote default) as this tool's wall-clock budget, plus
    /// headroom.
    ///
    /// The two clocks must stay ordered: the MCP client has to be the one that
    /// gives up, so the model receives a real `Timeout` tool error it can act
    /// on. Before this, MCP tools declared no budget at all and the harness
    /// killed the run at its own fallback (120s) — well before the client's
    /// 300s default could ever return gracefully.
    #[must_use]
    pub fn with_timeout_seconds(mut self, timeout_seconds: Option<u64>) -> Self {
        self.metadata.max_duration_ms =
            Some(crate::tools::budget::mcp_tool_budget_ms(timeout_seconds));
        self
    }

    /// The provider-safe qualified name used in the registry:
    /// `{server_id}__{short_tool_name}`, restricted to `[A-Za-z0-9_-]` and
    /// 64 chars (OpenAI-compatible function-name charset; Anthropic and
    /// Gemini accept the same alphabet).
    ///
    /// `tool_name` arrives in the manager's namespaced form
    /// (`{server}:{tool}` — see `McpServerConnection::refresh_tools`); the
    /// redundant prefix is stripped before composing so the LLM never sees
    /// `server__server:tool`, and any residual unsafe character (`:`, `.`,
    /// unicode) is mapped to `_`.
    #[must_use]
    pub fn qualified_name(&self) -> String {
        // `{server}:{tool}` -> `{tool}`, without building the prefix string:
        // the namespace separator is a literal ':' and the server id is
        // matched by `strip_prefix` directly.
        let short = self
            .tool_name
            .strip_prefix(self.server_id.as_str())
            .and_then(|rest| rest.strip_prefix(':'))
            .unwrap_or(&self.tool_name);
        qualified_tool_name(&self.server_id, short)
    }
}

pub(crate) fn qualified_tool_name(server_id: &str, short: &str) -> String {
    let prefix = qualified_prefix(server_id);
    if is_project_server(server_id) {
        return format!("{prefix}{}", &digest_name(b"mcp-tool", short)[..32]);
    }
    sanitize_tool_name(&format!("{prefix}{short}"))
}

/// Map an authored MCP tool reference to one of the command owner's servers.
pub(crate) fn scoped_tool_name(
    declared_server: &str,
    scoped_server: &str,
    name: &str,
) -> Option<String> {
    let suffix = name.strip_prefix(&qualified_prefix(declared_server))?;
    if !is_project_server(scoped_server) || suffix.is_empty() || sanitize_tool_name(name) != name {
        return None;
    }
    Some(qualified_tool_name(scoped_server, suffix))
}

fn is_project_server(server_id: &str) -> bool {
    crate::extension::mcp_config::owning_plugin_of_server_id(server_id)
        .is_some_and(|owner| owner.starts_with("p_"))
}

fn digest_name(domain: &[u8], name: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut digest = Sha256::new();
    digest.update(domain);
    digest.update(b"\0");
    digest.update(name.as_bytes());
    hex::encode(digest.finalize())
}

fn qualified_prefix(server_id: &str) -> String {
    if is_project_server(server_id) {
        format!("p_{}", &digest_name(b"mcp-server", server_id)[..30])
    } else {
        sanitize_tool_name(&format!("{server_id}__"))
    }
}

/// Whether the name matches this server's provider key format.
pub(crate) fn is_tool_key_of_server(server_id: &str, name: &str) -> bool {
    let prefix = qualified_prefix(server_id);
    let Some(suffix) = name.strip_prefix(&prefix) else {
        return false;
    };
    if is_project_server(server_id) {
        return suffix.len() == 32
            && suffix
                .bytes()
                .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    }
    !suffix.is_empty() && sanitize_tool_name(name) == name
}

/// A saturated plain prefix can consume the complete tool suffix. Count it
/// as a possible owner when checking for conflicts in the cold directory.
pub(crate) fn could_own_tool_key(server_id: &str, name: &str) -> bool {
    is_tool_key_of_server(server_id, name)
        || (name.len() == TOOL_NAME_LIMIT && qualified_prefix(server_id) == name)
}

/// A full-width plain key may have lost its tool suffix to truncation.
pub(crate) fn is_stable_tool_key_of_server(server_id: &str, name: &str) -> bool {
    (is_project_server(server_id) || name.len() < TOOL_NAME_LIMIT)
        && is_tool_key_of_server(server_id, name)
}

const TOOL_NAME_LIMIT: usize = 64;

/// Map a candidate registry name onto the provider-safe alphabet
/// `[A-Za-z0-9_-]`, truncating to 64 characters. Strict-schema providers
/// (`OpenAI` function calling) reject names outside this set with a request-
/// level 400, which would poison the whole turn for every tool.
fn sanitize_tool_name(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .take(TOOL_NAME_LIMIT)
        .collect()
}

#[async_trait]
impl ToolHandler for McpHandler {
    async fn invoke(&self, input: Value) -> Result<ToolOutput, ToolError> {
        if self.binding.is_retired() {
            return Err(ToolError::NotFound {
                name: self.qualified_name(),
            });
        }
        let access = PluginAccess::for_run();
        #[cfg(test)]
        if matches!(&self.binding, McpConnection::Legacy(_)) && is_project_server(&self.server_id) {
            let authorized =
                crate::extension::mcp_config::owning_plugin_of_server_id(&self.server_id)
                    .and_then(|owner| {
                        crate::extension::try_extension_manager()?.plugin_scope_key(owner)
                    })
                    .is_some_and(|scope| access.allows(&scope));
            if !authorized {
                return Err(ToolError::NotFound {
                    name: self.qualified_name(),
                });
            }
        }
        let result = match &self.binding {
            #[cfg(test)]
            McpConnection::Legacy(client) => client
                .call_tool(&self.tool_name, input)
                .await
                .map_err(|error| map_mcp_error(self.qualified_name(), error)),
            McpConnection::Provider(binding) => binding
                .call_tool(&access, &self.tool_name, input)
                .await
                .map_err(|error| map_provider_error(self.qualified_name(), error)),
        }?;
        if result.success {
            return Ok(ToolOutput {
                value: result.content,
                metadata: ToolOutputMetadata::default(),
            });
        }
        let error = result.error.filter(|message| !message.is_empty());
        Err(ToolError::Execution {
            name: self.qualified_name(),
            cause: crate::mcp::redact_mcp_error(
                error
                    .as_deref()
                    .unwrap_or("MCP tool returned failure without message"),
            ),
        })
    }

    fn concurrency_claim(&self, _input: &Value) -> crate::tools::concurrency::ConcurrencyClaim {
        // with_flags binds these to this MCP tool's own annotations. Retry
        // safety alone is not read-only, and concurrency safety alone must not
        // become authorization to bypass Plan/side-question gates.
        if self.metadata.idempotent && self.metadata.concurrent_safe {
            crate::tools::concurrency::ConcurrencyClaim::Shared
        } else {
            crate::tools::concurrency::ConcurrencyClaim::global()
        }
    }

    fn definition(&self) -> ToolDefinition {
        ToolDefinition {
            name: self.qualified_name(),
            description: self.description.clone(),
            input_schema: self.input_schema.clone(),
            source: ToolSource::Mcp {
                server_id: self.server_id.clone(),
            },
            metadata: self.metadata.clone(),
        }
    }
}

pub(crate) fn map_provider_error(name: String, error: WireFailure) -> ToolError {
    match error {
        WireFailure::ToolError { diagnostic } if !diagnostic.as_str().is_empty() => {
            ToolError::Execution {
                name,
                cause: crate::mcp::redact_mcp_error(diagnostic.as_str()),
            }
        }
        WireFailure::OutcomeUnknown { .. } => ToolError::OutcomeUnknown { name },
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::ConnectionUnavailable,
        } => ToolError::NotFound { name },
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::TimedOut,
        } => ToolError::Timeout {
            name,
            elapsed_ms: 0,
        },
        WireFailure::NotDispatched {
            diagnosis: diagnosis @ (Diagnosis::TransportLost | Diagnosis::Transient),
        } => ToolError::Transport {
            name,
            cause: diagnosis.to_string(),
        },
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::InvalidRequest,
        } => ToolError::ValidationFailed {
            name,
            cause: Diagnosis::InvalidRequest.to_string(),
        },
        error => ToolError::Execution {
            name,
            cause: error.to_string(),
        },
    }
}

/// Map an `AlephError` from a tools/call roundtrip into a `ToolError`.
///
/// Transport-like variants (network, I/O, timeouts) are marked retryable via
/// `ToolError::Transport` / `ToolError::Timeout`. Everything else — including
/// MCP protocol errors — is an `Execution` failure.
///
/// Free-text `cause` strings are passed through [`crate::mcp::redact_mcp_error`]
/// so a server that echoes back a secret-bearing argument or URL cannot leak
/// it into conversation history.
#[cfg(test)]
fn map_mcp_error(name: String, err: AlephError) -> ToolError {
    match err {
        AlephError::NetworkError { message, .. } => ToolError::Transport {
            name,
            cause: crate::mcp::redact_mcp_error(&message),
        },
        AlephError::IoError(msg) => ToolError::Transport {
            name,
            cause: crate::mcp::redact_mcp_error(&msg),
        },
        AlephError::McpTimeout => ToolError::Timeout {
            name,
            elapsed_ms: 0, // concrete latency not surfaced by this variant
        },
        AlephError::Timeout { .. } => ToolError::Timeout {
            name,
            elapsed_ms: 0,
        },
        AlephError::McpToolNotFound(tool) => ToolError::NotFound { name: tool },
        // Surface schema-violation prose (whether ours or relayed from the
        // MCP server) as a fixable validation failure so the LLM can rewrite
        // and retry on its next turn.
        AlephError::Validation(cause) => ToolError::ValidationFailed {
            name,
            cause: crate::mcp::redact_mcp_error(&cause),
        },
        other => ToolError::Execution {
            name,
            cause: crate::mcp::redact_mcp_error(&other.to_string()),
        },
    }
}

// =============================================================================
// Tests
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    /// The ownership test is derived from the handler's own key: whatever
    /// `qualified_name` produces for a server, that server owns — and nothing
    /// that no handler of it can produce.
    #[test]
    fn a_tool_key_belongs_to_the_server_whose_handler_made_it() {
        let server = crate::extension::mcp_config::plugin_server_id("my-plug", "my_srv");
        let key = McpHandler::new(
            Arc::new(McpClient::new()),
            server.clone(),
            "do_thing".into(),
            String::new(),
            json!({"type": "object"}),
        )
        .qualified_name();
        assert!(is_tool_key_of_server(&server, &key), "{key}");
        let other = crate::extension::mcp_config::plugin_server_id("my-plug", "other");
        assert!(!is_tool_key_of_server(&other, &key), "another server");
        assert!(
            !is_tool_key_of_server(&server, "plugin_my-plug_my_srv__"),
            "no tool part"
        );
        assert!(
            !is_tool_key_of_server(&server, "plugin_my-plug_my_srv__*"),
            "a glob is not a key any handler makes"
        );
    }

    #[test]
    fn qualified_name_uses_double_underscore() {
        let client = Arc::new(McpClient::new());
        let h = McpHandler::new(
            client,
            "time_server".into(),
            "get_time".into(),
            "returns current time".into(),
            json!({"type": "object"}),
        );
        assert_eq!(h.qualified_name(), "time_server__get_time");
    }

    #[test]
    fn definition_projects_source_and_schema() {
        let client = Arc::new(McpClient::new());
        let schema = json!({"type": "object", "properties": {"tz": {"type": "string"}}});
        let h = McpHandler::new(
            client,
            "time_server".into(),
            "get_time".into(),
            "desc".into(),
            schema.clone(),
        );
        let def = h.definition();
        assert_eq!(def.name, "time_server__get_time");
        assert_eq!(def.description, "desc");
        assert_eq!(def.input_schema, schema);
        assert_eq!(
            def.source,
            ToolSource::Mcp {
                server_id: "time_server".into()
            }
        );
    }

    #[test]
    fn qualified_name_strips_redundant_server_prefix() {
        // Production registration receives the manager's namespaced name
        // ("server:tool"); the qualified form must not double-prefix or
        // leak the provider-invalid colon.
        let client = Arc::new(McpClient::new());
        let h = McpHandler::new(
            client,
            "github".into(),
            "github:create_issue".into(),
            "d".into(),
            json!({"type": "object"}),
        );
        assert_eq!(h.qualified_name(), "github__create_issue");
    }

    #[test]
    fn qualified_name_sanitizes_unsafe_chars_and_truncates() {
        let client = Arc::new(McpClient::new());
        let h = McpHandler::new(
            client,
            "svr".into(),
            "other:tool.v2".into(), // foreign prefix is NOT stripped, only sanitized
            "d".into(),
            json!({}),
        );
        assert_eq!(h.qualified_name(), "svr__other_tool_v2");

        let long = "x".repeat(100);
        assert_eq!(sanitize_tool_name(&long).len(), 64);
    }

    #[test]
    fn with_flags_projects_into_definition_metadata() {
        let client = Arc::new(McpClient::new());
        let h = McpHandler::new(
            client,
            "svr".into(),
            "read_thing".into(),
            "d".into(),
            json!({}),
        )
        .with_flags(true, true, false);
        let def = h.definition();
        assert!(def.metadata.concurrent_safe);
        assert!(def.metadata.idempotent);
        assert!(!def.metadata.requires_approval);

        let client = Arc::new(McpClient::new());
        let destructive = McpHandler::new(
            client,
            "svr".into(),
            "drop_db".into(),
            "d".into(),
            json!({}),
        )
        .with_flags(false, false, true);
        assert!(destructive.definition().metadata.requires_approval);
        assert!(!destructive.definition().metadata.concurrent_safe);
    }

    #[test]
    fn shared_claim_requires_both_intrinsic_flags() {
        use crate::tools::concurrency::ConcurrencyClaim;
        for (idempotent, read_only) in [(false, false), (true, false), (false, true), (true, true)]
        {
            let handler = McpHandler::new(
                Arc::new(McpClient::new()),
                "svr".into(),
                "claim_fixture".into(),
                "d".into(),
                json!({}),
            )
            .with_flags(idempotent, read_only, false);
            let expected = if idempotent && read_only {
                ConcurrencyClaim::Shared
            } else {
                ConcurrencyClaim::global()
            };
            assert_eq!(handler.concurrency_claim(&json!({})), expected);
        }
    }

    #[test]
    fn terminal_provider_tool_diagnostic_keeps_its_text_without_allowing_retry() {
        let failure = WireFailure::ToolError {
            diagnostic: aleph_mcp_provider_ipc::ToolDiagnostic::from_text(
                ["missing required document", "Authorization: a-secret"],
                &[],
            ),
        };
        let error = map_provider_error("docs__query".into(), failure);
        assert!(!error.is_retryable());
        assert!(error.to_string().contains("missing required document"));
        assert!(!error.to_string().contains("a-secret"));
    }

    #[test]
    fn map_mcp_error_network_is_transport() {
        let err = AlephError::NetworkError {
            message: "connection reset".into(),
            suggestion: None,
        };
        match map_mcp_error("s__t".into(), err) {
            ToolError::Transport { name, cause } => {
                assert_eq!(name, "s__t");
                assert!(cause.contains("connection reset"));
            }
            other => panic!("expected Transport, got {other:?}"),
        }
    }

    #[test]
    fn map_mcp_error_io_is_transport() {
        let err = AlephError::IoError("stream closed".into());
        assert!(matches!(
            map_mcp_error("s__t".into(), err),
            ToolError::Transport { .. }
        ));
    }

    #[test]
    fn map_mcp_error_timeout_is_timeout() {
        assert!(matches!(
            map_mcp_error("s__t".into(), AlephError::McpTimeout),
            ToolError::Timeout { .. }
        ));
    }

    #[test]
    fn map_mcp_error_tool_not_found_is_not_found() {
        let err = AlephError::McpToolNotFound("missing".into());
        match map_mcp_error("s__t".into(), err) {
            ToolError::NotFound { name } => assert_eq!(name, "missing"),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }

    #[test]
    fn map_mcp_error_other_is_execution() {
        let err = AlephError::Other {
            message: "boom".into(),
            suggestion: None,
        };
        match map_mcp_error("s__t".into(), err) {
            ToolError::Execution { name, cause } => {
                assert_eq!(name, "s__t");
                assert!(cause.contains("boom"));
            }
            other => panic!("expected Execution, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn invoke_tool_not_registered_returns_execution_mapped_from_not_found() {
        // Empty McpClient: call_tool on unknown tool yields
        // AlephError::McpToolNotFound, which map_mcp_error routes to NotFound.
        let client = Arc::new(McpClient::new());
        let h = McpHandler::new(client, "svr".into(), "ghost".into(), "d".into(), json!({}));
        let err = h.invoke(json!({})).await.expect_err("should fail");
        match err {
            ToolError::NotFound { name } => assert_eq!(name, "ghost"),
            other => panic!("expected NotFound, got {other:?}"),
        }
    }
}
