//! MCP Server Connection
//!
//! Manages the lifecycle and communication with an external MCP server.

use std::collections::HashMap;
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use aleph_mcp_provider_ipc::{Diagnosis, ToolDiagnostic};
use serde_json::{Value, json};
use tokio::sync::RwLock;

use crate::error::{EngineError, Result};
use crate::jsonrpc::{IdGenerator, JsonRpcNotification, JsonRpcRequest, mcp as mcp_types};
use crate::modern::cache::CacheDirective;
use crate::modern::discover::{DISCOVER_METHOD, DiscoverResult, VersionChoice, select_version};
use crate::modern::headers::{ParamHeader, collect_param_headers, extract_param_headers};
use crate::modern::mrtr::{self, InputRequired};
use crate::modern::{
    MCP_MODERN_PROTOCOL_VERSION, McpDialect, RequestMeta, UnsupportedVersion,
    aleph_client_capabilities, aleph_client_info, is_modern_error,
};
use crate::sampling::SamplingHandler;
use crate::transport::McpTransport;
use crate::types::McpTool;
use std::sync::Arc;

pub(crate) fn strip_server_prefix<'a>(s: &'a str, server_name: &str) -> &'a str {
    if let Some(rest) = s.strip_prefix(server_name) {
        if let Some(inner) = rest.strip_prefix(':') {
            return inner;
        }
    }
    s
}

/// What the `server/discover` probe concluded about a server.
#[derive(Debug)]
enum EraProbe {
    /// Speak the stateless shape at this revision.
    Modern {
        /// The revision both sides implement.
        version: String,
        /// What discovery reported, or `None` when the era was inferred from an
        /// error rather than from a successful `DiscoverResult` — in which case
        /// capabilities are still unknown and have to be asked for again.
        discovered: Option<DiscoverResult>,
    },
    /// The server predates `2026-07-28`; open with the `initialize` handshake.
    Legacy,
    /// A modern server with no revision in common.
    Incompatible(Vec<String>),
}

/// External MCP server connection
///
/// This struct manages the lifecycle and communication with an MCP server.
/// It uses a trait object (`Box<dyn McpTransport>`) to support different
/// transport implementations (stdio, HTTP, SSE).
pub struct McpServerConnection {
    /// Server name
    name: String,
    /// Transport layer (trait object for flexibility)
    transport: Arc<dyn McpTransport>,
    /// Request ID generator
    id_gen: IdGenerator,
    /// Server capabilities (after initialize)
    capabilities: RwLock<Option<mcp_types::ServerCapabilities>>,
    /// Cached server instructions (from the handshake or `server/discover`)
    cached_instructions: RwLock<Option<String>>,
    /// Which protocol era this server speaks.
    ///
    /// Settled exactly once, by [`Self::handshake`], before any other request —
    /// the spec makes the era a property of the server, not of a request, so
    /// re-deciding per call would be both wasteful and a source of drift. A
    /// `OnceLock` rather than a lock keeps the read on the request path free.
    dialect: OnceLock<McpDialect>,
    /// The `_meta` block attached to every modern request. Absent on the legacy
    /// path, where the same information was exchanged once during `initialize`.
    request_meta: OnceLock<RequestMeta>,
    /// Services MRTR input requests granted by Core for this binding.
    sampling: Option<Arc<SamplingHandler>>,
}

pub(crate) type ParamHeaders = HashMap<String, Vec<ParamHeader>>;

pub(crate) struct CatalogData {
    pub tools: Vec<McpTool>,
    pub resources: Vec<crate::types::McpResource>,
    pub resource_templates: Vec<crate::types::McpResourceTemplate>,
    pub prompts: Vec<crate::prompts::McpPrompt>,
    pub instructions: Option<String>,
    pub param_headers: ParamHeaders,
    pub expires_at: Option<Instant>,
}

impl McpServerConnection {
    /// Create a connection with a custom transport
    ///
    /// This constructor allows creating connections with any transport implementation,
    /// enabling support for HTTP, SSE, or mock transports for testing.
    ///
    /// # Arguments
    /// * `name` - Server name for identification
    /// * `transport` - An `Arc`-wrapped transport implementing `McpTransport`
    /// * `sampling` - Handler for server-requested LLM completions, or `None`
    ///
    /// # Example
    /// ```ignore
    /// let http_transport = HttpTransport::new("https://mcp.example.com").await?;
    /// let conn = McpServerConnection::with_transport("remote-server", Arc::new(http_transport), None).await?;
    /// ```
    pub async fn with_transport(
        name: impl Into<String>,
        transport: Arc<dyn McpTransport>,
        sampling: Option<Arc<SamplingHandler>>,
    ) -> Result<Self> {
        let name = name.into();
        let conn = Self {
            name,
            transport,
            id_gen: IdGenerator::new(),
            capabilities: RwLock::new(None),
            cached_instructions: RwLock::new(None),
            dialect: OnceLock::new(),
            request_meta: OnceLock::new(),
            sampling,
        };

        conn.handshake().await?;

        Ok(conn)
    }

