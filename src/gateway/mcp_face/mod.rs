//! Aleph as an MCP **server** (Streamable HTTP, `/mcp`) — spec §3.7.
//!
//! An interface face (R4): it translates `tools/list` / `tools/call` into the
//! same scoped tool dispatch a chat turn uses and nothing else. Wire payloads
//! come from `crate::mcp::protocol`; the JSON-RPC envelope is the gateway's
//! own `crate::gateway::protocol`. Nothing here is a second MCP implementation
//! (CLAUDE.md 禁用清单).

use std::collections::BTreeSet;
use std::time::Duration;

use futures::future::BoxFuture;
use serde_json::Value;
use tokio::sync::watch;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::capability::backend::TOOL_NAMESPACE;
use crate::capability::descriptor::CapabilityId;
use crate::capability::facade::Cursor;
use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::config::types::policies::{
    effective_permission, DeclaredFacts, ExecTier, ToolFacts, ToolPermissionsConfig,
};
use crate::executor::ToolRegistry;
use crate::extension::plugin_target::PluginAccess;
use crate::extension::visibility::VisibilityCtx;
use crate::extension::PermissionAction;
use crate::mcp::protocol::{ToolAnnotations, ToolCallResult, ToolDefinition, ToolResultContent};
use crate::mcp::McpManagerHandle;
use crate::session::events::ToolOutput;
use crate::sync_primitives::Arc;
use crate::tool_metadata::{ToolHealthCache, UnifiedTool};
use crate::tools::service::{ToolError, ToolService, ToolSource};

pub mod auth;
pub mod config;
pub mod http;
pub mod protocol;
pub mod session;

pub use auth::McpCaller;
pub use config::McpFaceConfig;
pub use session::{McpClient, SessionTable, SessionView};

/// Is an Aleph operator surface (the Panel) connected right now? Boot wires
/// this to the presence probe so the face can mark a turn `unattended` when
/// nobody could answer an approval card.
pub type OperatorPresence = Arc<dyn Fn() -> BoxFuture<'static, bool> + Send + Sync>;

/// A `tools/call` for a name this face does not expose: not in the whitelist,
/// or in the whitelist but not registered on this host. A protocol error
/// (`-32602`), not an `isError` result — the client's model never called
/// anything.
#[derive(Debug, PartialEq, Eq)]
pub struct UnknownTool(pub String);

/// Appended to an `isError` text when the gate refused because nobody could
/// be asked. The gate's own text tells a chat model what to do next; an MCP
/// client's model needs to know where the card would have gone.
pub(crate) const MCP_APPROVAL_HINT: &str = "Approval could not be obtained: no Aleph operator \
surface (the Aleph Panel) is connected to receive the approval card. Ask the Aleph operator to \
open the Panel and retry, or to grant this action standing permission (`exec_grants` / \
`[policies.tool_permissions]`), or to expose only read-only tools to this MCP client.";

/// How `ConfirmDenial::lead` spells the arm where nobody was asked
/// (`({outcome:?})` of `ApprovalOutcome::Unavailable`). Pinned by a test.
const UNAVAILABLE_MARKER: &str = "(Unavailable)";

/// The face. One per process, installed by boot ([`install_mcp_face`]).
pub struct McpFace {
    enabled: bool,
    expose: watch::Sender<Arc<BTreeSet<String>>>,
    /// Non-plugin rows of the executor's runtime map, snapshotted at boot
    /// (builtins with full schemas). Plugin and MCP-bridged tools are read
    /// live per call — that is what `list_changed` promises.
    static_tools: Vec<UnifiedTool>,
    tool_registry: Arc<dyn ToolRegistry>,
    app_config: Option<Arc<tokio::sync::RwLock<crate::Config>>>,
    tool_health: Option<Arc<ToolHealthCache>>,
    operator_presence: OperatorPresence,
    sessions: SessionTable,
    /// The canonical capability source mounted by production startup. `None`
    /// preserves the compatibility constructor used by tests and non-production
    /// callers; production never reconstructs this source inside the MCP face.
    canonical_registry: Option<Arc<crate::tools::registry::ToolHandlerRegistry>>,
    canonical_host: Option<Arc<crate::capability::projection_host::ProjectionHost>>,
    capability_policy: Option<Arc<crate::capability::policy::PolicyEngine>>,
    mcp_manager: Option<McpManagerHandle>,
}

const DISCOVERY_TIMEOUT: Duration = Duration::from_secs(15);

impl McpFace {
    #[must_use]
    pub fn new(
        config: &McpFaceConfig,
        tool_registry: Arc<dyn ToolRegistry>,
        static_tools: Vec<UnifiedTool>,
        app_config: Option<Arc<tokio::sync::RwLock<crate::Config>>>,
        tool_health: Option<Arc<ToolHealthCache>>,
        operator_presence: OperatorPresence,
    ) -> Self {
        Self::new_inner(
            config,
            tool_registry,
            static_tools,
            app_config,
            tool_health,
            operator_presence,
            None,
            None,
            None,
        )
    }

    /// Construct the production face over the exact canonical registry, mounted
    /// projection host, and startup-compiled policy. The host is retained so a
    /// closed or not-yet-applied projection cannot silently degrade into the
    /// descriptorless compatibility path.
    #[must_use]
    pub fn new_with_canonical_source(
        config: &McpFaceConfig,
        tool_registry: Arc<dyn ToolRegistry>,
        static_tools: Vec<UnifiedTool>,
        app_config: Option<Arc<tokio::sync::RwLock<crate::Config>>>,
        tool_health: Option<Arc<ToolHealthCache>>,
        operator_presence: OperatorPresence,
        canonical_registry: Arc<crate::tools::registry::ToolHandlerRegistry>,
        canonical_host: Arc<crate::capability::projection_host::ProjectionHost>,
        capability_policy: Arc<crate::capability::policy::PolicyEngine>,
    ) -> Self {
        Self::new_inner(
            config,
            tool_registry,
            static_tools,
            app_config,
            tool_health,
            operator_presence,
            Some(canonical_registry),
            Some(canonical_host),
            Some(capability_policy),
        )
    }

    fn new_inner(
        config: &McpFaceConfig,
        tool_registry: Arc<dyn ToolRegistry>,
        static_tools: Vec<UnifiedTool>,
        app_config: Option<Arc<tokio::sync::RwLock<crate::Config>>>,
        tool_health: Option<Arc<ToolHealthCache>>,
        operator_presence: OperatorPresence,
        canonical_registry: Option<Arc<crate::tools::registry::ToolHandlerRegistry>>,
        canonical_host: Option<Arc<crate::capability::projection_host::ProjectionHost>>,
        capability_policy: Option<Arc<crate::capability::policy::PolicyEngine>>,
    ) -> Self {
        Self {
            enabled: config.enabled,
            expose: watch::Sender::new(Arc::new(config.expose.iter().cloned().collect())),
            static_tools: static_tools
                .into_iter()
                .filter(|t| !matches!(t.source, crate::tool_metadata::ToolSource::Plugin { .. }))
                .collect(),
            tool_registry,
            app_config,
            tool_health,
            operator_presence,
            sessions: SessionTable::new(session::MCP_SESSION_IDLE_TTL),
            canonical_registry,
            canonical_host,
            capability_policy,
            mcp_manager: None,
        }
    }

    /// Attach the process manager used by the bridge publishing into this face's registry.
    #[must_use]
    pub fn with_mcp_manager(mut self, manager: McpManagerHandle) -> Self {
        self.mcp_manager = Some(manager);
        self
    }

    #[must_use]
    pub const fn is_enabled(&self) -> bool {
        self.enabled
    }

    #[must_use]
    pub const fn sessions(&self) -> &SessionTable {
        &self.sessions
    }

    /// The current whitelist, loaded as one snapshot.
    #[must_use]
    pub fn expose(&self) -> Arc<BTreeSet<String>> {
        self.expose.borrow().clone()
    }

    /// Replace the live whitelist for requests and existing subscribers.
    pub fn apply_expose(&self, expose: &[String]) {
        let next = expose.iter().cloned().collect::<BTreeSet<_>>();
        let changed = self.expose.send_if_modified(|current| {
            if **current == next {
                return false;
            }
            *current = Arc::new(next);
            true
        });
        if changed {
            for name in self.unknown_expose() {
                tracing::warn!(tool = %name, "MCP exposure names a tool that is not registered yet");
            }
        }
    }

    /// G5, runtime half: every exposed name the face cannot serve right now.
    /// ONE derivation, read by boot (P6.7, warns) and by live-apply (P6.9,
    /// warns again after a swap).
    #[must_use]
    pub fn unknown_expose(&self) -> Vec<String> {
        let known = self.known_tool_names();
        let expose = self.expose();
        let configured: Vec<String> = expose.iter().cloned().collect();
        config::unknown_expose_names(&configured, &known)
            .into_iter()
            .map(str::to_string)
            .collect()
    }

    /// Every name the face could serve right now, ignoring `expose`.
    #[must_use]
    pub fn known_tool_names(&self) -> BTreeSet<String> {
        let mut names: BTreeSet<String> =
            self.static_tools.iter().map(|t| t.name.clone()).collect();
        if let Some(ext) = crate::extension::try_extension_manager() {
            names.extend(
                ext.mounted_plugin_tools_snapshot()
                    .into_iter()
                    .map(|t| t.name),
            );
        }
        let mcp_registry = self.canonical_registry.as_ref().or_else(|| {
            crate::gateway::execution_engine::tool_service_builder::mcp_tool_registry()
        });
        if let Some(reg) = mcp_registry {
            names.extend(reg.snapshot().keys().cloned());
        }
        names
    }

    /// Return the mounted canonical source only when all three identity and
    /// lifecycle checks agree. A configured source never falls back to a
    /// descriptorless registry when this returns `None`.
    fn canonical_source(
        &self,
    ) -> Option<(
        Arc<crate::tools::registry::ToolHandlerRegistry>,
        Arc<crate::capability::zahir_facade::ZahirFacade>,
    )> {
        let registry = self.canonical_registry.as_ref()?.clone();
        let host = self.canonical_host.as_ref()?;
        let policy = self.capability_policy.as_ref()?;
        host.current_snapshot()?;
        let facade = host.facade();
        if !facade.is_backed_by_registry(&registry) {
            return None;
        }
        let mounted_policy = facade.policy();
        if !Arc::ptr_eq(&mounted_policy, policy) {
            return None;
        }
        Some((registry, facade))
    }

    fn configured_capability_id(&self, name: &str) -> Option<CapabilityId> {
        self.capability_policy
            .as_ref()
            .filter(|policy| {
                policy.is_configured(&CapabilityId {
                    namespace: TOOL_NAMESPACE.to_string(),
                    name: name.to_string(),
                })
            })
            .map(|_| CapabilityId {
                namespace: TOOL_NAMESPACE.to_string(),
                name: name.to_string(),
            })
    }

    fn visible_servers(
        &self,
        visibility: VisibilityCtx,
    ) -> crate::tools::handlers::McpServerFilter {
        let visible = crate::gateway::execution_engine::tool_service_builder::visible_mcp_servers(
            visibility.clone(),
            crate::extension::try_extension_manager().cloned(),
        );
        let manager = self.mcp_manager.clone();
        let access = PluginAccess::Scoped(visibility);
        Arc::new(move |id| {
            visible(id)
                && manager
                    .as_ref()
                    .is_some_and(|manager| manager.server_in_scope(id, &access))
        })
    }

    /// Inbound sessions carry no authorized project root.
    fn visibility() -> VisibilityCtx {
        VisibilityCtx::default()
    }

    async fn tool_policy(&self, caller: &McpCaller) -> (ExecTier, Option<ToolPermissionsConfig>) {
        let (global_tier, permissions) = match &self.app_config {
            Some(config) => {
                let config = config.read().await;
                (
                    config.policies.exec_tier,
                    Some(config.policies.tool_permissions.clone()),
                )
            }
            None => Default::default(),
        };
        let tier = crate::gateway::execution_engine::resolve_exec_tier(
            global_tier,
            None,
            None,
            Some(caller.role),
        );
        (tier, permissions)
    }