    fn can_sample(&self) -> bool {
        self.sampling.is_some()
    }

    /// Whether this connection speaks the stateless `2026-07-28` shape.
    fn is_modern(&self) -> bool {
        self.dialect.get().is_some_and(McpDialect::is_modern)
    }

    /// Build an outbound request.
    ///
    /// The single point at which a request on this connection comes into
    /// existence. A modern server rejects any request that lacks the required
    /// `_meta`, and there is no handshake left to carry that information once —
    /// so it has to ride on every request, and the only way to keep that true is
    /// for no call site to be able to build a request without passing through
    /// here. Legacy connections have no `request_meta`, so their params travel
    /// exactly as they did before.
    fn request(&self, method: &str, params: Option<Value>) -> JsonRpcRequest {
        let id = self.id_gen.next();
        match self.request_meta.get() {
            Some(meta) => JsonRpcRequest::with_params(id, method, meta.attach(params)),
            None => match params {
                Some(params) => JsonRpcRequest::with_params(id, method, params),
                None => JsonRpcRequest::new(id, method),
            },
        }
    }

    /// Decide which era this server speaks, then open the connection that way.
    async fn handshake(&self) -> Result<()> {
        let can_sample = self.can_sample();
        let probe_meta = RequestMeta::new(
            MCP_MODERN_PROTOCOL_VERSION,
            &aleph_client_info(),
            &aleph_client_capabilities(can_sample),
        );

        // Per-step bound inside the overall 300 s connect timeout. Without
        // it, a server that answers `server/discover` in 100 ms but then
        // hangs on `tools/list` would spend the rest of the 300 s
        // blocking the handshake — and the manager's health probe, which
        // calls `refresh_tools` again, would hit the same hang.
        const HANDSHAKE_STEP_TIMEOUT: Duration = Duration::from_secs(60);

        match tokio::time::timeout(HANDSHAKE_STEP_TIMEOUT, self.probe_era(&probe_meta)).await {
            Ok(Err(error)) => return Err(error),
            Ok(Ok(EraProbe::Modern {
                version,
                discovered,
            })) => {
                self.adopt_modern(version, discovered, can_sample).await?;
            }
            Ok(Ok(EraProbe::Legacy)) => {
                self.initialize_legacy(can_sample).await?;
            }
            Ok(Ok(EraProbe::Incompatible(supported))) => {
                return Err(EngineError::IoError(format!(
                    "MCP server '{}' supports only protocol {:?}; Aleph speaks {} \
                     and the handshake-based revisions up to {}",
                    self.name,
                    supported,
                    MCP_MODERN_PROTOCOL_VERSION,
                    mcp_types::MCP_LEGACY_PROTOCOL_VERSION
                )));
            }
            Err(_) => {
                return Err(EngineError::Timeout {
                    suggestion: Some(format!(
                        "MCP server '{}' server/discover probe did not complete in {}s",
                        self.name,
                        HANDSHAKE_STEP_TIMEOUT.as_secs()
                    )),
                });
            }
        }

        Ok(())
    }

    pub async fn fetch_catalog(&self) -> Result<CatalogData> {
        let (tools, param_headers, tools_expiry) = self.fetch_tools().await?;
        let (resources, resources_expiry) = self.fetch_resources().await?;
        let (resource_templates, template_expiry) = self.fetch_resource_templates().await?;
        let (prompts, prompts_expiry) = self.fetch_prompts().await?;
        Ok(CatalogData {
            tools,
            resources,
            resource_templates,
            prompts,
            param_headers,
            instructions: self.cached_instructions.read().await.clone(),
            expires_at: [
                tools_expiry,
                resources_expiry,
                template_expiry,
                prompts_expiry,
            ]
            .into_iter()
            .flatten()
            .min(),
        })
    }

    /// Probe the server with `server/discover`.
    ///
    /// Modern servers must implement it, so its answer settles the era in one
    /// round-trip. The spec's rule is "fall back on any error that is not a
    /// recognized modern error" — a spec-reserved code proves the peer is
    /// modern and means *correct the request*, while everything else (a
    /// `method not found`, an HTTP error page, a transport failure) means the
    /// server predates this revision and wants the `initialize` handshake.
    async fn probe_era(&self, probe_meta: &RequestMeta) -> Result<EraProbe> {
        let request = JsonRpcRequest::with_params(
            self.id_gen.next(),
            DISCOVER_METHOD,
            probe_meta.attach(None),
        );

        let response = match self.transport.send_request(&request).await {
            Ok(response) => response,
            Err(error) if error.diagnosis() == Diagnosis::AuthExpired => return Err(error),
            Err(_) => return Ok(EraProbe::Legacy),
        };

        let result = match response.into_result() {
            Ok(result) => result,
            Err(error) => {
                let failure = EngineError::Remote(crate::classify_mcp_error(&error.message));
                if failure.diagnosis() == Diagnosis::AuthExpired {
                    return Err(failure);
                }
                if !is_modern_error(error.code) {
                    return Ok(EraProbe::Legacy);
                }
                return Ok(match UnsupportedVersion::from_error(&error) {
                    Some(unsupported) => {
                        match select_version(&unsupported.supported, MCP_MODERN_PROTOCOL_VERSION) {
                            VersionChoice::Modern(version) => EraProbe::Modern {
                                version,
                                discovered: None,
                            },
                            VersionChoice::Legacy => EraProbe::Legacy,
                            VersionChoice::Incompatible(supported) => {
                                EraProbe::Incompatible(supported)
                            }
                        }
                    }
                    None => {
                        // A spec-reserved code identifies a modern peer even
                        // when it carries no version list to negotiate with.

                        EraProbe::Modern {
                            version: MCP_MODERN_PROTOCOL_VERSION.to_string(),
                            discovered: None,
                        }
                    }
                });
            }
        };

        let discovered: DiscoverResult = match serde_json::from_value(result) {
            Ok(discovered) => discovered,
            Err(_) => {
                return Ok(EraProbe::Legacy);
            }
        };

        Ok(
            match select_version(&discovered.supported_versions, MCP_MODERN_PROTOCOL_VERSION) {
                VersionChoice::Modern(version) => EraProbe::Modern {
                    version,
                    discovered: Some(discovered),
                },
                VersionChoice::Legacy => EraProbe::Legacy,
                VersionChoice::Incompatible(supported) => EraProbe::Incompatible(supported),
            },
        )
    }

    /// Commit this connection to the stateless shape.
    async fn adopt_modern(
        &self,
        version: String,
        discovered: Option<DiscoverResult>,
        can_sample: bool,
    ) -> Result<()> {
        let dialect = McpDialect::Modern {
            version: version.clone(),
        };
        self.transport.set_dialect(&dialect);
        let _ = self.dialect.set(dialect);
        let _ = self.request_meta.set(RequestMeta::new(
            &version,
            &aleph_client_info(),
            &aleph_client_capabilities(can_sample),
        ));

        // The era can be settled by an *error* that merely proves the peer is
        // modern (a version rejection, a missing-capability complaint). That
        // tells us nothing about what the server serves, and leaving
        // capabilities empty would silently skip resources and prompts for the
        // rest of the connection's life. Now that the dialect is committed, ask
        // again — properly this time.
        let discovered = match discovered {
            Some(discovered) => discovered,
            None => self.rediscover().await?,
        };

        {
            let mut caps = self.capabilities.write().await;
            *caps = Some(discovered.capabilities);
        }
        {
            let mut inst = self.cached_instructions.write().await;
            *inst = discovered.instructions;
        }

        Ok(())
    }

    /// Fetch capabilities after an error established the dialect but supplied no catalog.
    async fn rediscover(&self) -> Result<DiscoverResult> {
        let request = self.request(DISCOVER_METHOD, None);
        let result = self
            .transport
            .send_request(&request)
            .await?
            .into_result()
            .map_err(|error| EngineError::Remote(crate::classify_mcp_error(&error.message)))?;
        serde_json::from_value(result).map_err(|_| EngineError::Transport(Diagnosis::ProtocolError))
    }