    async fn prepare_discovery(&self, caller: &McpCaller, requested: Option<&str>) {
        let (Some(manager), Some(host), Some((registry, _))) = (
            self.mcp_manager.as_ref(),
            self.canonical_host.as_ref(),
            self.canonical_source(),
        ) else {
            return;
        };
        if !self.enabled || !manager.provider_runtime().snapshot().enabled {
            return;
        }

        let visibility = Self::visibility();
        let visible = self.visible_servers(visibility.clone());
        let access = PluginAccess::Scoped(visibility);
        let deadline = Instant::now() + DISCOVERY_TIMEOUT;
        let prepare = async {
            let (tier, permissions) = self.tool_policy(caller).await;
            let expose = self.expose();
            let entries = registry.entries_snapshot();
            let names: Vec<_> = expose
                .iter()
                .filter(|name| requested.is_none_or(|requested| requested == name.as_str()))
                .filter(|name| {
                    discovery_allowed(
                        name,
                        entries
                            .get(name.as_str())
                            .map(|entry| entry.descriptor.as_ref()),
                        tier,
                        permissions.as_ref(),
                    )
                })
                .collect();
            let servers = if names
                .iter()
                .any(|name| !entries.contains_key(name.as_str()))
            {
                manager.scoped_server_ids(&access)
            } else {
                Vec::new()
            };
            let current_expose = self.expose();
            let server_ids: BTreeSet<_> = names
                .into_iter()
                .filter(|name| current_expose.contains(*name))
                .filter_map(|name| match entries.get(name) {
                    Some(entry) => match &entry.descriptor.source {
                        ToolSource::Mcp { server_id } if visible(server_id) => {
                            Some(server_id.as_str())
                        }
                        _ => None,
                    },
                    None => unique_server_for_tool(
                        name,
                        servers.iter().map(String::as_str).filter(|id| visible(id)),
                    ),
                })
                .collect();
            if server_ids.is_empty() {
                return Ok(());
            }
            let ids: Vec<_> = server_ids.into_iter().map(str::to_owned).collect();
            manager
                .prepare_servers(&access, Some(&ids), deadline)
                .await?;
            manager.wait_for_tool_projection(deadline).await?;
            host.wait_for_registry_revision(Cursor(registry.revision()))
                .await
                .ok_or_else(|| {
                    crate::error::AlephError::other("MCP capability projection closed")
                })?;
            Ok::<_, crate::error::AlephError>(())
        };
        match tokio::time::timeout_at(deadline, prepare).await {
            Ok(Ok(())) => {}
            Ok(Err(error)) => tracing::debug!(%error, "MCP inbound discovery unavailable"),
            Err(_) => tracing::debug!("MCP inbound discovery reached its deadline"),
        }
    }

    /// The per-call registry: `expose ∩ (static builtins ∪ live plugin tools
    /// ∪ bridged MCP tools)`. Same three sources, same join order and same
    /// "existing names win" rule as `run_loop/inner.rs`.
    fn surface(
        &self,
    ) -> (
        Arc<crate::tools::runtime::LoopToolRegistry>,
        BTreeSet<String>,
    ) {
        let expose = self.expose();
        let visibility = Self::visibility();
        let visible = self.visible_servers(visibility.clone());
        let extensions = crate::extension::try_extension_manager().map(Arc::as_ref);
        let source_visible = |source: &ToolSource| match source {
            ToolSource::Mcp { server_id } => visible(server_id),
            ToolSource::Extension { plugin_id } => {
                crate::extension::visibility::owner_visible_via(extensions, plugin_id, &visibility)
            }
            _ => true,
        };
        if self.canonical_registry.is_some() {
            let mut registry = crate::tools::runtime::LoopToolRegistry::new();
            let mut allowed = BTreeSet::new();
            if let Some((source, facade)) = self.canonical_source() {
                let entries = source.entries_snapshot();
                registry.bind_canonical_registry(source, visible.clone());
                if registry.bind_canonical_facade(facade) {
                    for (name, entry) in entries.iter() {
                        if !expose.contains(name) || !source_visible(&entry.descriptor.source) {
                            continue;
                        }
                        registry.register(Box::new(
                            crate::tools::adapters::McpRegistryTool::from_canonical_entry(
                                entry, &visible,
                            ),
                        ));
                        allowed.insert(name.clone());
                    }
                }
            }
            return (Arc::new(registry), allowed);
        }

        let mut unified: Vec<UnifiedTool> = self
            .static_tools
            .iter()
            .filter(|t| expose.contains(&t.name))
            .cloned()
            .collect();
        if let Some(ext) = crate::extension::try_extension_manager() {
            unified.extend(
                ext.mounted_plugin_tools_snapshot()
                    .into_iter()
                    .filter(|t| expose.contains(&t.name))
                    .map(
                        crate::gateway::execution_engine::tool_refresh::plugin_tool_to_unified_tool,
                    ),
            );
        }
        let mut registry = crate::tools::adapters::build_registry_from_tools(
            Arc::clone(&self.tool_registry),
            &unified,
        );
        let mut allowed: BTreeSet<String> = unified.iter().map(|t| t.name.clone()).collect();
        if let Some(reg) =
            crate::gateway::execution_engine::tool_service_builder::mcp_tool_registry()
        {
            let snapshot = reg.entries_snapshot();
            for (name, entry) in snapshot.iter() {
                if !expose.contains(name)
                    || registry.get(name).is_some()
                    || !source_visible(&entry.descriptor.source)
                {
                    continue;
                }
                registry.register(Box::new(
                    crate::tools::adapters::McpRegistryTool::from_canonical_entry(entry, &visible),
                ));
                allowed.insert(name.clone());
            }
        }
        (Arc::new(registry), allowed)
    }