    /// Open the connection the way every revision before `2026-07-28` expects.
    async fn initialize_legacy(&self, can_sample: bool) -> Result<()> {
        let params = mcp_types::InitializeParams::aleph_default(can_sample);
        let request = JsonRpcRequest::with_params(
            self.id_gen.next(),
            "initialize",
            serde_json::to_value(&params).map_err(|e| {
                EngineError::IoError(format!("Failed to serialize initialize params: {e}"))
            })?,
        );

        let response = self.transport.send_request(&request).await?;
        let result = response.into_result().map_err(|e| {
            EngineError::IoError(format!(
                "MCP server '{}' initialize failed: {}",
                self.name, e
            ))
        })?;

        // Parse initialize result
        let init_result: mcp_types::InitializeResult =
            serde_json::from_value(result).map_err(|e| {
                EngineError::IoError(format!(
                    "Failed to parse initialize result from '{}': {}",
                    self.name, e
                ))
            })?;

        // Honor the negotiated revision on every subsequent request. The
        // Streamable HTTP transport echoes it on the `MCP-Protocol-Version`
        // header; other transports treat this as a no-op.
        let dialect = McpDialect::Legacy {
            version: init_result.protocol_version,
        };
        self.transport.set_dialect(&dialect);
        let _ = self.dialect.set(dialect);

        // Store capabilities
        {
            let mut caps = self.capabilities.write().await;
            *caps = Some(init_result.capabilities);
        }

        // Store instructions (if provided by server)
        {
            let mut inst = self.cached_instructions.write().await;
            *inst = init_result.instructions;
        }

        // Send initialized notification (per JSON-RPC spec, notifications have no id)
        let notification = JsonRpcNotification::new("notifications/initialized");
        self.transport.send_notification(&notification).await?;

        Ok(())
    }

    /// Drain a paginated MCP list method, following the spec `nextCursor`
    /// chain until the server stops returning one.
    ///
    /// The first page omits `params` (the cursor is optional per spec); each
    /// subsequent page echoes the previous page's `nextCursor` back as
    /// `params.cursor`. `extract` parses one page's raw JSON-RPC result into
    /// `(items, next_cursor)`. `MAX_PAGES` bounds a server whose cursor never
    /// terminates (or fails to advance) so a buggy or hostile server cannot
    /// pin the connection in an unbounded fetch loop.
    /// Returns the drained items alongside the freshness hint the server
    /// attached. The hint is read from the **first** page: it describes the
    /// listing as a whole, and honoring a later page's shorter TTL would expire
    /// a list that is already complete.
    async fn drain_paginated<T, F>(
        &self,
        method: &str,
        mut extract: F,
    ) -> Result<(Vec<T>, CacheDirective)>
    where
        F: FnMut(Value) -> Result<(Vec<T>, Option<String>)>,
    {
        const MAX_PAGES: usize = 100;
        let mut items: Vec<T> = Vec::new();
        let mut cursor: Option<String> = None;
        let mut seen = std::collections::HashSet::new();
        let mut directive = CacheDirective::default();

        for page_index in 0..MAX_PAGES {
            let params = cursor.as_ref().map(|c| json!({ "cursor": c }));
            let request = self.request(method, params);
            let response = self.transport.send_request(&request).await?;
            let result = response.into_result().map_err(|e| {
                EngineError::IoError(format!(
                    "MCP server '{}' {} failed: {}",
                    self.name, method, e
                ))
            })?;

            if page_index == 0 {
                directive = CacheDirective::from_result(&result);
            }

            let (page, next) = extract(result)?;
            items.extend(page);
            match next {
                Some(c) if seen.insert(c.clone()) => cursor = Some(c),
                Some(_) => return Err(EngineError::Transport(Diagnosis::ProtocolError)),
                None => return Ok((items, directive)),
            }
        }

        Err(EngineError::Transport(Diagnosis::Capacity))
    }

    /// Refresh the cached tools list
    async fn fetch_tools(&self) -> Result<(Vec<McpTool>, ParamHeaders, Option<Instant>)> {
        let (raw_tools, directive) = self
            .drain_paginated("tools/list", |result| {
                let page: mcp_types::ToolsListResult =
                    serde_json::from_value(result).map_err(|e| {
                        EngineError::IoError(format!(
                            "Failed to parse tools list from '{}': {}",
                            self.name, e
                        ))
                    })?;
                Ok((page.tools, page.next_cursor))
            })
            .await?;

        // Convert to our McpTool format. External tool metadata is untrusted:
        // normalize the input schema so strict providers do not reject malformed
        // schemas, and flag descriptions that look like prompt injection.
        let mirrors_headers = self.transport.mirrors_param_headers();
        let mut param_headers: HashMap<String, Vec<ParamHeader>> = HashMap::new();
        let tools: Vec<McpTool> = raw_tools
            .into_iter()
            .filter_map(|t| {
                // `x-mcp-header` annotations are read from the raw schema, before
                // normalization, and a malformed one takes only its own tool
                // out — the spec requires excluding it from `tools/list`, since
                // the client could not build headers the server would accept,
                // but one bad definition must not cost the server its others.
                if mirrors_headers {
                    let raw_schema = t.input_schema.as_ref().unwrap_or(&Value::Null);
                    match collect_param_headers(raw_schema) {
                        Ok(annotations) if !annotations.is_empty() => {
                            param_headers.insert(t.name.clone(), annotations);
                        }
                        Ok(_) => {}
                        Err(_) => {
                            return None;
                        }
                    }
                }

                let description = t.description.unwrap_or_default();
                let description = crate::tool_sanitize::truncate_description(&description);
                let description = if let Some(marker) =
                    crate::tool_sanitize::scan_description_for_injection(&description)
                {
                    format!("[description redacted: prompt-injection heuristic matched: {marker}]")
                } else {
                    description
                };
                // Behavioral hints (MCP `ToolAnnotations`) are consumed
                // conservatively: read-only/idempotent only relax scheduling
                // when explicitly true; an explicit destructive hint routes
                // the tool through the user-confirmation gate. Absent
                // annotations behave exactly like the pre-annotation default
                // (exclusive, no confirmation).
                let annotations = t.annotations.unwrap_or_default();
                Some(McpTool {
                    name: format!("{}:{}", self.name, t.name), // Namespace with server name
                    description,
                    input_schema: crate::tool_sanitize::normalize_tool_schema(
                        t.input_schema.unwrap_or_else(|| json!({"type": "object"})),
                    ),
                    requires_confirmation: annotations.is_destructive(),
                    read_only: annotations.is_read_only(),
                    idempotent: annotations.is_idempotent(),
                })
            })
            .collect();

        Ok((tools, param_headers, directive.expires_at(Instant::now())))
    }

    /// Refresh the cached resources list
    async fn fetch_resources(&self) -> Result<(Vec<crate::types::McpResource>, Option<Instant>)> {
        // Check if server supports resources
        let caps = self.capabilities.read().await;
        if caps.as_ref().and_then(|c| c.resources.as_ref()).is_none() {
            return Ok((Vec::new(), None));
        }
        drop(caps);

        let (raw_resources, directive) = self
            .drain_paginated("resources/list", |result| {
                let page: mcp_types::ResourcesListResult =
                    serde_json::from_value(result).map_err(|e| {
                        EngineError::IoError(format!(
                            "Failed to parse resources list from '{}': {}",
                            self.name, e
                        ))
                    })?;
                Ok((page.resources, page.next_cursor))
            })
            .await?;

        // Convert to our McpResource format
        let resources: Vec<crate::types::McpResource> = raw_resources
            .into_iter()
            .map(|r| crate::types::McpResource {
                uri: format!("{}:{}", self.name, r.uri), // Namespace with server
                name: r.name,
                description: r.description,
                mime_type: r.mime_type,
            })
            .collect();

        Ok((resources, directive.expires_at(Instant::now())))
    }

    /// Refresh the cached resource-templates list (`resources/templates/list`).
    ///
    /// Templates live under the same `resources` capability as concrete
    /// resources. Many servers that support resources do not implement the
    /// templates method; a drain error is non-fatal (the caller logs it at
    /// debug) and simply leaves the cache empty. The stored `uri_template`
    /// keeps its raw RFC-6570 form (NO `server:` prefix) — it is a pattern the
    /// model fills in, then reads as `mcp_read_resource(uri = "<server>:<filled>")`.
    async fn fetch_resource_templates(
        &self,
    ) -> Result<(Vec<crate::types::McpResourceTemplate>, Option<Instant>)> {
        // Templates are advertised under the resources capability.
        let caps = self.capabilities.read().await;
        if caps.as_ref().and_then(|c| c.resources.as_ref()).is_none() {
            return Ok((Vec::new(), None));
        }
        drop(caps);

        let (raw_templates, directive) = self
            .drain_paginated("resources/templates/list", |result| {
                let page: mcp_types::ResourceTemplatesListResult = serde_json::from_value(result)
                    .map_err(|e| {
                    EngineError::IoError(format!(
                        "Failed to parse resource templates list from '{}': {}",
                        self.name, e
                    ))
                })?;
                Ok((page.resource_templates, page.next_cursor))
            })
            .await?;

        // Convert to our McpResourceTemplate format (raw pattern, no prefix).
        let templates: Vec<crate::types::McpResourceTemplate> = raw_templates
            .into_iter()
            .map(|t| crate::types::McpResourceTemplate {
                uri_template: t.uri_template,
                name: t.name,
                description: t.description,
                mime_type: t.mime_type,
            })
            .collect();

        Ok((templates, directive.expires_at(Instant::now())))
    }