    /// The scoped service for one call: tier and explicit policy read live
    /// from `[policies]` (global rung only — an MCP session has no
    /// per-session knob), hooks from the extension manager, attendance from
    /// the presence probe.
    async fn tool_service(
        &self,
        caller: &McpCaller,
        session: &SessionView,
        required: Option<&str>,
    ) -> Option<Arc<dyn ToolService>> {
        let (exec_tier, permissions) = self.tool_policy(caller).await;
        let explicit = permissions
            .filter(|perms| perms.default != PermissionAction::Allow || !perms.overrides.is_empty())
            .map(|policy| crate::gateway::execution_engine::TurnToolPolicy {
                policy,
                pregranted: Default::default(),
                skill_pregrant: None,
            });
        let hook_executor = match crate::extension::try_extension_manager() {
            Some(ext) => {
                let snapshot = ext.hook_executor_snapshot().await;
                (snapshot.hook_count() > 0).then(|| Arc::new(snapshot))
            }
            None => None,
        };
        let unattended = !(self.operator_presence)().await;
        let turn_context = crate::tools::turn_context::TurnContext {
            session_key: session.aleph_key.clone(),
            run_id: String::new(),
            channel_id: String::new(),
            conversation_id: String::new(),
            caller_role: Some(caller.role.to_string()),
            channel_tool_permissions: None,
            unattended,
            plan_gate: None,
            side_question: false,
            telecom_authority: None,
        };
        let (registry, allowed) = self.surface();
        if required.is_some_and(|name| !allowed.contains(name)) {
            return None;
        }
        Some(
            crate::gateway::execution_engine::build_request_tool_service(
                registry,
                allowed,
                None,
                Some(turn_context),
                hook_executor,
                session.aleph_key.to_key_string(),
                explicit,
                exec_tier,
                unattended,
                &[],
                false,
                crate::tools::scoped::DeferredTools::empty(),
                self.tool_health.clone(),
            ),
        )
    }

    /// `tools/list`: what this caller may call, with full schemas.
    pub async fn list_tools(
        &self,
        caller: &McpCaller,
        session: &SessionView,
    ) -> Vec<ToolDefinition> {
        self.prepare_discovery(caller, None).await;
        self.list_published_tools(caller, session).await
    }

    async fn list_published_tools(
        &self,
        caller: &McpCaller,
        session: &SessionView,
    ) -> Vec<ToolDefinition> {
        let Some(svc) = self.tool_service(caller, session, None).await else {
            return Vec::new();
        };
        let mut tools: Vec<_> = svc
            .list()
            .await
            .into_iter()
            .map(|d| ToolDefinition {
                name: d.name,
                description: Some(d.description),
                input_schema: Some(d.input_schema),
                annotations: d.metadata.idempotent.then(|| ToolAnnotations {
                    read_only_hint: Some(true),
                    ..ToolAnnotations::default()
                }),
            })
            .collect();
        tools.sort_unstable_by(|left, right| left.name.cmp(&right.name));
        tools
    }

    /// `tools/call`. `Err` only for a name the face does not serve; every
    /// execution outcome — including a gate refusal — is an `isError` result.
    pub async fn call_tool(
        &self,
        caller: &McpCaller,
        session: &SessionView,
        name: &str,
        arguments: Value,
        cancel: CancellationToken,
    ) -> Result<ToolCallResult, UnknownTool> {
        if !self.expose().contains(name) {
            return Err(UnknownTool(name.to_string()));
        }
        tokio::select! {
            biased;
            () = cancel.cancelled() => {}
            () = self.prepare_discovery(caller, Some(name)) => {}
        }
        if !self.expose().contains(name) {
            return Err(UnknownTool(name.to_string()));
        }
        if self.configured_capability_id(name).is_some() {
            let canonical_target_available = self
                .canonical_source()
                .is_some_and(|(registry, _)| registry.entries_snapshot().contains_key(name));
            if !canonical_target_available {
                return Ok(error_to_result(&ToolError::PermissionDenied {
                    name: name.to_string(),
                    reason: "canonical capability source is not mounted and ready".into(),
                }));
            }
        }
        let svc = self
            .tool_service(caller, session, Some(name))
            .await
            .ok_or_else(|| UnknownTool(name.to_string()))?;
        let owner = caller.device_id.as_ref().and(caller.user.clone());
        let journal =
            match crate::tools::execution_journal::ExecutionJournal::start_operation(name, owner)
                .await
            {
                Ok(journal) => {
                    let expose = self.expose.clone();
                    let name = name.to_owned();
                    journal.with_entry_authorization(move || {
                        if expose.borrow().contains(&name) {
                            Ok(())
                        } else {
                            Err(ToolError::NotFound { name: name.clone() })
                        }
                    })
                }
                Err(error) => return Ok(operation_persistence_error(name, error)),
            };
        let outcome = crate::gateway::caller_identity::with_caller_identity(
            Some(caller.role.to_string()),
            caller.user.clone(),
            caller.is_local,
            None,
            crate::tools::execution_journal::ExecutionJournal::scope(
                Some(journal.clone()),
                svc.execute_with_cancel(name, arguments, cancel),
            ),
        )
        .await;
        let outcome = match outcome {
            Ok(outcome) => outcome,
            Err(error) => return Ok(operation_persistence_error(name, error)),
        };
        if let Err(error) = journal.finish_operation(outcome.is_ok()).await {
            return Ok(operation_persistence_error(name, error));
        }
        match outcome {
            Ok(output) => Ok(output_to_result(output)),
            Err(ToolError::NotFound { name }) => Err(UnknownTool(name)),
            Err(err) => Ok(error_to_result(&err)),
        }
    }

    /// Build a passive stream for an already admitted SSE request. Subscribe before
    /// reading the initial view so changes during setup cause a fresh comparison.
    async fn tools_list_changes(
        self: Arc<Self>,
        caller: McpCaller,
        session: SessionView,
        stream: CancellationToken,
    ) -> impl futures::Stream<Item = crate::gateway::protocol::JsonRpcRequest> {
        let plugin_changes = crate::extension::try_extension_manager()
            .map(|manager| manager.subscribe_plugin_tool_revision());
        self.tools_list_changes_with_revision(caller, session, stream, plugin_changes)
            .await
    }