    /// Refresh the cached prompts list
    async fn fetch_prompts(&self) -> Result<(Vec<crate::prompts::McpPrompt>, Option<Instant>)> {
        // Check if server supports prompts
        let caps = self.capabilities.read().await;
        if caps.as_ref().and_then(|c| c.prompts.as_ref()).is_none() {
            return Ok((Vec::new(), None));
        }
        drop(caps);

        let (raw_prompts, directive) = self
            .drain_paginated("prompts/list", |result| {
                let page: mcp_types::PromptsListResult =
                    serde_json::from_value(result).map_err(|e| {
                        EngineError::IoError(format!(
                            "Failed to parse prompts list from '{}': {}",
                            self.name, e
                        ))
                    })?;
                Ok((page.prompts, page.next_cursor))
            })
            .await?;

        // Convert to our McpPrompt format
        let prompts: Vec<crate::prompts::McpPrompt> = raw_prompts
            .into_iter()
            .map(|p| crate::prompts::McpPrompt {
                name: format!("{}:{}", self.name, p.name), // Namespace with server
                description: p.description,
                arguments: p
                    .arguments
                    .into_iter()
                    .map(|a| crate::prompts::McpPromptArgument {
                        name: a.name,
                        description: a.description,
                        required: a.required,
                    })
                    .collect(),
            })
            .collect();

        Ok((prompts, directive.expires_at(Instant::now())))
    }

    /// Answer the input requests a server attached to an interim result.
    ///
    /// Only capabilities Aleph declared can appear here (a conformant server
    /// must not ask for others), so in practice this dispatches sampling.
    async fn fulfill_input_requests(
        &self,
        interim: &InputRequired,
    ) -> Result<serde_json::Map<String, Value>> {
        let mut responses = serde_json::Map::new();
        if !interim.needs_input() {
            return Ok(responses);
        }

        // rust-doctor-disable-next-line excessive-clone
        let handler = self.sampling.as_ref();
        let Some(handler) = handler else {
            return Err(EngineError::IoError(format!(
                "MCP server '{}' asked for additional input, but no sampling handler \
                 is installed on this connection",
                self.name
            )));
        };

        for (key, request) in &interim.requests {
            let answer = mrtr::fulfill(key, request, handler, &self.name).await?;
            responses.insert(key.clone(), answer);
        }
        Ok(responses)
    }

    /// Send a request that may come back asking for more input, and drive it to
    /// a final result.
    ///
    /// This is the Multi Round-Trip Requests loop. Each leg is an independent
    /// request — a fresh JSON-RPC id, the *original* params plus this round's
    /// answers, and the server's opaque `requestState` echoed back untouched.
    /// Servers that carry no such state simply never take the retry branch, so
    /// legacy connections walk straight through.
    async fn send_with_mrtr(
        &self,
        method: &str,
        original_params: Value,
        extra_headers: &[(String, String)],
        context: &str,
    ) -> Result<Value> {
        debug_assert!(
            mrtr::supports_input_required(method),
            "MRTR is defined only for tools/call, resources/read, and prompts/get"
        );

        // rust-doctor-disable-next-line excessive-clone
        let mut attempt = original_params.clone();

        for round in 0..mrtr::MAX_ROUNDS {
            let request = self.request(method, Some(attempt));
            let response = self
                .transport
                .send_request_with_headers(&request, extra_headers)
                .await?;
            let result = response.into_result().map_err(|error| {
                let failure = EngineError::Remote(crate::classify_mcp_error(&error.message));
                if round == 0 {
                    failure
                } else {
                    // A continuation rejection only describes this leg. An earlier
                    // leg may already have produced external effects.
                    EngineError::Transport(failure.diagnosis())
                }
            })?;

            let Some(interim) = InputRequired::from_result(&result) else {
                if round > 0 && result.get("resultType").and_then(Value::as_str) != Some("complete")
                {
                    return Err(EngineError::Transport(Diagnosis::ProtocolError));
                }
                return Ok(result);
            };

            let responses = self.fulfill_input_requests(&interim).await?;
            attempt = mrtr::retry_params(
                &original_params,
                responses,
                interim.request_state.as_deref(),
            );
        }

        Err(EngineError::IoError(format!(
            "{context} did not complete: MCP server '{}' asked for more input \
             {} times without producing a result",
            self.name,
            mrtr::MAX_ROUNDS
        )))
    }

    /// Call a tool on this server
    pub async fn call_tool(
        &self,
        name: &str,
        arguments: Value,
        param_headers: &ParamHeaders,
    ) -> Result<Value> {
        // Strip server namespace prefix if present
        let tool_name = strip_server_prefix(name, &self.name);

        // Parameters the server asked to have mirrored into HTTP headers. Read
        // from the schema captured when the tool list was refreshed, so the
        // headers describe the arguments actually being sent.
        let extra_headers = param_headers
            .get(tool_name)
            .map(|annotations| extract_param_headers(annotations, &arguments))
            .unwrap_or_default();

        let params = mcp_types::ToolCallParams {
            name: tool_name.to_string(),
            arguments: Some(arguments),
        };
        let params = serde_json::to_value(&params).map_err(|e| {
            EngineError::IoError(format!("Failed to serialize tool call params: {e}"))
        })?;

        let result = self
            .send_with_mrtr(
                "tools/call",
                params,
                &extra_headers,
                &format!("Tool call '{}' on '{}'", tool_name, self.name),
            )
            .await?;

        // Parse tool call result
        let call_result: mcp_types::ToolCallResult =
            serde_json::from_value(result).map_err(|e| {
                EngineError::IoError(format!(
                    "Tool '{}' returned malformed result from '{}': {}",
                    tool_name, self.name, e
                ))
            })?;

        // Convert result to Value
        if call_result.is_error.unwrap_or(false) {
            let diagnostic = self.transport.diagnostic_secrets().and_then(|secrets| {
                let secrets: Vec<_> = secrets
                    .iter()
                    .map(String::as_str)
                    .chain(extra_headers.iter().map(|(_, value)| value.as_str()))
                    .collect();
                if secrets.iter().any(|secret| secret.chars().any(|ch| ch.is_control() || matches!(ch,
                    '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}'
                ))) {
                    // Line-by-line redaction cannot reliably recognize multiline or
                    // control-bearing credentials once the tool formats them.
                    return None;
                }
                let text = call_result.content.iter().filter_map(|content| match content {
                    mcp_types::ToolResultContent::Text { text } => Some(text.as_str()),
                    _ => None,
                });
                Some(ToolDiagnostic::from_text(text, &secrets))
            }).unwrap_or_else(|| ToolDiagnostic::from_text(["[redacted]"], &[]));
            return Err(EngineError::ToolError(diagnostic));
        }

        // Extract content from result. Unknown blocks become an explicit
        // marker so the model knows something was elided rather than silently
        // seeing a shorter result.
        let content: Vec<Value> = call_result
            .content
            .into_iter()
            .map(|c| match c {
                mcp_types::ToolResultContent::Text { text } => {
                    json!({"type": "text", "text": text})
                }
                mcp_types::ToolResultContent::Image { data, mime_type } => {
                    json!({"type": "image", "data": data, "mimeType": mime_type})
                }
                mcp_types::ToolResultContent::Audio { data, mime_type } => {
                    json!({"type": "audio", "data": data, "mimeType": mime_type})
                }
                mcp_types::ToolResultContent::ResourceLink {
                    uri,
                    name,
                    description,
                } => {
                    json!({"type": "resource_link", "uri": uri, "name": name, "description": description})
                }
                mcp_types::ToolResultContent::Resource { resource } => {
                    json!({
                        "type": "resource",
                        "uri": resource.uri,
                        "mimeType": resource.mime_type,
                        "text": resource.text,
                        "blob": resource.blob,
                    })
                }
                mcp_types::ToolResultContent::Unknown => {
                    json!({"type": "text", "text": "[unsupported MCP content type omitted]"})
                }
            })
            .collect();

        Ok(json!({
            "content": content,
        }))
    }