    async fn tools_list_changes_with_revision(
        self: Arc<Self>,
        caller: McpCaller,
        session: SessionView,
        stream: CancellationToken,
        mut plugin_changes: Option<watch::Receiver<u64>>,
    ) -> impl futures::Stream<Item = crate::gateway::protocol::JsonRpcRequest> {
        use crate::gateway::protocol::JsonRpcRequest;
        use tokio::sync::broadcast::error::RecvError;

        let mut expose_changes = self.expose.subscribe();
        let mut publications = self
            .canonical_registry
            .as_ref()
            .map(|registry| registry.subscribe_publications());
        let mut previous = serde_json::json!(self.list_published_tools(&caller, &session).await);
        let stream_guard = stream.clone().drop_guard();
        async_stream::stream! {
            let _stream_guard = stream_guard;
            loop {
                tokio::select! {
                    biased;
                    () = stream.cancelled() => break,
                    change = expose_changes.changed() => {
                        if change.is_err() {
                            break;
                        }
                    }
                    change = async {
                        match &mut publications {
                            Some(publications) => publications.recv().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        // Lag triggers a fresh snapshot, just like a publication.
                        if matches!(change, Err(RecvError::Closed)) {
                            publications = None;
                        }
                    }
                    change = async {
                        match &mut plugin_changes {
                            Some(revisions) => revisions.changed().await,
                            None => std::future::pending().await,
                        }
                    } => {
                        if change.is_err() {
                            plugin_changes = None;
                        }
                    }
                }
                let current = serde_json::json!(self.list_published_tools(&caller, &session).await);
                if current != previous && !stream.is_cancelled() {
                    previous = current;
                    yield JsonRpcRequest::notification("notifications/tools/list_changed", None);
                }
            }
        }
    }
}

pub(crate) fn discovery_allowed(
    name: &str,
    descriptor: Option<&crate::tools::descriptor::ToolCapabilityDescriptor>,
    tier: ExecTier,
    permissions: Option<&ToolPermissionsConfig>,
) -> bool {
    // A cold MCP catalog cannot establish read-only behavior. A published
    // descriptor supplies the same declaration used by scoped dispatch.
    let facts = ToolFacts::from_declared(
        name,
        DeclaredFacts {
            idempotent: descriptor.is_some_and(|descriptor| descriptor.idempotent),
            requires_confirmation: descriptor
                .is_some_and(|descriptor| descriptor.requires_confirmation),
        },
    );
    effective_permission(permissions, Some(tier), facts) != PermissionAction::Deny
}

fn unique_server_for_tool<'a>(name: &str, ids: impl Iterator<Item = &'a str>) -> Option<&'a str> {
    use crate::tools::handlers::mcp::{could_own_tool_key, is_stable_tool_key_of_server};

    let mut matches = ids.filter(|id| could_own_tool_key(id, name));
    let server = matches.next()?;
    (matches.next().is_none() && is_stable_tool_key_of_server(server, name)).then_some(server)
}

fn operation_persistence_error(name: &str, error: crate::session::SessionError) -> ToolCallResult {
    tracing::error!(%error, "MCP tools/call could not persist operation");
    error_to_result(&ToolError::Execution {
        name: name.into(),
        cause: "tool operation could not be persisted".into(),
    })
}

fn output_to_result(output: ToolOutput) -> ToolCallResult {
    let text = match output.value {
        Value::String(s) => s,
        other => serde_json::to_string_pretty(&other).unwrap_or_else(|_| other.to_string()),
    };
    let mut content = vec![ToolResultContent::Text { text }];
    content.extend(
        output
            .metadata
            .images
            .into_iter()
            .map(|img| ToolResultContent::Image {
                data: img.data,
                mime_type: img.mime_type,
            }),
    );
    ToolCallResult {
        content,
        is_error: Some(false),
    }
}

fn error_to_result(err: &ToolError) -> ToolCallResult {
    let mut text = err.to_string();
    if text.contains(UNAVAILABLE_MARKER) {
        text.push(' ');
        text.push_str(MCP_APPROVAL_HINT);
    }
    ToolCallResult {
        content: vec![ToolResultContent::Text { text }],
        is_error: Some(true),
    }
}

// ── process-global handle ────────────────────────────────────────────────

/// `FailsClosed`: without the face, `/mcp` is not mounted (404).
static MCP_FACE: CapabilitySlot<Arc<McpFace>> =
    CapabilitySlot::new("gateway/mcp-face", MissingSemantics::FailsClosed);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn mcp_face_slot() -> &'static dyn SlotStatus {
    &MCP_FACE
}

/// Install the process-wide face. Idempotent (mirrors `spend::install_ledger`).
pub fn install_mcp_face(face: Arc<McpFace>) {
    let _ = MCP_FACE.install(face);
}

/// Record that boot reached the face and had nothing to install
/// (`[mcp_server] enabled = false`, or simulated mode with no tool registry).
pub fn decline_mcp_face(because: &'static str) {
    MCP_FACE.decline(because);
}

/// The installed face, if any.
pub fn try_mcp_face() -> Option<&'static Arc<McpFace>> {
    MCP_FACE.get()
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use crate::error::Result as AlephResult;
    use crate::mcp::protocol::ToolResultContent;
    use crate::sync_primitives::Mutex;
    use crate::tool_metadata::{ToolSource, UnifiedTool};
    use serde_json::json;
    use std::collections::HashMap;

    /// Canned executor — the same shape `handlers/tools_invoke.rs` tests use.
    pub(crate) struct StubRegistry {
        results: Mutex<HashMap<String, AlephResult<Value>>>,
    }

    impl StubRegistry {
        pub(crate) fn with(pairs: Vec<(&str, AlephResult<Value>)>) -> Arc<dyn ToolRegistry> {
            let mut m = HashMap::new();
            for (k, v) in pairs {
                m.insert(k.to_string(), v);
            }
            Arc::new(Self {
                results: Mutex::new(m),
            })
        }
    }

    impl ToolRegistry for StubRegistry {
        fn get_tool(&self, _name: &str) -> Option<&UnifiedTool> {
            None
        }
        fn execute_tool(
            &self,
            tool_name: &str,
            _arguments: Value,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = AlephResult<Value>> + Send + '_>>
        {
            let canned = self
                .results
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .get(tool_name)
                .map(|r| match r {
                    Ok(v) => Ok(v.clone()),
                    Err(e) => Err(crate::error::AlephError::tool(e.to_string())),
                })
                .unwrap_or_else(|| {
                    Err(crate::error::AlephError::tool(format!(
                        "unknown: {tool_name}"
                    )))
                });
            Box::pin(async move { canned })
        }
    }

    pub(crate) fn tool(name: &str) -> UnifiedTool {
        UnifiedTool::new(
            format!("builtin:{name}"),
            name,
            format!("{name} description"),
            ToolSource::Builtin,
        )
        .with_parameters_schema(
            json!({"type": "object", "properties": {"text": {"type": "string"}}}),
        )
    }

    /// A face over four stub tools: `echo` (string), `structured` (json),
    /// `hidden` (registered, usually not exposed), `broken` (fails).
    /// `operator_present` drives the attendance probe.
    pub(crate) fn face_with(expose: &[&str], enabled: bool, operator_present: bool) -> McpFace {
        let cfg = McpFaceConfig {
            enabled,
            expose: expose.iter().map(|s| (*s).to_string()).collect(),
        };
        McpFace::new(
            &cfg,
            StubRegistry::with(vec![
                ("echo", Ok(json!("hello"))),
                ("structured", Ok(json!({"rows": [1, 2]}))),
                ("hidden", Ok(json!("should never be reachable"))),
                ("broken", Err(crate::error::AlephError::tool("boom"))),
            ]),
            vec![
                tool("echo"),
                tool("structured"),
                tool("hidden"),
                tool("broken"),
            ],
            None,
            None,
            Arc::new(move || Box::pin(async move { operator_present })),
        )
    }

    pub(crate) fn face(expose: &[&str], enabled: bool) -> McpFace {
        crate::session::in_process::install_test_session_service();
        face_with(expose, enabled, false)
    }

    pub(crate) fn operator() -> McpCaller {
        McpCaller {
            role: "operator",
            user: Some("u-owner".to_string()),
            is_local: true,
            device_id: None,
        }
    }

    pub(crate) fn session(face: &McpFace) -> SessionView {
        face.sessions().create(
            &operator(),
            McpClient {
                client_name: "test".to_string(),
                client_version: "0".to_string(),
            },
            "2025-03-26",
        )
    }

    pub(crate) fn text_of(result: &ToolCallResult) -> String {
        match &result.content[0] {
            ToolResultContent::Text { text } => text.clone(),
            other => panic!("expected text, got {other:?}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use serde_json::json;

    #[tokio::test]
    async fn list_tools_is_the_exposed_subset_with_full_schemas() {
        let f = face(&["echo", "structured"], true);
        let s = session(&f);
        let mut names: Vec<String> = f
            .list_tools(&operator(), &s)
            .await
            .into_iter()
            .map(|t| t.name)
            .collect();
        names.sort();
        assert_eq!(names, vec!["echo".to_string(), "structured".to_string()]);
        let listed = f.list_tools(&operator(), &s).await;
        let echo = listed.iter().find(|t| t.name == "echo").unwrap();
        assert_eq!(
            echo.input_schema.as_ref().unwrap()["properties"]["text"]["type"],
            "string"
        );
        assert_eq!(echo.description.as_deref(), Some("echo description"));
    }

    #[tokio::test]
    async fn known_tool_names_is_what_the_face_can_serve_not_what_it_exposes() {
        let f = face(&["echo"], true);
        let known = f.known_tool_names();
        assert!(known.contains("hidden"), "known = everything registered");
        assert!(f.expose().contains("echo") && !f.expose().contains("hidden"));
    }

    #[test]
    fn unknown_expose_names_the_configured_strangers_and_nothing_else() {
        // G5 runtime half, on the face: boot (P6.7) and live-apply (P6.9)
        // both read this, so there is one derivation of "unknown".
        let f = face(&["echo", "no_such_tool"], true);
        assert_eq!(f.unknown_expose(), vec!["no_such_tool".to_string()]);
        assert!(face(&["echo"], true).unknown_expose().is_empty());
    }

    #[tokio::test]
    async fn a_string_value_is_returned_verbatim_as_text() {
        let f = face(&["echo"], true);
        let s = session(&f);
        let r = f
            .call_tool(
                &operator(),
                &s,
                "echo",
                json!({"text": "x"}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(text_of(&r), "hello");
        assert_eq!(r.is_error, Some(false));
    }

    #[test]
    fn a_json_value_is_pretty_printed() {
        // HEAD's scoped dispatch (`apply_layer_two`) flattens a structured tool
        // value to a compact JSON *string* before the face sees it, so the
        // integration path always arrives as `Value::String`. The pretty branch
        // is exercised directly: it is what a raw `Value::Object` becomes.
        let out = crate::session::events::ToolOutput {
            value: json!({"rows": [1, 2]}),
            metadata: crate::session::events::ToolOutputMetadata::default(),
        };
        let r = output_to_result(out);
        assert_eq!(
            text_of(&r),
            serde_json::to_string_pretty(&json!({"rows": [1, 2]})).unwrap()
        );
    }

    #[tokio::test]
    async fn a_tool_outside_expose_is_unknown_even_though_it_is_registered() {
        let f = face(&["echo"], true);
        let s = session(&f);
        assert_eq!(
            f.call_tool(
                &operator(),
                &s,
                "hidden",
                json!({}),
                CancellationToken::new()
            )
            .await
            .unwrap_err(),
            UnknownTool("hidden".to_string())
        );
    }

    #[tokio::test]
    async fn a_failing_tool_is_an_is_error_result_not_a_protocol_error() {
        let f = face(&["broken"], true);
        let s = session(&f);
        let r = f
            .call_tool(
                &operator(),
                &s,
                "broken",
                json!({}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(r.is_error, Some(true));
        assert!(text_of(&r).contains("boom"), "{}", text_of(&r));
        assert!(
            !text_of(&r).contains(MCP_APPROVAL_HINT),
            "a plain failure gets no approval hint"
        );
    }

    #[tokio::test]
    async fn an_empty_expose_lists_nothing_and_calls_nothing() {
        let f = face(&[], true);
        let s = session(&f);
        assert!(f.list_tools(&operator(), &s).await.is_empty());
        assert!(f
            .call_tool(&operator(), &s, "echo", json!({}), CancellationToken::new())
            .await
            .is_err());
    }

    #[test]
    fn the_nobody_was_asked_marker_is_how_the_gate_spells_it() {
        // `ConfirmDenial::lead` (tools/scoped/dispatch.rs) prints `({outcome:?})`;
        // the face keys its approval hint on the `Unavailable` arm. Both halves
        // are pinned here so a rewording on either side turns this red.
        assert_eq!(
            format!(
                "({:?})",
                crate::sandbox::exec_approval::gate::ApprovalOutcome::Unavailable
            ),
            UNAVAILABLE_MARKER
        );
        let dispatch = include_str!("../../tools/scoped/dispatch.rs");
        assert!(
            dispatch.contains("({outcome:?})"),
            "ConfirmDenial::lead no longer prints the outcome"
        );
        let shaped = error_to_result(&ToolError::Execution {
            name: "x".to_string(),
            cause: "running `x` was not authorized — nobody was asked (Unavailable). Do not retry."
                .to_string(),
        });
        assert!(text_of(&shaped).ends_with(MCP_APPROVAL_HINT));
    }

    #[test]
    fn cold_discovery_matches_one_qualified_namespace() {
        let plugin_server = crate::extension::mcp_config::plugin_server_id("my-plug", "my.srv");
        assert_eq!(
            unique_server_for_tool(
                "plugin_my-plug_my_srv__search",
                [plugin_server.as_str(), "other"].into_iter()
            ),
            Some(plugin_server.as_str())
        );
        assert_eq!(
            unique_server_for_tool("server__*", ["server"].into_iter()),
            None
        );
        assert_eq!(
            unique_server_for_tool("server__", ["server"].into_iter()),
            None
        );
        assert_eq!(
            unique_server_for_tool("server_search", ["server"].into_iter()),
            None
        );
        assert_eq!(
            unique_server_for_tool("a_b__search", ["a.b", "a:b"].into_iter()),
            None
        );
        assert_eq!(
            unique_server_for_tool("a__b__search", ["a", "a__b"].into_iter()),
            None
        );
        let long_server = "s".repeat(62);
        let saturated = crate::tools::handlers::mcp::qualified_tool_name(&long_server, "search");
        assert_eq!(saturated.len(), 64);
        assert_eq!(
            unique_server_for_tool(&saturated, [long_server.as_str()].into_iter()),
            None
        );

        let project = crate::extension::mcp_config::plugin_server_id("p_fixture", "project");
        let hashed = crate::tools::handlers::mcp::qualified_tool_name(&project, "search");
        assert_eq!(
            unique_server_for_tool(&hashed, [project.as_str()].into_iter()),
            Some(project.as_str())
        );
        assert_eq!(
            unique_server_for_tool(&hashed, [project.as_str(), hashed.as_str()].into_iter()),
            None
        );
    }

    struct CountingCanonicalHandler {
        definition: crate::tools::service::ToolDefinition,
        effects: Arc<crate::sync_primitives::AtomicUsize>,
    }

    #[async_trait::async_trait]
    impl crate::tools::handlers::ToolHandler for CountingCanonicalHandler {
        fn definition(&self) -> crate::tools::service::ToolDefinition {
            self.definition.clone()
        }

        async fn invoke(
            &self,
            _input: Value,
        ) -> Result<crate::tools::service::ToolOutput, crate::tools::service::ToolError> {
            self.effects
                .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            Ok(crate::tools::service::ToolOutput {
                value: json!({"sentinel": "mcp"}),
                metadata: Default::default(),
            })
        }
    }

    pub(super) async fn canonical_mcp_fixture(
        required_conditions: bool,
    ) -> (
        McpFace,
        Arc<crate::capability::projection_host::ProjectionHost>,
        Arc<crate::tools::registry::ToolHandlerRegistry>,
        Arc<crate::sync_primitives::AtomicUsize>,
        tempfile::TempDir,
    ) {
        let root = tempfile::tempdir().unwrap();
        let tree = Arc::new(crate::capability::ownership::OwnershipTree::new());
        let config: crate::Config = if required_conditions {
            toml::from_str(
                "[policies.capability_constraints.\"aleph/tools/mcp_policy_fixture\"]\nrequired_conditions = { provider_ready = true }\n",
            )
            .unwrap()
        } else {
            crate::Config::default()
        };
        let policy =
            crate::capability::production_init::build_capability_policy(&config, tree.clone())
                .unwrap();
        let memory = crate::memory::runtime::MemoryRuntime::new(
            crate::memory::runtime::MemoryRuntimeConfig {
                metadata_path: root.path().join("metadata.db"),
                note_memory_dir: root.path().join("notes"),
                retrieval_tuning: Default::default(),
            },
            tree.clone(),
        );
        memory.start().await.unwrap();
        let registry = Arc::new(crate::tools::registry::ToolHandlerRegistry::new());
        let effects = Arc::new(crate::sync_primitives::AtomicUsize::new(0));
        let definition = crate::tools::service::ToolDefinition {
            name: "mcp_policy_fixture".into(),
            description: "MCP policy fixture".into(),
            input_schema: json!({"type": "object"}),
            source: crate::tools::service::ToolSource::Builtin,
            metadata: Default::default(),
        };
        registry
            .register(
                crate::tools::descriptor::ToolCapabilityDescriptor::from_definition(&definition, 0),
                Arc::new(CountingCanonicalHandler {
                    definition,
                    effects: effects.clone(),
                }),
            )
            .unwrap();
        let host = crate::capability::projection_host::ProjectionHost::mount_with_policy(
            registry.as_ref().clone(),
            tree,
            memory.clone(),
            policy.clone(),
            false,
        );
        assert!(host.wait_until_ready().await);
        let config = McpFaceConfig {
            enabled: true,
            expose: vec!["mcp_policy_fixture".into()],
        };
        crate::session::in_process::install_test_session_service();
        let face = McpFace::new_with_canonical_source(
            &config,
            StubRegistry::with(vec![("mcp_policy_fixture", Ok(json!("legacy adapter")))]),
            vec![tool("mcp_policy_fixture")],
            None,
            None,
            Arc::new(|| Box::pin(async { true })),
            registry.clone(),
            host.clone(),
            policy,
        );
        (face, host, registry, effects, root)
    }

    #[tokio::test]
    async fn canonical_publications_only_notify_when_the_authorized_tools_change() {
        use futures::StreamExt;

        let (face, host, registry, effects, _root) = canonical_mcp_fixture(false).await;
        face.apply_expose(&["mcp_policy_fixture".into(), "project_fixture".into()]);
        let face = Arc::new(face);
        let caller = operator();
        let session = session(&face);
        assert_eq!(face.list_tools(&caller, &session).await.len(), 1);
        let stream = face.sessions().attach_stream(&caller, &session.id).unwrap();
        let (revision, revision_changes) = watch::channel(0);
        // Setup starts with an unseen revision that the initial catalog already reflects.
        revision.send_replace(1);
        let changes = face
            .clone()
            .tools_list_changes_with_revision(
                caller.clone(),
                session.clone(),
                stream,
                Some(revision_changes),
            )
            .await;
        futures::pin_mut!(changes);

        for (name, source) in [
            ("unexposed_fixture", ToolSource::Builtin),
            (
                "project_fixture",
                ToolSource::Extension {
                    plugin_id: "p_fixture".into(),
                },
            ),
        ] {
            let definition = crate::tools::service::ToolDefinition {
                name: name.into(),
                description: "Canonical fixture".into(),
                input_schema: json!({"type": "object"}),
                source,
                metadata: Default::default(),
            };
            registry
                .register(
                    crate::tools::descriptor::ToolCapabilityDescriptor::from_definition(
                        &definition,
                        0,
                    ),
                    Arc::new(CountingCanonicalHandler {
                        definition,
                        effects: effects.clone(),
                    }),
                )
                .unwrap();
        }
        let tools = face.list_tools(&caller, &session).await;
        assert_eq!(
            tools
                .iter()
                .map(|tool| tool.name.as_str())
                .collect::<Vec<_>>(),
            ["mcp_policy_fixture"]
        );
        assert!(face
            .call_tool(
                &caller,
                &session,
                "project_fixture",
                json!({}),
                CancellationToken::new()
            )
            .await
            .is_err());
        assert_eq!(effects.load(crate::sync_primitives::Ordering::SeqCst), 0);
        assert!(
            tokio::time::timeout(Duration::from_millis(30), changes.next())
                .await
                .is_err()
        );

        let handler = registry.unregister("mcp_policy_fixture").unwrap();
        revision.send_replace(2);
        let note = tokio::time::timeout(Duration::from_secs(1), changes.next())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(note.method, "notifications/tools/list_changed");
        assert!(note.id.is_none());
        assert!(
            tokio::time::timeout(Duration::from_millis(30), changes.next())
                .await
                .is_err(),
            "registry and plugin signals for the same catalog must produce one notification"
        );

        drop(revision);
        registry
            .register(
                crate::tools::descriptor::ToolCapabilityDescriptor::from_definition(
                    &handler.definition(),
                    0,
                ),
                handler,
            )
            .unwrap();
        let note = tokio::time::timeout(Duration::from_secs(1), changes.next())
            .await
            .unwrap()
            .expect("registry changes still notify after the plugin publisher closes");
        assert_eq!(note.method, "notifications/tools/list_changed");
        assert!(
            tokio::time::timeout(Duration::from_millis(30), changes.next())
                .await
                .is_err(),
            "closing the plugin publisher must leave the stream open"
        );

        registry.unregister("mcp_policy_fixture").unwrap();
        assert!(face.sessions().remove(&caller, &session.id));
        assert!(tokio::time::timeout(Duration::from_secs(1), changes.next())
            .await
            .unwrap()
            .is_none());
        host.close_and_await().await;
    }

    #[tokio::test]
    async fn real_call_tool_denies_stale_capability_facts_without_effect_and_allows_healthy_source()
    {
        let (face, host, registry, effects, _root) = canonical_mcp_fixture(true).await;
        let session = session(&face);
        let caller = operator();

        let provider = registry.provider();
        provider
            .transition(crate::capability::provider::ProviderState::Stopping)
            .unwrap();
        provider
            .transition(crate::capability::provider::ProviderState::Stopped)
            .unwrap();
        provider
            .transition(crate::capability::provider::ProviderState::Starting)
            .unwrap();
        let denied = face
            .call_tool(
                &caller,
                &session,
                "mcp_policy_fixture",
                json!({}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(denied.is_error, Some(true));
        assert_eq!(effects.load(std::sync::atomic::Ordering::SeqCst), 0);

        registry
            .provider()
            .transition(crate::capability::provider::ProviderState::Ready)
            .unwrap();
        assert!(host.wait_until_ready().await);
        let allowed = face
            .call_tool(
                &caller,
                &session,
                "mcp_policy_fixture",
                json!({}),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert_eq!(allowed.is_error, Some(false));
        assert_eq!(effects.load(std::sync::atomic::Ordering::SeqCst), 1);
    }

    #[test]
    fn the_slot_is_on_the_roster_and_fails_closed() {
        let slot = mcp_face_slot();
        assert_eq!(slot.id(), "gateway/mcp-face");
        assert!(matches!(
            slot.missing(),
            crate::capability::MissingSemantics::FailsClosed
        ));
        assert!(crate::capability::ALL_SLOTS
            .iter()
            .any(|s| s.id() == "gateway/mcp-face"));
    }
}