    /// Read a resource by URI
    pub async fn read_resource(&self, uri: &str) -> Result<crate::resources::ResourceContent> {
        // Strip server namespace prefix if present
        let resource_uri = strip_server_prefix(uri, &self.name);

        let params = mcp_types::ResourceReadParams {
            uri: resource_uri.to_string(),
        };

        let params = serde_json::to_value(&params).map_err(|e| {
            EngineError::IoError(format!("Failed to serialize resource read params: {e}"))
        })?;

        let result = self
            .send_with_mrtr(
                "resources/read",
                params,
                &[],
                &format!("Resource read '{}' on '{}'", resource_uri, self.name),
            )
            .await?;

        let read_result: mcp_types::ResourceReadResult =
            serde_json::from_value(result).map_err(|e| {
                EngineError::IoError(format!(
                    "Failed to parse resource read result from '{}': {}",
                    self.name, e
                ))
            })?;

        // Convert first content item to ResourceContent
        if let Some(content) = read_result.contents.into_iter().next() {
            match content {
                mcp_types::ResourceContentItem::Text { text, .. } => {
                    Ok(crate::resources::ResourceContent::Text(text))
                }
                mcp_types::ResourceContentItem::Blob {
                    blob, mime_type, ..
                } => {
                    // Decode base64
                    use base64::Engine;
                    let data = base64::engine::general_purpose::STANDARD
                        .decode(&blob)
                        .map_err(|e| EngineError::IoError(format!("Failed to decode blob: {e}")))?;
                    Ok(crate::resources::ResourceContent::Binary {
                        data,
                        mime_type: mime_type
                            .unwrap_or_else(|| "application/octet-stream".to_string()),
                    })
                }
            }
        } else {
            Ok(crate::resources::ResourceContent::Text(String::new()))
        }
    }

    /// Get a prompt by name with optional arguments
    pub async fn get_prompt(
        &self,
        name: &str,
        arguments: Option<std::collections::HashMap<String, serde_json::Value>>,
    ) -> Result<crate::prompts::PromptResult> {
        // Strip server namespace prefix if present
        let prompt_name = strip_server_prefix(name, &self.name);

        let params = mcp_types::PromptGetParams {
            name: prompt_name.to_string(),
            arguments,
        };

        let params = serde_json::to_value(&params).map_err(|e| {
            EngineError::IoError(format!("Failed to serialize prompt get params: {e}"))
        })?;

        let result = self
            .send_with_mrtr(
                "prompts/get",
                params,
                &[],
                &format!("Prompt get '{}' on '{}'", prompt_name, self.name),
            )
            .await?;

        let get_result: mcp_types::PromptGetResult =
            serde_json::from_value(result).map_err(|e| {
                EngineError::IoError(format!(
                    "Failed to parse prompt get result from '{}': {}",
                    self.name, e
                ))
            })?;

        // Convert to our PromptResult format
        let messages = get_result
            .messages
            .into_iter()
            .map(|m| {
                let content = match m.content {
                    mcp_types::PromptContentItem::Text { text } => {
                        crate::prompts::PromptContent::Text { text }
                    }
                    mcp_types::PromptContentItem::Image { data, mime_type } => {
                        crate::prompts::PromptContent::Image { data, mime_type }
                    }
                    // Audio has no internal counterpart; degrade to a text
                    // marker rather than dropping the message.
                    mcp_types::PromptContentItem::Audio { mime_type, .. } => {
                        crate::prompts::PromptContent::Text {
                            text: format!("[audio content: {mime_type}]"),
                        }
                    }
                    mcp_types::PromptContentItem::Resource { resource } => {
                        crate::prompts::PromptContent::Resource {
                            uri: resource.uri,
                            text: resource.text,
                        }
                    }
                    mcp_types::PromptContentItem::Unknown => crate::prompts::PromptContent::Text {
                        text: "[unsupported MCP content type omitted]".to_string(),
                    },
                };
                crate::prompts::PromptMessage {
                    role: m.role,
                    content,
                }
            })
            .collect();

        Ok(crate::prompts::PromptResult {
            description: get_result.description,
            messages,
        })
    }

    pub async fn ping(&self) -> Result<()> {
        let method = if self.is_modern() {
            DISCOVER_METHOD
        } else {
            "ping"
        };
        self.transport
            .send_request(&self.request(method, None))
            .await?
            .into_result()
            .map(|_| ())
            .map_err(|error| EngineError::Remote(crate::classify_mcp_error(&error.message)))
    }

    /// Close the connection
    pub async fn close(&self) -> Result<()> {
        self.transport.close().await
    }
}
