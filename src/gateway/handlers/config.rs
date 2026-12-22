//! Configuration Handlers
//!
//! RPC handlers for configuration operations: reload, get, validate, schema.

use crate::providers::model_catalog::discovery_authority;
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::RwLock;
use tracing::{debug, info};

use crate::capability::browser_source::BrowserCapabilitySource;
use crate::capability::tool_adapters::TerminalCapabilitySource;
use crate::config::patcher::{
    parse_panel_ingress, ChannelPatchTarget, ConfigPatcher, PatchRequest,
};
use crate::config::types::policies::{PanelIngress, PanelIngressPolicies, ToolPermissionsConfig};
use crate::config::{generate_config_schema_json, Config, ConfigUiHints};
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::handlers::parse_params;
use crate::gateway::hot_reload::ConfigWatcher;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};

#[cfg(test)]
mod terminal_tests;

/// Routing bindings live in the application config (`[[bindings]]`). The
/// gateway config used to carry a map-shaped copy of them, which both
/// duplicated the fact and broke loading of the canonical array-of-tables
/// shape, so the count now comes from the app config.
fn app_bindings_count() -> usize {
    Config::load()
        .map(|config| config.bindings.len())
        .unwrap_or(0)
}

/// Handle config.reload RPC request
///
/// Forces a configuration reload from file.
/// Returns the new configuration on success.
pub async fn handle_reload(
    request: JsonRpcRequest,
    watcher: Arc<ConfigWatcher>,
) -> JsonRpcResponse {
    debug!("Handling config.reload");

    match watcher.reload().await {
        Ok(new_config) => {
            info!("Configuration reloaded via RPC");
            JsonRpcResponse::success(
                request.id,
                json!({
                    "success": true,
                    "config": {
                        "gateway": {
                            "host": new_config.gateway.host,
                            "port": new_config.gateway.port,
                            "max_connections": new_config.gateway.max_connections,
                        },
                        "agents": new_config.agents.keys().collect::<Vec<_>>(),
                        "bindings_count": app_bindings_count(),
                    },
                    "message": "Configuration reloaded successfully",
                }),
            )
        }
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to reload configuration: {e}"),
        ),
    }
}

/// Handle config.reload with subsystem refresh.
///
/// Reloads both:
/// - Gateway config (aleph.toml) via `ConfigWatcher`
/// - App config (config.toml) via `Config::load()`, then updates shared state
///
/// Reports what subsystems were refreshed (profiles, providers, etc.).
pub async fn handle_reload_with_subsystems(
    request: JsonRpcRequest,
    watcher: Arc<ConfigWatcher>,
    app_config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    reload_with_terminal_source(request, watcher, app_config, event_bus, None).await
}

pub(crate) async fn reload_with_terminal_source(
    request: JsonRpcRequest,
    watcher: Arc<ConfigWatcher>,
    app_config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    terminal_source: Option<Arc<TerminalCapabilitySource>>,
) -> JsonRpcResponse {
    reload_with_sources(
        request,
        watcher,
        app_config,
        event_bus,
        terminal_source,
        None,
        None,
        None,
        None,
        None,
        None,
        None,
    )
    .await
}

pub(crate) async fn reload_with_sources(
    request: JsonRpcRequest,
    watcher: Arc<ConfigWatcher>,
    app_config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    terminal_source: Option<Arc<TerminalCapabilitySource>>,
    browser_source: Option<Arc<BrowserCapabilitySource>>,
    mcp_provider: Option<crate::gateway::mcp_provider::McpProviderRuntime>,
    channels: Option<Arc<crate::gateway::channel_registry::ChannelRegistry>>,
    memory_runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    subagents: Option<Arc<crate::gateway::subagents::SubagentsCapability>>,
    sandbox_owner: Option<Arc<crate::sandbox::provider::SandboxProvider>>,
    patcher: Option<Arc<crate::ConfigPatcher>>,
) -> JsonRpcResponse {
    crate::gateway::channel_registry::confirm_channel_rpc(
        channels.clone(),
        request.id.clone(),
        reload_with_sources_inner(
            request,
            watcher,
            app_config,
            event_bus,
            terminal_source,
            browser_source,
            mcp_provider,
            channels,
            memory_runtime,
            subagents,
            sandbox_owner,
            patcher,
        ),
    )
    .await
}

async fn reload_with_sources_inner(
    request: JsonRpcRequest,
    watcher: Arc<ConfigWatcher>,
    app_config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    terminal_source: Option<Arc<TerminalCapabilitySource>>,
    browser_source: Option<Arc<BrowserCapabilitySource>>,
    mcp_provider: Option<crate::gateway::mcp_provider::McpProviderRuntime>,
    channels: Option<Arc<crate::gateway::channel_registry::ChannelRegistry>>,
    memory_runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    subagents: Option<Arc<crate::gateway::subagents::SubagentsCapability>>,
    sandbox_owner: Option<Arc<crate::sandbox::provider::SandboxProvider>>,
    patcher: Option<Arc<crate::ConfigPatcher>>,
) -> JsonRpcResponse {
    debug!("Handling config.reload with subsystem refresh");

    let mut reloaded = Vec::new();
    let mut failed: Vec<(String, String)> = Vec::new();
    let mut browser_receipt = None;
    let mut webhook_activation_changes = Vec::new();

    // 1. Reload gateway config (aleph.toml)
    let gateway_config = match watcher.reload().await {
        Ok(cfg) => {
            reloaded.push("gateway".to_string());
            Some(cfg)
        }
        Err(e) => {
            failed.push(("gateway".to_string(), e.to_string()));
            None
        }
    };

    // Read the candidate while holding the same write guard as the patcher.
    // Otherwise reload can overwrite a group commit made after the file read.
    let mut config_guard = app_config.write().await;
    let group_runtime = patcher.as_ref().and_then(|patcher| patcher.group_runtime());
    let mtime = patcher.as_ref().and_then(|patcher| patcher.disk_mtime());
    match Config::load() {
        Ok(mut new_app_config) => 'app: {
            let has_profiles = !new_app_config.profiles.is_empty();
            let has_providers = !new_app_config.generation.providers.is_empty();

            let (mut live_applied, terminal, browser, sandbox, mcp) = {
                use crate::capability::group::{assignment, TerminalRefresh};
                use crate::config::live_apply::{
                    apply_live_sections_without_terminal, sandbox_selection_changed,
                    submit_sandbox_live, submit_terminal_live, BROWSER_POLICY_TARGET,
                    MCP_PROVIDER_TARGET,
                };
                use crate::config::GroupMember;
                use crate::gateway::browser_provider::BrowserProviderDesired;

                if let Some(capability) = &subagents {
                    if let Err(error) = capability
                        .preflight_settings(&config_guard.execution, &new_app_config.execution)
                        .await
                    {
                        new_app_config.execution.subagents_provider_revision =
                            config_guard.execution.subagents_provider_revision.clone();
                        new_app_config.execution.subagents_enabled =
                            config_guard.execution.subagents_enabled;
                        failed.push((
                            crate::config::live_apply::SUBAGENTS_TARGET.to_owned(),
                            error.to_string(),
                        ));
                    }
                }
                if let Some(group) = group_runtime {
                    if let Err(error) = group.preflight(&config_guard, &new_app_config) {
                        failed.push(("app_config".into(), error.to_string()));
                        drop(config_guard);
                        break 'app;
                    }
                }
                let desired_mcp = new_app_config.effective_mcp_provider_policy();
                let mut mcp = None;
                if let Some(runtime) = &mcp_provider {
                    if desired_mcp != config_guard.effective_mcp_provider_policy() {
                        match runtime.reserve_policy(desired_mcp).await {
                            Ok(pending) => mcp = Some(pending),
                            Err(error) => {
                                new_app_config.mcp_provider = config_guard.mcp_provider.clone();
                                new_app_config.mcp.enabled = config_guard.mcp.enabled;
                                failed.push((MCP_PROVIDER_TARGET.into(), error.to_string()));
                            }
                        }
                    }
                }
                if let Some(patcher) = &patcher {
                    if mtime.is_some() && mtime != patcher.disk_mtime() {
                        failed.push((
                            "app_config".into(),
                            "Configuration changed while reloading; retry".into(),
                        ));
                        drop(config_guard);
                        break 'app;
                    }
                }
                let browser = browser_source.as_ref().and_then(|source| {
                    let runtime = source.runtime();
                    let desired = BrowserProviderDesired::from_config(&new_app_config);
                    match runtime.preflight(&desired) {
                        Ok(()) => Some(runtime.submit_reconcile(desired)),
                        Err(error) => {
                            new_app_config.policies.browser = config_guard.policies.browser.clone();
                            new_app_config.general.browser = config_guard.general.browser.clone();
                            failed.push((BROWSER_POLICY_TARGET.into(), error.to_string()));
                            None
                        }
                    }
                });
                let sandbox_changed =
                    sandbox_selection_changed(&config_guard.sandbox, &new_app_config.sandbox);
                let grouped_terminal = group_runtime.as_ref().is_some_and(|group| {
                    group.commit(
                        &config_guard,
                        &new_app_config,
                        None,
                        TerminalRefresh::Explicit,
                    );
                    assignment(&config_guard, GroupMember::Terminal).is_some()
                        || assignment(&new_app_config, GroupMember::Terminal).is_some()
                });
                webhook_activation_changes =
                    config_guard.webhook_activation_changes(&new_app_config);
                if let Some(channels) = &channels {
                    channels.record_channel_instance_declarations(&config_guard);
                }
                if let Some(patcher) = &patcher {
                    if let Err(error) = patcher.withdraw_llm(&config_guard, &new_app_config) {
                        failed.push(("providers".into(), error.to_string()));
                    }
                }
                new_app_config
                    .policies
                    .inherit_shell_epochs(&config_guard.policies);
                discovery_authority::replace_config(&mut config_guard, new_app_config);
                // All sources must see committed revocations before readers or
                // the RPC response can observe this configuration. Try every
                // source even if another replacement cannot be published.
                if let Some(patcher) = &patcher {
                    if let Err(error) = patcher.publish_generation(&config_guard) {
                        failed.push(("generation".into(), error.to_string()));
                    }
                    if let Err(error) = patcher.publish_embedding(&config_guard) {
                        failed.push(("memory.embedding".into(), error.to_string()));
                    }
                }
                if let Some(channels) = &channels {
                    channels.record_channel_instance_declarations(&config_guard);
                }
                let mcp = mcp.map(crate::gateway::mcp_provider::PendingProviderPolicy::submit);
                if let Some(patcher) = &patcher {
                    patcher.apply_mcp_server_activation(&config_guard);
                    patcher.accept_mtime(mtime.or_else(|| patcher.disk_mtime()));
                }
                let targets = crate::config::reload_impact::live_targets();
                let terminal = (!grouped_terminal).then(|| {
                    submit_terminal_live(
                        &config_guard.effective_terminal(),
                        Some(&event_bus),
                        terminal_source.as_ref(),
                        true,
                    )
                });
                let sandbox = (sandbox_changed
                    || sandbox_owner
                        .as_ref()
                        .is_some_and(|owner| owner.selection_pending(&config_guard.sandbox)))
                .then(|| submit_sandbox_live(&config_guard.sandbox, sandbox_owner.as_ref()));
                (
                    apply_live_sections_without_terminal(&config_guard, &targets),
                    terminal,
                    browser,
                    sandbox,
                    mcp,
                )
            };
            drop(config_guard);
            if let Some(browser) = browser {
                use crate::config::live_apply::{BROWSER_POLICY_TARGET, BROWSER_SETTINGS_TARGET};
                browser_receipt = browser.wait().await;
                match &browser_receipt {
                    Some(receipt) if receipt.applied => {
                        live_applied.extend([BROWSER_POLICY_TARGET, BROWSER_SETTINGS_TARGET]);
                    }
                    Some(receipt) => failed.push((
                        BROWSER_POLICY_TARGET.into(),
                        receipt.error.as_ref().map_or_else(
                            || "Browser Provider did not confirm the configuration".into(),
                            ToString::to_string,
                        ),
                    )),
                    None => failed.push((
                        BROWSER_POLICY_TARGET.into(),
                        "Browser Provider did not return a configuration receipt".into(),
                    )),
                }
            }
            if let Some(mcp) = mcp {
                use crate::config::live_apply::MCP_PROVIDER_TARGET;
                match mcp.await {
                    Ok(receipt) if receipt.applied && receipt.error.is_none() => {
                        live_applied.push(MCP_PROVIDER_TARGET);
                    }
                    Ok(receipt) => failed.push((
                        MCP_PROVIDER_TARGET.into(),
                        receipt.error.map_or_else(
                            || "MCP supervisor rejected the policy".into(),
                            |error| error.to_string(),
                        ),
                    )),
                    Err(_) => failed.push((
                        MCP_PROVIDER_TARGET.into(),
                        "MCP supervisor receipt was lost".into(),
                    )),
                }
            }
            if let Some(terminal) = terminal {
                match terminal.wait().await {
                    Ok(true) => live_applied.push(crate::config::live_apply::TERMINAL_TARGET),
                    Ok(false) => {}
                    Err(error) => failed.push((
                        crate::config::live_apply::TERMINAL_TARGET.to_string(),
                        error.to_string(),
                    )),
                }
            }
            if let Some(subagents) = &subagents {
                use crate::config::live_apply::SUBAGENTS_TARGET;
                match subagents.sync_provider_config(&app_config).await {
                    Ok(()) => live_applied.push(SUBAGENTS_TARGET),
                    Err(error) => failed.push((SUBAGENTS_TARGET.into(), format!("{error:?}"))),
                }
            }
            if let Some(host) = crate::capability::projection_host::projection_host() {
                let execution = app_config.read().await.execution.clone();
                host.facade()
                    .apply_collaboration(&execution, &mut live_applied)
                    .await;
            }
            let desired = app_config.read().await.policies.computer_use.clone();
            match crate::config::live_apply::reconcile_computer_use(&desired).await {
                Ok(true) => live_applied.push(crate::config::live_apply::COMPUTER_USE_TARGET),
                Ok(false) => failed.push((
                    "policies.computer_use".into(),
                    "canonical provider is unavailable or intent was superseded".into(),
                )),
                Err(error) => failed.push(("policies.computer_use".into(), error)),
            }
            if let Some(apply) = sandbox {
                use crate::config::live_apply::SANDBOX_TARGET;
                match apply.wait().await {
                    Ok(()) => live_applied.push(SANDBOX_TARGET),
                    Err(error) => failed.push((SANDBOX_TARGET.into(), error)),
                }
            }
            if let Some(runtime) = &memory_runtime {
                use crate::config::live_apply::GRAPH_RECOMPUTE_TARGET;
                match runtime.reconcile_graph_recompute().await {
                    Ok(true) => live_applied.push(GRAPH_RECOMPUTE_TARGET),
                    Ok(false) => {}
                    Err(error) => failed.push((GRAPH_RECOMPUTE_TARGET.into(), error.to_string())),
                }
            }
            {
                use crate::config::live_apply::{
                    reconcile_skills_provider, SKILLS_PROVIDER_TARGET,
                };
                let config = app_config.read().await;
                match reconcile_skills_provider(&config).await {
                    Ok(true) => live_applied.push(SKILLS_PROVIDER_TARGET),
                    Ok(false) => {}
                    Err(error) => failed.push((SKILLS_PROVIDER_TARGET.into(), error.to_string())),
                }
            }
            reloaded.push("app_config".to_string());
            reloaded.extend(live_applied.iter().map(|s| format!("live:{s}")));

            if has_profiles {
                reloaded.push("profiles".to_string());
            }
            if has_providers {
                reloaded.push("providers".to_string());
            }
        }
        Err(e) => {
            drop(config_guard);
            failed.push(("app_config".to_string(), e.to_string()));
        }
    }

    if let Some(channels) = channels.filter(|_| reloaded.iter().any(|value| value == "app_config"))
    {
        failed.extend(
            channels
                .stop_disabled_legacy_channels()
                .await
                .into_iter()
                .map(|(id, error)| (format!("channel:{id}"), error)),
        );
        let feishu_failures = channels.refresh_feishu_providers(None).await;
        failed.extend(
            feishu_failures
                .into_iter()
                .map(|(id, error)| (format!("feishu_provider:{id}"), error)),
        );
        let mut webhook_failures = channels
            .reconcile_webhook_activation_changes(webhook_activation_changes)
            .await;
        #[cfg(not(test))]
        webhook_failures.extend(channels.refresh_webhook_providers().await);
        if webhook_failures.is_empty() {
            reloaded.push("live:webhook_provider".into());
        }
        failed.extend(
            webhook_failures
                .into_iter()
                .map(|(id, error)| (format!("webhook_provider:{id}"), error)),
        );
    }

    let ok = failed.is_empty();

    info!(
        reloaded = ?reloaded,
        failed_count = failed.len(),
        "Configuration reloaded with subsystem refresh"
    );

    // Build response with gateway config summary if available
    let config_summary = if let Some(ref gw) = gateway_config {
        json!({
            "agents": gw.agents.keys().collect::<Vec<_>>(),
            "bindings_count": app_config.read().await.bindings.len(),
        })
    } else {
        json!(null)
    };

    JsonRpcResponse::success(
        request.id,
        json!({
            "ok": ok,
            "reloaded": reloaded,
            "failed": failed.iter().map(|(name, err)| json!({
                "subsystem": name,
                "error": err,
            })).collect::<Vec<_>>(),
            "config": config_summary,
            "terminal_provider": terminal_provider_status(terminal_source.as_deref()),
            "browser_provider": browser_receipt.map(|receipt| json!({
                "persisted": receipt.persisted,
                "applied": receipt.applied,
                "snapshot": receipt.snapshot,
            })),
            "skills_provider": crate::skill::provider::current().map(|provider| provider.status()),
            "computer_use_provider": crate::config::live_apply::computer_use_runtime_projection(),
            "sandbox_provider": sandbox_owner.as_ref().map(|owner| owner.status()),
        }),
    )
}

fn terminal_provider_status(
    source: Option<&TerminalCapabilitySource>,
) -> Option<serde_json::Value> {
    let snapshot = source?.native_lifecycle_snapshot()?;
    Some(json!({
        "state": snapshot.state,
        "generation": snapshot.generation,
        "desired_revision": snapshot.desired_revision,
        "active_revision": snapshot.active_revision,
    }))
}

/// Apply the current file's Sandbox selectors after a validated watcher event.
pub async fn reload_sandbox_selection_from_watcher(
    path: &std::path::Path,
    app_config: &RwLock<Config>,
    owner: &Arc<crate::sandbox::provider::SandboxProvider>,
) -> Result<bool, String> {
    use crate::config::live_apply::{sandbox_selection_changed, submit_sandbox_live};
    use crate::sandbox::config::SandboxConfig;

    #[derive(serde::Deserialize)]
    struct WatchedSandbox {
        #[serde(default)]
        sandbox: SandboxConfig,
    }

    let apply = {
        let mut current = app_config.write().await;
        // Re-read under the same lock used by patch and explicit reload. A file
        // event can describe a snapshot older than an authorized patch.
        let contents = std::fs::read_to_string(path).map_err(|error| error.to_string())?;
        let new = toml::from_str::<WatchedSandbox>(&contents)
            .map_err(|error| format!("invalid watched Sandbox configuration: {}", error.message()))?
            .sandbox;
        if !sandbox_selection_changed(&current.sandbox, &new) {
            return Ok(false);
        }
        current.sandbox.enabled = new.enabled;
        current.sandbox.provider_revision = new.provider_revision;
        submit_sandbox_live(&current.sandbox, Some(owner))
    };
    apply.wait().await.map(|()| true)
}

/// Handle config.validate RPC request
///
/// Validates the configuration file without applying changes.
pub async fn handle_validate(
    request: JsonRpcRequest,
    watcher: Arc<ConfigWatcher>,
) -> JsonRpcResponse {
    debug!("Handling config.validate");

    match watcher.validate() {
        Ok(config) => JsonRpcResponse::success(
            request.id,
            json!({
                "valid": true,
                "config_path": watcher.config_path().display().to_string(),
                "summary": {
                    "agents": config.agents.keys().collect::<Vec<_>>(),
                    "bindings_count": app_bindings_count(),
                    "gateway_port": config.gateway.port,
                },
                "message": "Configuration is valid",
            }),
        ),
        Err(e) => JsonRpcResponse::success(
            request.id,
            json!({
                "valid": false,
                "config_path": watcher.config_path().display().to_string(),
                "error": e.to_string(),
                "message": "Configuration validation failed",
            }),
        ),
    }
}

/// Handle config.path RPC request
///
/// Returns the path to the configuration file being watched.
pub async fn handle_path(request: JsonRpcRequest, watcher: Arc<ConfigWatcher>) -> JsonRpcResponse {
    debug!("Handling config.path");

    JsonRpcResponse::success(
        request.id,
        json!({
            "path": watcher.config_path().display().to_string(),
            "exists": watcher.config_path().exists(),
        }),
    )
}

// ============================================================================
// Schema Handler
// ============================================================================

/// Default value for `include_plugins` (true)
const fn default_true() -> bool {
    true
}

/// Request params for config.schema
#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigSchemaRequest {
    /// Whether to include plugin schemas (reserved for future use)
    #[serde(default = "default_true")]
    #[allow(dead_code)] // Deserialized from RPC params; reserved for plugin schema inclusion
    pub include_plugins: bool,
}

/// Response for config.schema
#[derive(Debug, Clone, Serialize)]
pub struct ConfigSchemaResponse {
    /// JSON Schema for the configuration
    pub schema: serde_json::Value,
    /// UI hints for rendering configuration forms
    pub ui_hints: ConfigUiHints,
    /// Schema version (crate version)
    pub version: String,
    /// Timestamp when the schema was generated
    pub generated_at: String,
}

/// Handle config.schema RPC request
///
/// Returns the JSON Schema for the Aleph configuration along with
/// UI hints for rendering configuration forms.
///
/// # Request
///
/// ```json
/// {
///   "jsonrpc": "2.0",
///   "method": "config.schema",
///   "id": 1,
///   "params": {
///     "include_plugins": true  // optional, defaults to true
///   }
/// }
/// ```
///
/// # Response
///
/// ```json
/// {
///   "jsonrpc": "2.0",
///   "id": 1,
///   "result": {
///     "schema": { ... },      // JSON Schema
///     "ui_hints": { ... },    // UI hints for form rendering
///     "version": "0.1.0",
///     "generated_at": "2024-01-15T10:30:00Z"
///   }
/// }
/// ```
pub async fn handle_schema(request: JsonRpcRequest) -> JsonRpcResponse {
    debug!("Handling config.schema");

    // Parse params (optional)
    let _params: ConfigSchemaRequest = request
        .params
        .as_ref()
        .map(|p| serde_json::from_value(p.clone()).unwrap_or_default())
        .unwrap_or_default();

    // Generate schema. (UI hints used to be embedded here; the producer in
    // `src/config/ui_hints/` was wholly a one-way DTO that no client rendered
    // — the CLI discarded the field, the Panel never called `config.schema`.)
    let schema = generate_config_schema_json();

    let response = ConfigSchemaResponse {
        schema,
        ui_hints: crate::config::ConfigUiHints::new(),
        version: env!("ALEPH_VERSION").to_string(),
        generated_at: chrono::Utc::now().to_rfc3339(),
    };

    // Serialize response manually to ensure proper format
    match serde_json::to_value(&response) {
        Ok(value) => JsonRpcResponse::success(request.id, value),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to serialize schema response: {e}"),
        ),
    }
}

// ============================================================================
// Full Config Handler (for ConfigManager SDK)
// ============================================================================

/// Handle config.get RPC method
///
/// Returns full configuration snapshot (Tier 1/2 only).
///
/// # Request
///
/// ```json
/// { "jsonrpc": "2.0", "method": "config.get", "id": 1 }
/// ```
///
/// # Response
///
/// ```json
/// {
///   "jsonrpc": "2.0",
///   "id": 1,
///   "result": {
///     "config": {
///       "ui.theme": "dark",
///       "auth.identity": "owner@local"
///     },
///     "terminal_provider": null
///   }
/// }
/// ```
pub async fn handle_get_full_config(
    req: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<crate::gateway::security::SharedTokenManager>,
    terminal_source: Option<Arc<TerminalCapabilitySource>>,
) -> JsonRpcResponse {
    let section = req
        .params
        .as_ref()
        .and_then(|params| params.get("section"))
        .and_then(Value::as_str);
    if section == Some("channels") {
        let text_ids = req
            .params
            .as_ref()
            .and_then(|params| params.get("snowflake_ids"))
            .and_then(Value::as_str)
            == Some("string");
        let mut channels = config.read().await.channels.clone();
        super::channel::report_channels_secret_presence(
            channels
                .iter_mut()
                .map(|(id, channel)| (id.as_str(), channel)),
            &vault,
        );
        for (id, channel) in &mut channels {
            if text_ids
                && crate::ChannelInstanceConfig::declared_type(id, channel) == Some("discord")
            {
                for name in DISCORD_SNOWFLAKE_FIELDS {
                    if let Some(ids) = channel.get_mut(name).and_then(Value::as_array_mut) {
                        for id in ids {
                            if let Some(number) = id.as_u64() {
                                *id = Value::String(number.to_string());
                            }
                        }
                    }
                }
            }
        }
        return JsonRpcResponse::success(req.id, json!(channels));
    }
    if section == Some("policies.terminal") {
        return JsonRpcResponse::success(req.id, json!(config.read().await.policies.terminal));
    }
    let config_snapshot = config.read().await.clone();

    // Convert Config to JSON
    let mut config_json = match serde_json::to_value(&config_snapshot) {
        Ok(v) => v,
        Err(e) => {
            return JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                format!("Failed to serialize config: {e}"),
            );
        }
    };

    // Report channel secret *presence* (has_<field>) without echoing the stored
    // secret (3def857c6). Runtime channel construction still uses
    // inject_channel_secrets; config.get must never return plaintext to the Panel.
    if let Some(channels) = config_json
        .get_mut("channels")
        .and_then(Value::as_object_mut)
    {
        super::channel::report_channels_secret_presence(
            channels
                .iter_mut()
                .map(|(id, channel)| (id.as_str(), channel)),
            &vault,
        );
    }

    if let Some(section) = section {
        let section_value = config_json
            .get(section)
            .cloned()
            .unwrap_or(serde_json::Value::Object(serde_json::Map::new()));
        JsonRpcResponse::success(req.id, section_value)
    } else {
        JsonRpcResponse::success(
            req.id,
            json!({
                "config": config_json,
                "terminal_provider": terminal_provider_status(terminal_source.as_deref()),
            }),
        )
    }
}

// ============================================================================
// Patch Handler
// ============================================================================

const DISCORD_SNOWFLAKE_FIELDS: [&str; 2] = ["allowed_guilds", "allowed_channels"];

/// The exact channel write form used by v1, also checked by the RPC handler.
pub(crate) fn exact_channel_patch_id(params: &Value) -> Option<&str> {
    let id = params.get("channel_id")?.as_str()?;
    let patch = params.get("patch")?.as_object()?;
    if id.trim().is_empty() || params.get("path")?.as_str()? != "channels" || patch.is_empty() {
        return None;
    }
    patch
        .keys()
        .all(|key| key != "type" && key != "enabled" && !key.starts_with("has_"))
        .then_some(id)
}

fn normalize_discord_snowflakes(patch: &mut Value) -> std::result::Result<(), String> {
    for name in DISCORD_SNOWFLAKE_FIELDS {
        let Some(value) = patch.get_mut(name).filter(|value| !value.is_null()) else {
            continue;
        };
        let invalid = || format!("{name} must contain decimal IDs in the TOML integer range");
        let ids = value.as_array_mut().ok_or_else(invalid)?;
        for value in ids {
            let number = match value {
                Value::String(text) if text.bytes().all(|byte| byte.is_ascii_digit()) => {
                    text.parse::<i64>().ok()
                }
                Value::Number(number) => number
                    .as_i64()
                    .filter(|id| (0..=9_007_199_254_740_991).contains(id)),
                _ => None,
            }
            .ok_or_else(invalid)?;
            *value = json!(number);
        }
    }
    Ok(())
}

/// Handle config.patch RPC method
///
/// Delegates to `ConfigPatcher` for the full pipeline: schema validation,
/// conflict detection, backup, and atomic save. Channel secrets are lifted out
/// of the patch and stored in the vault only AFTER the patch has been applied
/// (LLM provider keys go through `vault_store`, never the patch body), so a
/// dry run or a rejected patch never rotates a live credential. When
/// `health_check` is set on a `providers.*` patch, the affected provider is
/// probed for reachability and the verdict returned in `result.health_check`.
///
/// # Request
///
/// ```json
/// {
///   "jsonrpc": "2.0",
///   "method": "config.patch",
///   "id": 1,
///   "params": {
///     "path": "providers.openai",
///     "patch": { "model": "gpt-4o", "temperature": 0.8 },
///     "dry_run": false,
///     "health_check": true
///   }
/// }
/// ```
///
/// # Response
///
/// ```json
/// {
///   "jsonrpc": "2.0",
///   "id": 1,
///   "result": {
///     "status": "ok",
///     "applied_sections": ["providers"],
///     "diff": [...],
///     "health_check": "passed",
///     "warnings": [],
///     "reload_impact": { "kind": "restart", "hint": "…" }
///   }
/// }
/// ```
pub async fn handle_patch_config(
    req: JsonRpcRequest,
    patcher: Arc<ConfigPatcher>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<crate::gateway::security::SharedTokenManager>,
) -> JsonRpcResponse {
    debug!("Handling config.patch");

    // Parse params into PatchRequest
    let patch_request: PatchRequest = match parse_params(&req) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Validate non-empty patch
    if patch_request.patch == serde_json::Value::Null
        || patch_request.patch == serde_json::Value::Object(Default::default())
    {
        return JsonRpcResponse::error(req.id, INVALID_PARAMS, "Patch cannot be empty".to_string());
    }

    let path = &patch_request.path;
    let dry_run = patch_request.dry_run;
    let registry = (!dry_run && (path == "channels" || path.starts_with("channels.")))
        .then(|| {
            patcher
                .settings_channels()
                .or_else(crate::gateway::event_emitter::origin_fanout::channel_registry)
        })
        .flatten();
    crate::gateway::channel_registry::confirm_channel_rpc(
        registry.clone(),
        req.id.clone(),
        apply_patch_config(req, patcher, event_bus, vault, patch_request, registry),
    )
    .await
}

async fn apply_patch_config(
    req: JsonRpcRequest,
    patcher: Arc<ConfigPatcher>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<crate::gateway::security::SharedTokenManager>,
    mut patch_request: PatchRequest,
    registry: Option<Arc<crate::gateway::channel_registry::ChannelRegistry>>,
) -> JsonRpcResponse {
    let path = patch_request.path.clone();
    let exact = req
        .params
        .as_ref()
        .filter(|params| params.get("channel_id").is_some());
    let exact_channel = if let Some(params) = exact {
        let Some(id) = exact_channel_patch_id(params) else {
            return JsonRpcResponse::error(req.id, INVALID_PARAMS, "Invalid exact channel patch");
        };
        let channel_type = {
            let config = patcher.config_for_settings().await;
            config
                .channels
                .get(id)
                .and_then(|value| crate::ChannelInstanceConfig::declared_type(id, value))
                .map(str::to_owned)
        };
        let Some(channel_type) = channel_type else {
            return JsonRpcResponse::error(req.id, INVALID_PARAMS, "Channel instance not found");
        };
        if channel_type == "discord" {
            if let Err(error) = normalize_discord_snowflakes(&mut patch_request.patch) {
                return JsonRpcResponse::error(req.id, INVALID_PARAMS, error);
            }
        }
        if let Some(fields) = patch_request.patch.as_object_mut() {
            for key in super::channel::CHANNEL_SECRET_FIELDS {
                match fields.get(*key) {
                    Some(Value::String(value)) if value.is_empty() => {
                        fields.remove(*key);
                    }
                    Some(Value::String(_)) | None => {}
                    Some(_) => {
                        return JsonRpcResponse::error(
                            req.id,
                            INVALID_PARAMS,
                            "Channel credentials must be strings",
                        )
                    }
                }
            }
        }
        Some((id, channel_type))
    } else {
        None
    };
    let target = exact_channel
        .as_ref()
        .map(|(id, channel_type)| ChannelPatchTarget { id, channel_type });
    let legacy_target = path.strip_prefix("channels.");

    // A channel secret is the one part of a config patch that must not become
    // live before the patch it belongs to is known to be good. Persisting it
    // first meant a DRY RUN rotated the live credential (the run changed no
    // config, yet the secret it carried was already stored), and a patch the
    // validator REJECTED left the new credential live over a config that
    // never changed — a rotation the operator did not get, on a credential
    // they thought they were only previewing.
    //
    // So the secret is extracted here (held in memory, never written) and
    // stored only after the patch has been applied.
    let mut pending_secrets: Vec<super::channel::ChannelSecret> = Vec::new();
    if let Some(channel_id) = target.map(|target| target.id).or(legacy_target) {
        if patch_request.patch.is_object() {
            pending_secrets =
                super::channel::extract_channel_secrets(channel_id, &mut patch_request.patch);
            if !pending_secrets.is_empty() {
                tracing::info!(
                    channel = %channel_id,
                    count = pending_secrets.len(),
                    "Held channel secrets out of the config patch until it is applied"
                );
            }
        }
    }

    // Delegate to ConfigPatcher (full pipeline: validate, backup, save)
    let secrets = (!pending_secrets.is_empty()).then_some((&*vault, pending_secrets.as_slice()));
    let result = patcher
        .apply_with_channel_secrets(patch_request, secrets, target)
        .await;
    let result = match result {
        Ok(r) => r,
        Err(e) => {
            return JsonRpcResponse::error(
                req.id,
                INVALID_PARAMS,
                format!("Config patch failed: {e}"),
            );
        }
    };

    let (feishu_failures, channel_failures) = if let Some(registry) = registry {
        let target = target
            .map(|target| target.id)
            .or_else(|| legacy_target.and_then(|path| path.split('.').next()));
        let mut channel_failures = registry.stop_disabled_legacy_channels().await;
        channel_failures.extend(
            registry
                .reconcile_webhook_activation_changes(result.webhook_activation_changes.clone())
                .await,
        );
        (
            registry.refresh_feishu_providers(target).await,
            channel_failures,
        )
    } else {
        (Vec::new(), Vec::new())
    };

    // Broadcast ConfigChanged event — but only when something actually changed.
    // The patcher now treats a value-identical patch as a no-op (empty diff,
    // nothing persisted); broadcasting ConfigChanged for it would make every
    // connected Panel needlessly refetch config. Skip the event on a no-op.
    if !result.diff.is_empty() {
        if let Err(e) = broadcast_config_changed(&event_bus, &path, &result.applied_sections) {
            return JsonRpcResponse::error(
                req.id,
                INTERNAL_ERROR,
                format!("Failed to broadcast event: {e}"),
            );
        }
    }

    info!(
        sections = ?result.applied_sections,
        "Config patched via RPC"
    );

    // config.patch is a highest-privilege mutation (it can rewrite auth,
    // provider keys routing, and channel wiring). The audit entry records
    // the patched path and applied sections — never the patch body, which
    // may embed secret-adjacent values.
    if !result.diff.is_empty() {
        if let Some(log) = crate::security::audit::global() {
            log.log(crate::security::audit::AuditEntry::authority_change(
                crate::gateway::caller_identity::current_caller_user(),
                format!(
                    "config.patch: path '{path}' applied sections {:?}",
                    result.applied_sections
                ),
            ))
            .await;
        }
    }

    match serde_json::to_value(&result) {
        Ok(mut v) => {
            if !feishu_failures.is_empty() {
                v["feishu_reconcile_failures"] = json!(feishu_failures
                    .iter()
                    .map(|(id, error)| (id.as_str(), error))
                    .collect::<Vec<_>>());
            }
            if !channel_failures.is_empty() {
                v["channel_reconcile_failures"] = json!(channel_failures);
            }
            // Attach the reload impact so Panel users get the same
            // "takes effect live / needs restart" signal the `self_config`
            // tool gives the agent. Reapplying a pending terminal intent can
            // land live while leaving the config file untouched.
            //
            // Verified against what `ConfigPatcher::apply` actually hot-applied
            // (`result.live_applied`), not inferred from the section name. This
            // handler used to attach a bare `Live` for `route` / `execution`
            // while performing no hot-apply at all — the claim was true only on
            // the `self_config` tool path, which had the pokes inlined. Both
            // halves now come from the same place.
            if !result.diff.is_empty() || !result.live_applied.is_empty() {
                let impact = crate::config::classify_verified(&path, &result.live_applied);
                if let Some(obj) = v.as_object_mut() {
                    obj.insert(
                        "reload_impact".to_string(),
                        impact.wire(impact.user_hint_zh()),
                    );
                }
            }
            if let Some(obj) = v.as_object_mut() {
                obj.insert(
                    "computer_use_provider".into(),
                    crate::config::live_apply::computer_use_runtime_projection(),
                );
            }
            JsonRpcResponse::success(req.id, v)
        }
        Err(_) => JsonRpcResponse::success(req.id, json!({"status": "ok"})),
    }
}

/// Build and publish the `ConfigChanged` event emitted after a config write.
///
/// Shared by the RPC `config.patch` handler above and the `self_config`
/// tool's broadcast hook (wired in `start::register_agent_handlers`) so
/// Panels receive the identical notification regardless of which surface
/// drove the change. `section` is set only when exactly one top-level
/// section was touched; a multi-section (or whole-config) change sends
/// `None` so Panels do a full refetch.
pub fn broadcast_config_changed(
    event_bus: &GatewayEventBus,
    path: &str,
    applied_sections: &[String],
) -> Result<(), serde_json::Error> {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let section = if applied_sections.len() == 1 {
        Some(applied_sections[0].clone())
    } else {
        None
    };

    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section,
        value: json!({ "path": path }),
        timestamp,
    });

    event_bus.publish_gateway_event(&event).map(|_| ())
}

// ============================================================================
// Tool Permissions Handlers
// ============================================================================

/// This settings RPC has no session. Only include an unambiguous, accessible
/// default agent from the same configuration snapshot as the ingress rules.
fn panel_ingress_value(cfg: &Config) -> Value {
    let mut defaults = cfg.agents.list.iter().filter(|agent| agent.default);
    let agent = defaults.next().filter(|agent| {
        defaults.next().is_none()
            && crate::gateway::caller_identity::caller_may_act_as_agent(
                agent.allowed_users.as_deref(),
            )
    });
    let global = &cfg.policies.tool_permissions;
    let base = match agent.and_then(|agent| agent.tool_permissions.as_ref()) {
        Some(policy) => ToolPermissionsConfig::merge(global, policy),
        None => global.clone(),
    };
    let ingress = &cfg.policies.panel_ingress;
    let project = |origin| {
        let configured = ingress.get(origin);
        json!({
            "configured": configured,
            "effective": ingress.merge_into(base.clone(), origin),
            "source": if configured.is_some() { "configured" } else { "inherited" },
            "agent_id": agent.map(|agent| agent.id.as_str()),
        })
    };
    json!({
        "desktop_ipc": project(PanelIngress::DesktopIpc),
        "gateway_panel": project(PanelIngress::GatewayPanel),
    })
}

/// One shape for both `config.get_tool_permissions` and the result of
/// `config.update_tool_permissions`, so a UI renders the same state either way.
///
/// # Why four dials share a response named after permissions
///
/// Because a composer needs the whole vocabulary in one breath, and every extra
/// method here is a second decoder that can drift from the first. The tier is
/// the only one of the four that is a permission; `mode`, `think_levels` and
/// `memory` joined it because they are rendered by the same pill row, fetched
/// at the same moment, and decoded by the same Panel type
/// (`api::tool_permissions::ToolPermissionsResponse`). Core ships **ids only**
/// for all of them — the copy is the surface's, per locale (R4/R6).
///
/// Note the asymmetry in what a dial reports about its global position:
/// `exec_tier`, `mode` and `memory` each have one, so they name it; the
/// thinking ladder does not (`turn_thinking` resolves request > session >
/// **no directive**), so it ships the rungs and nothing else. A client that
/// invents a global for it would be labelling a setting that does not exist.
fn exec_permissions_value(cfg: &Config) -> Result<Value, serde_json::Error> {
    Ok(json!({
        "exec_tier": cfg.policies.exec_tier.id(),
        "tiers": serde_json::to_value(crate::config::types::policies::builtin_tiers())?,
        // The tiers a single CONVERSATION may sit at — the install list plus
        // `plan`, which is a posture that ends when a human approves a plan and
        // therefore has no meaning as a machine-wide default (an install at
        // `plan` would have nothing to hand back to). Shipped as its own key
        // rather than by widening `tiers`, so the composer's pill and Settings →
        // Policies each read the list that answers THEIR question and neither
        // has to filter the other's.
        "session_tiers": serde_json::to_value(crate::config::types::policies::session_tiers())?,
        // The session-mode dial rides the same surface: the composer's mode
        // pill and the tier pill share one fetch + one decoder (Panel
        // ToolPermissionsApi). Core ships ids only; copy is the surface's.
        "mode": cfg.policies.mode.id(),
        "modes": serde_json::to_value(crate::config::types::policies::builtin_modes())?,
        // Reasoning depth — rungs only, no global (see the doc above).
        "think_levels": serde_json::to_value(crate::agents::thinking::builtin_think_levels())?,
        // Memory injection. The global here is `[memory] enabled`, reported as
        // the dial's own id so a "follow global" row can name what it follows
        // instead of rendering a bare boolean the user never typed.
        "memory": if cfg.effective_memory_enabled() {
            crate::memory::session_memory_mode::MemoryMode::On.id()
        } else {
            crate::memory::session_memory_mode::MemoryMode::Off.id()
        },
        "memory_modes": serde_json::to_value(
            crate::memory::session_memory_mode::builtin_memory_modes(),
        )?,
        "default": serde_json::to_value(cfg.policies.tool_permissions.default)?,
        "overrides": serde_json::to_value(&cfg.policies.tool_permissions.overrides)?,
        "panel_ingress": panel_ingress_value(cfg),
    }))
}

/// Keep the session dials and their selectable IDs. Global tool permissions
/// and per-ingress rules, including their effective values, stay private.
///
/// This is the shape a member receives. `config.` is otherwise an admin family,
/// and this one read is carved out of it (`method_admin::MEMBER_CARVE_OUTS`)
/// because a member ALREADY sets these dials for their own session, through
/// `sessions.patch` and `chat.send`'s per-request `exec_tier` / `mode` /
/// `thinking` / `memory`. The enumeration is what makes those writes usable;
/// the advanced axes are what Settings → Policies edits, and editing stays
/// gated (`update_tool_permissions` is not carved out).
///
/// Built by REMOVAL from [`exec_permissions_value`], with the withheld keys
/// named once — in `aleph_protocol::tool_permissions::OPERATOR_ONLY_KEYS`, the
/// crate both halves of this wire contract depend on, so the removal and the
/// guards that check the other half cannot drift apart. The consequence is
/// worth stating plainly, because an earlier version of this comment claimed
/// the opposite:
/// **a field added to the full surface joins the member response by default.**
/// That is the right default for this response — everything in it but the
/// withheld keys is dial vocabulary a member needs in order to use writes they
/// are already allowed to make — but it does mean a genuinely operator-only field
/// added here has to be named in `OPERATOR_ONLY_KEYS` in the same change.
/// `the_emitted_key_sets_are_exactly_the_declared_wire_contract` is what asks:
/// an unclassified new field reaches BOTH role shapes and fails that equality
/// by name on each. `a_member_does_not_receive_the_server_global_policy_axes`
/// cannot ask it — it iterates `OPERATOR_ONLY_KEYS` and asserts absence from a
/// value built by removing exactly those keys, so what it still pins is the
/// role dispatch: that a `member` caller reaches the narrowed value at all.
///
/// The other half lives in a different crate: `aleph-panel`'s
/// `api::tool_permissions::ToolPermissionsResponse` is the sole decoder of this
/// response, and a field withheld here is a field that must be optional there.
/// It was not, and the result is the shape this repo's own criteria warn about
/// — the two halves of a wire contract in two crates, with tests on each side
/// that pass because neither one crosses. `default` had no `#[serde(default)]`
/// while every neighbour did, so a member's Panel failed the whole decode and
/// lost both dials it was carved out of the admin family to give them.
/// `every_key_withheld_from_a_member_is_optional_in_the_panel_decoder` is the
/// crossing test.
fn member_visible_permissions_value(cfg: &Config) -> Result<Value, serde_json::Error> {
    let mut value = exec_permissions_value(cfg)?;
    if let Some(obj) = value.as_object_mut() {
        for key in aleph_protocol::tool_permissions::OPERATOR_ONLY_KEYS {
            obj.remove(*key);
        }
    }
    Ok(value)
}

/// Handle `config.get_tool_permissions` RPC request
///
/// Returns the execution tier, the built-in tier presets, and — for a caller
/// who may see them — the global per-tool overrides from `config.policies`.
/// A member gets `member_visible_permissions_value` instead; see that
/// function and the carve-out comment in `method_admin` for why this method is
/// readable by a member at all.
pub async fn handle_get_tool_permissions(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
) -> JsonRpcResponse {
    debug!("Handling config.get_tool_permissions");

    let cfg = config.read().await;
    // Role, not ownership: a second operator principal carries a `CALLER_USER`
    // of their own and must still receive the full surface their settings pages
    // edit. `caller_is_member` is the same predicate the admin gate enforces.
    let serialized = if crate::gateway::caller_identity::caller_is_member() {
        member_visible_permissions_value(&cfg)
    } else {
        exec_permissions_value(&cfg)
    };
    match serialized {
        Ok(v) => JsonRpcResponse::success(request.id, v),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to serialize tool permissions: {e}"),
        ),
    }
}

/// Parameters for `config.update_tool_permissions`
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateToolPermissionsParams {
    #[serde(default, rename = "idempotency_key")]
    _idempotency_key: Option<String>,

    #[serde(default)]
    panel_ingress: serde_json::Map<String, Value>,

    /// Execution tier id (`ask` / `auto` / `full`) — optional partial update.
    #[serde(default)]
    pub exec_tier: Option<String>,

    /// Optional global choice: Auto or an installed mode.
    #[serde(default)]
    pub mode: Option<String>,

    /// Default permission level (optional partial update)
    #[serde(default)]
    pub default: Option<crate::extension::PermissionAction>,

    /// Per-tool overrides (optional partial update)
    #[serde(default)]
    pub overrides: Option<std::collections::HashMap<String, crate::extension::PermissionAction>>,
}

fn apply_panel_ingress_patch(
    current: &mut PanelIngressPolicies,
    patch: serde_json::Map<String, Value>,
) -> crate::error::Result<()> {
    let patch = Value::Object(patch);
    let parsed = parse_panel_ingress(&patch)?;
    // A missing key preserves the entry. A present null clears it.
    if patch.get("desktop_ipc").is_some() {
        current.desktop_ipc = parsed.desktop_ipc;
    }
    if patch.get("gateway_panel").is_some() {
        current.gateway_panel = parsed.gateway_panel;
    }
    Ok(())
}

/// Handle `config.update_tool_permissions` RPC request
///
/// Partial update of the execution tier, mode, global and per-ingress permissions.
/// Only provided fields are updated; omitted fields remain unchanged.
pub async fn handle_update_tool_permissions(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    debug!("Handling config.update_tool_permissions");

    let params: UpdateToolPermissionsParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let tier = match params.exec_tier.as_deref() {
        // `from_id` parses `plan` — it is a real tier, just not an INSTALL
        // one. Validating against `builtin_tiers()` rather than against
        // `from_id` alone is what keeps the two lists honest: a machine-wide
        // `plan` would put every conversation in a planning mode that, on
        // approval, hands back to… planning. Rejected here rather than
        // normalized, because silently storing a different value than the
        // caller sent is how a setting comes to "sometimes work".
        Some(id) => match crate::config::types::policies::ExecTier::from_id(id).filter(|_| {
            crate::config::types::policies::builtin_tiers()
                .iter()
                .any(|p| p.id == id)
        }) {
            Some(t) => Some(t),
            None => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!(
                        "Unknown exec_tier '{id}' (expected ask / auto / full). \
                         `plan` is a per-conversation posture, not an install default — \
                         set it on a session with sessions.patch or chat.send."
                    ),
                );
            }
        },
        None => None,
    };

    let mode = match params
        .mode
        .as_deref()
        .map(crate::config::ModeChoice::parse_available)
        .transpose()
    {
        Ok(mode) => mode,
        Err(error) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, error),
    };

    let updated = {
        let mut cfg = config.write().await;

        // The live config IS the execution policy — the engine reads it per
        // turn. Mutating it in place and saving afterwards meant a failed
        // save left the NEW policy live while the caller was told the write
        // failed: a policy change nobody asked for, nobody was told about,
        // and nothing on disk to explain it.
        //
        // So the change is built on a candidate, the candidate is persisted,
        // and only a successful write swaps it into the live config. The
        // write lock is held across all three, so no concurrent writer can
        // slip a change in between the clone and the swap.
        let mut candidate = cfg.clone();

        if let Some(tier) = tier {
            candidate.policies.exec_tier = tier;
        }
        if let Some(mode) = mode {
            candidate.policies.mode = mode;
        }
        if let Some(default) = params.default {
            candidate.policies.tool_permissions.default = default;
        }
        if let Some(overrides) = params.overrides {
            candidate.policies.tool_permissions.overrides = overrides;
        }

        let update_ingress = !params.panel_ingress.is_empty();
        if update_ingress {
            if let Err(error) = apply_panel_ingress_patch(
                &mut candidate.policies.panel_ingress,
                params.panel_ingress,
            )
            .and_then(|()| candidate.validate())
            {
                return JsonRpcResponse::error(request.id, INVALID_PARAMS, error.to_string());
            }
        }

        // Persist first: a failed write must not reach the live config.
        if let Err(e) = candidate.save_incremental(&["policies"]) {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save configuration: {e}"),
            );
        }

        // On disk and live now agree.
        candidate.policies.inherit_shell_epochs(&cfg.policies);
        *cfg = candidate;
        if update_ingress {
            use crate::config::live_apply::{
                apply_live_sections_without_terminal, PANEL_INGRESS_TARGET,
            };
            let applied = apply_live_sections_without_terminal(&cfg, &[PANEL_INGRESS_TARGET]);
            if !applied.contains(&PANEL_INGRESS_TARGET) {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "Panel permissions saved but live application could not be verified"
                        .to_string(),
                );
            }
        }

        info!(
            exec_tier = cfg.policies.exec_tier.id(),
            "Global execution permissions updated successfully"
        );
        match exec_permissions_value(&cfg) {
            Ok(v) => v,
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("Failed to serialize tool permissions: {e}"),
                );
            }
        }
    };

    // Broadcast configuration change event. The execution engine reads the
    // shared config live per turn, so the new tier already applies to the next
    // tool call — this event only tells other surfaces to refresh.
    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("policies.tool_permissions".to_string()),
        value: json!({"updated": true}),
        timestamp: chrono::Utc::now().timestamp_millis(),
    });
    let _ = event_bus.publish_gateway_event(&event);

    JsonRpcResponse::success(request.id, updated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::hot_reload::ConfigWatcherConfig;
    use std::io::Write;
    use std::time::Duration;
    use tempfile::NamedTempFile;

    #[tokio::test]
    async fn sandbox_watcher_applies_only_the_current_file_selectors() {
        use crate::capability::provider::ProviderState;
        use crate::sandbox::provider::SandboxProvider;

        let config = Config::default();
        let boot_timeout = config.sandbox.default_timeout_seconds;
        let owner = SandboxProvider::new(config.sandbox.clone());
        let config = RwLock::new(config);
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("config.toml");
        std::fs::write(
            &path,
            format!(
                "[sandbox]\nenabled = false\nprovider_revision = 'candidate'\ndefault_timeout_seconds = {}\n",
                boot_timeout + 1
            ),
        ).unwrap();

        assert!(
            reload_sandbox_selection_from_watcher(&path, &config, &owner)
                .await
                .unwrap()
        );
        assert_eq!(owner.status().state, ProviderState::Disabled);
        let shared = config.read().await;
        assert!(!shared.sandbox.enabled);
        assert_eq!(
            shared.sandbox.provider_revision.as_deref(),
            Some("candidate")
        );
        assert_eq!(shared.sandbox.default_timeout_seconds, boot_timeout);
        drop(shared);

        assert!(
            !reload_sandbox_selection_from_watcher(&path, &config, &owner)
                .await
                .unwrap()
        );
        owner.close().await.unwrap();
    }

    /// The two tier catalogues answer two different questions, and the pill
    /// that reads the wrong one either loses `plan` or offers an install
    /// setting that cannot be honoured. Every id in both must parse.
    #[test]
    fn the_response_carries_both_the_install_and_the_session_tier_lists() {
        let cfg = Config::default();
        let value = exec_permissions_value(&cfg).expect("serializes");
        let ids = |key: &str| -> Vec<String> {
            value[key]
                .as_array()
                .unwrap_or_else(|| panic!("`{key}` is an array"))
                .iter()
                .map(|p| p["id"].as_str().expect("id is a string").to_string())
                .collect()
        };
        let install = ids("tiers");
        let session = ids("session_tiers");

        assert!(
            !install.contains(&"plan".to_string()),
            "an install cannot sit at `plan` — it would have nothing to hand back to"
        );
        assert_eq!(session.first().map(String::as_str), Some("plan"));
        assert_eq!(&session[1..], install.as_slice());
        for id in install.iter().chain(session.iter()) {
            assert!(
                crate::config::types::policies::ExecTier::from_id(id).is_some(),
                "`{id}` is shipped to a client but does not parse back"
            );
        }
    }

    /// The positive twin of
    /// `every_key_withheld_from_a_member_is_optional_in_the_panel_decoder`, and
    /// the thing "gap 0" actually turned out to need.
    ///
    /// The member shape is defined by REMOVAL, so a new field arrives
    /// member-visible and somebody has to rule on it. What keeps the four
    /// fields a member's composer pills exist to read on the member side is the
    /// four literals in the loop below — not the withheld list staying short,
    /// and not the shared contract either. A genuine MOVE between
    /// `MEMBER_VISIBLE_KEYS` and `OPERATOR_ONLY_KEYS` is a coherent contract
    /// edit that `the_emitted_key_sets_are_exactly_the_declared_wire_contract`
    /// cannot see — both halves move together, which is the whole point of
    /// naming the withheld keys once — so what catches a reclassification of
    /// `"tiers"` or `"modes"` specifically is this loop, plus the hard-coded
    /// `value["tiers"]` / `value["modes"]` unwraps in
    /// `a_member_receives_both_dials_and_their_selectable_ids`, which panic.
    ///
    /// What the shared contract buys instead is the UNCLASSIFIED case: a field
    /// added to `exec_permissions_value` and named in neither list reaches BOTH
    /// role responses and fails that equality by name (the member half asserts
    /// first, so that is the half the failure reports).
    /// Adding a key to `OPERATOR_ONLY_KEYS` without taking it out of
    /// `MEMBER_VISIBLE_KEYS` fails `the_two_key_sets_are_disjoint` in the
    /// protocol crate as well as that equality.
    ///
    /// The exact symptom the carve-out was made to fix was a tier popover with
    /// one blank option and a mode pill that hides itself on an empty `modes`.
    #[test]
    fn a_member_still_receives_both_dials_and_both_catalogues() {
        let cfg = Config::default();
        let value = member_visible_permissions_value(&cfg).expect("member view serializes");
        let obj = value.as_object().expect("an object");

        for key in ["exec_tier", "tiers", "mode", "modes"] {
            assert!(
                obj.contains_key(key),
                "`{key}` must survive the member narrowing — the pills READ these \
                 and WRITE through sessions.patch / chat.send, so withholding the \
                 enumeration locks a menu the server would still honour"
            );
        }
        assert!(
            !obj["tiers"]
                .as_array()
                .expect("tiers is an array")
                .is_empty(),
            "an empty catalogue is indistinguishable from a product with one tier"
        );
        assert!(
            !obj["modes"]
                .as_array()
                .expect("modes is an array")
                .is_empty(),
            "the mode pill hides itself on an empty list — it would simply vanish"
        );
    }

    async fn create_test_watcher() -> (Arc<ConfigWatcher>, NamedTempFile) {
        let mut temp_file = NamedTempFile::new().unwrap();
        writeln!(
            temp_file,
            r#"
[gateway]
port = 18790

[agents.main]
model = "claude-sonnet-4-5"

[agents.work]
model = "claude-opus-4-5"

[bindings]
"cli:*" = "work"
"#
        )
        .unwrap();

        let config = ConfigWatcherConfig {
            config_path: temp_file.path().to_path_buf(),
            debounce_duration: Duration::from_millis(100),
            channel_capacity: 8,
        };

        let watcher = Arc::new(ConfigWatcher::new(config).unwrap());
        (watcher, temp_file)
    }

    #[tokio::test]
    async fn test_handle_validate() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let (watcher, _temp_file) = create_test_watcher().await;

        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(serde_json::json!(1)),
            method: "config.validate".to_string(),
            params: None,
        };

        let response = handle_validate(request, watcher).await;
        assert!(response.result.is_some());

        let result = response.result.unwrap();
        assert_eq!(result["valid"], true);
    }

    #[tokio::test]
    async fn test_handle_reload() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let (watcher, _temp_file) = create_test_watcher().await;

        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(serde_json::json!(1)),
            method: "config.reload".to_string(),
            params: None,
        };

        let response = handle_reload(request, watcher).await;
        assert!(response.result.is_some());

        let result = response.result.unwrap();
        assert_eq!(result["success"], true);
    }

    #[tokio::test]
    async fn test_handle_schema() {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(serde_json::json!(1)),
            method: "config.schema".to_string(),
            params: None,
        };

        let response = handle_schema(request).await;
        assert!(response.is_success());

        let result = response.result.unwrap();

        // Check schema is present and has expected structure
        assert!(result.get("schema").is_some());
        let schema = result.get("schema").unwrap();
        assert!(schema.get("$schema").is_some());
        // schemars 1.x (draft 2020-12) places nested types under `$defs`.
        assert!(schema.get("$defs").is_some());

        // Check ui_hints is present
        assert!(result.get("ui_hints").is_some());
        let ui_hints = result.get("ui_hints").unwrap();
        assert!(ui_hints.get("groups").is_some());
        assert!(ui_hints.get("fields").is_some());

        // Check metadata
        assert!(result.get("version").is_some());
        assert!(result.get("generated_at").is_some());
    }

    #[tokio::test]
    async fn test_handle_schema_with_params() {
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(serde_json::json!(2)),
            method: "config.schema".to_string(),
            params: Some(json!({ "include_plugins": false })),
        };

        let response = handle_schema(request).await;
        assert!(response.is_success());

        let result = response.result.unwrap();
        assert!(result.get("schema").is_some());
    }

    #[tokio::test]
    async fn test_handle_get_full_config() {
        use crate::gateway::security::store::SecurityStore;
        use crate::gateway::security::SharedTokenManager;

        let dir = tempfile::TempDir::new().unwrap();
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            dir.path().join("test.vault"),
        ));

        let config = Config::default();
        let config = Arc::new(RwLock::new(config));

        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "config.get".to_string(),
            params: None,
            id: Some(json!(1)),
        };

        let response = handle_get_full_config(req, config, vault, None).await;

        assert!(response.error.is_none());
        assert!(response.result.is_some());
        let result = response.result.unwrap();
        assert!(result.get("config").is_some());
        assert_eq!(
            result.get("terminal_provider"),
            Some(&serde_json::Value::Null)
        );
    }

    // ========================================================================
    // Patch Tests
    // ========================================================================

    fn create_test_patcher() -> (Arc<ConfigPatcher>, tempfile::TempDir) {
        use crate::config::backup::ConfigBackup;

        let temp_dir = tempfile::tempdir().unwrap();
        let config_path = temp_dir.path().join("config.toml");

        // Write minimal valid config
        let config = Config::default();
        let toml_str = toml::to_string_pretty(&config).unwrap();
        std::fs::write(&config_path, &toml_str).unwrap();

        let config = Arc::new(RwLock::new(config));
        let backup = ConfigBackup::new(temp_dir.path().join("backups"), 3);
        let patcher = Arc::new(ConfigPatcher::new(config, config_path, backup));

        (patcher, temp_dir)
    }

    #[tokio::test]
    async fn test_handle_patch_config() {
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::gateway::security::{SecurityStore, SharedTokenManager};

        let (patcher, _temp_dir) = create_test_patcher();
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut events = event_bus.subscribe();
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            _temp_dir.path().join("test.vault"),
        ));

        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "config.patch".to_string(),
            params: Some(json!({
                "path": "general",
                "patch": { "language": "en" }
            })),
            id: Some(json!(1)),
        };

        let response = handle_patch_config(req, patcher, event_bus, vault).await;

        assert!(response.error.is_none(), "error: {:?}", response.error);
        assert!(response.result.is_some());
        let event: serde_json::Value = serde_json::from_str(&events.try_recv().unwrap()).unwrap();
        assert_eq!(event["topic"], "config.changed");
        assert_eq!(event["data"]["type"], "config_changed");
        let result = response.result.unwrap();
        assert_eq!(result["success"], true);
    }

    #[tokio::test]
    async fn channel_config_exact_instance_keeps_scope_secrets_and_snowflakes() {
        use crate::gateway::security::{SecurityStore, SharedTokenManager};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let mut initial = Config::default();
        initial.channels.insert(
            "team".into(),
            json!({
                "type": "discord", "enabled": false, "allowed_channels": [42]
            }),
        );
        initial.channels.insert(
            "team.alpha".into(),
            json!({
                "type": "discord", "enabled": false, "allowed_channels": [43]
            }),
        );
        std::fs::write(&path, toml::to_string_pretty(&initial).unwrap()).unwrap();
        let config = Arc::new(RwLock::new(initial));
        let backups = crate::config::backup::ConfigBackup::new(dir.path().join("backups"), 3);
        let patcher = Arc::new(ConfigPatcher::new(config.clone(), path.clone(), backups));
        let mut credential = json!({"bot_token": "test-stored-credential"});
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        assert_eq!(
            super::super::channel::store_and_strip_channel_secrets(
                "team.alpha",
                &mut credential,
                &vault,
            ),
            1,
        );
        let events = Arc::new(GatewayEventBus::new());
        let patch = |id, patch| {
            handle_patch_config(
                JsonRpcRequest::with_id(
                    "config.patch",
                    Some(json!({
                        "path": "channels", "channel_id": id, "patch": patch
                    })),
                    json!(1),
                ),
                patcher.clone(),
                events.clone(),
                vault.clone(),
            )
        };
        let response = patch(
            "team.alpha",
            json!({
                "allowed_channels": ["9007199254740993"], "bot_token": ""
            }),
        )
        .await;
        assert!(response.is_success(), "{:?}", response.error);
        let saved: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved["channels"]["team"]["allowed_channels"][0].as_integer(),
            Some(42)
        );
        assert_eq!(
            saved["channels"]["team.alpha"]["allowed_channels"][0].as_integer(),
            Some(9007199254740993)
        );
        assert!(saved["channels"]["team.alpha"].get("bot_token").is_none());
        let read = handle_get_full_config(
            JsonRpcRequest::with_id(
                "config.get",
                Some(json!({"section": "channels", "snowflake_ids": "string"})),
                json!(2),
            ),
            config.clone(),
            vault.clone(),
            None,
        )
        .await
        .result
        .unwrap();
        assert_eq!(
            read["team.alpha"]["allowed_channels"],
            json!(["9007199254740993"])
        );
        assert_eq!(read["team.alpha"]["has_bot_token"], true);
        assert!(read["team.alpha"].get("bot_token").is_none());
        assert!(
            !patch("team.alpha", json!({"allowed_channels": ["invalid"]}))
                .await
                .is_success()
        );
        assert!(!patch("missing", json!({"allowed_channels": []}))
            .await
            .is_success());
        assert_eq!(config.read().await.channels.len(), 2);
        assert_eq!(
            config.read().await.channels["team.alpha"]["allowed_channels"],
            json!([9007199254740993u64])
        );
    }

    /// `path` is caller-supplied and `Config` does not `deny_unknown_fields`,
    /// so a section that does not exist survived every check: the merge
    /// deep-set it into a JSON copy, serde dropped it on the way back into
    /// `Config`, `save_incremental` found nothing to write, warned, and the
    /// handler answered `success: true` **and published `config.changed`**.
    ///
    /// This test used to patch `"ui"` — a section `Config` has never had — and
    /// asserted exactly that success. It is the same shape as the marketplace
    /// bug that started this class: a write that reports it happened.
    #[tokio::test]
    async fn patching_a_section_the_config_does_not_have_is_refused_not_reported_as_success() {
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::gateway::security::{SecurityStore, SharedTokenManager};

        let (patcher, _temp_dir) = create_test_patcher();
        let event_bus = Arc::new(GatewayEventBus::new());
        let mut events = event_bus.subscribe();
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            _temp_dir.path().join("test.vault"),
        ));

        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "config.patch".to_string(),
            params: Some(json!({
                "path": "ui",
                "patch": { "theme": "dark" }
            })),
            id: Some(json!(1)),
        };

        let response = handle_patch_config(req, patcher, event_bus, vault).await;

        let err = response
            .error
            .expect("a patch that cannot be persisted must not answer success");
        assert!(
            err.message.contains("ui") && err.message.contains("changed nothing"),
            "the refusal must name the section and say nothing happened: {}",
            err.message
        );
        assert!(
            events.try_recv().is_err(),
            "a change that did not happen must not be announced"
        );
    }

    #[tokio::test]
    async fn test_patch_rejects_empty() {
        use crate::gateway::event_bus::GatewayEventBus;
        use crate::gateway::security::{SecurityStore, SharedTokenManager};

        let (patcher, _temp_dir) = create_test_patcher();
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            _temp_dir.path().join("test.vault"),
        ));

        let req = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "config.patch".to_string(),
            params: Some(json!({
                "path": "ui",
                "patch": {}
            })),
            id: Some(json!(1)),
        };

        let response = handle_patch_config(req, patcher, event_bus, vault).await;

        assert!(response.error.is_some());
        let error = response.error.unwrap();
        assert_eq!(error.code, INVALID_PARAMS);
        assert!(error.message.contains("empty"));
    }

    // -- config.get_tool_permissions: the member-visible narrowing --

    /// Drive `handle_get_tool_permissions` under a given connection role.
    /// `None` is the unrestricted internal caller (cron / in-process).
    async fn tool_permissions_as(role: Option<&str>) -> Value {
        use crate::gateway::caller_identity::CALLER_ROLE;

        let config = Arc::new(RwLock::new(Config::default()));
        let request = JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            method: "config.get_tool_permissions".to_string(),
            params: None,
            id: Some(json!(1)),
        };
        let response = CALLER_ROLE
            .scope(
                role.map(str::to_string),
                handle_get_tool_permissions(request, config),
            )
            .await;
        response.result.expect("permissions read always succeeds")
    }

    #[tokio::test]
    async fn shell_policy_member_projection() {
        let member = tool_permissions_as(Some("member")).await;
        assert!(member.get("panel_ingress").is_none());
        let owner = tool_permissions_as(Some("operator")).await;
        assert_eq!(owner["panel_ingress"]["desktop_ipc"]["source"], "inherited");
    }

    #[test]
    fn shell_policy_ingress_owner_updates_preserve_siblings() {
        let mut cfg = Config::default();
        cfg.agents.ensure_default();
        let agent = cfg.agents.list.iter_mut().find(|a| a.default).unwrap();
        agent.tool_permissions = Some(serde_json::from_value(json!({"default":"ask"})).unwrap());
        let apply = |cfg: &mut Config, patch: Value| {
            let params = serde_json::from_value::<UpdateToolPermissionsParams>(json!({
                "panel_ingress": patch
            }))
            .unwrap();
            apply_panel_ingress_patch(&mut cfg.policies.panel_ingress, params.panel_ingress)
        };
        apply(&mut cfg, json!({"gateway_panel":{"default":"deny"}})).unwrap();
        let before = cfg.policies.panel_ingress.clone();
        apply(&mut cfg, json!({"desktop_ipc":{"default":"allow"}})).unwrap();
        let after = &cfg.policies.panel_ingress;
        assert_eq!(before.gateway_panel, after.gateway_panel);
        let projection = exec_permissions_value(&cfg).unwrap();
        let ingress = &projection["panel_ingress"];
        assert_eq!(ingress["desktop_ipc"]["agent_id"], cfg.agents.list[0].id);
        assert_eq!(ingress["desktop_ipc"]["configured"]["default"], "allow");
        assert_eq!(ingress["desktop_ipc"]["effective"]["default"], "ask");
        assert_eq!(ingress["gateway_panel"]["effective"]["default"], "deny");
        assert!(member_visible_permissions_value(&cfg)
            .unwrap()
            .get("panel_ingress")
            .is_none());
        let saved = after.clone();
        for invalid in [
            json!({"desktop_ipc":null, "misspelled":{}}),
            json!({"desktop_ipc":{"default":"unknown"}}),
            json!({"gateway_panel":{"override":{}}}),
        ] {
            assert!(apply(&mut cfg, invalid).is_err());
            assert_eq!(cfg.policies.panel_ingress, saved);
        }
        apply(&mut cfg, json!({"desktop_ipc":null})).unwrap();
        assert_eq!(cfg.policies.panel_ingress, before);
        cfg.agents.list.clear();
        let fallback = panel_ingress_value(&cfg);
        assert!(fallback["desktop_ipc"]["agent_id"].is_null());
        assert_eq!(fallback["desktop_ipc"]["effective"]["default"], "allow");
    }

    /// The whole point of the carve-out: the composer's pills need the id
    /// enumerations, and a member could always WRITE every one of these dials
    /// for their own session (`sessions.patch`, `chat.send`'s per-request
    /// `exec_tier` / `mode` / `thinking` / `memory`).
    #[tokio::test]
    async fn a_member_receives_both_dials_and_their_selectable_ids() {
        let value = tool_permissions_as(Some("member")).await;

        for key in aleph_protocol::tool_permissions::MEMBER_VISIBLE_KEYS {
            assert!(
                value.get(key).is_some(),
                "a member needs `{key}` — without it the pill that reads it \
                 degrades to a blank label or hides itself: {value}"
            );
        }
        assert!(
            !value["tiers"]
                .as_array()
                .expect("tiers is an array")
                .is_empty(),
            "an empty tier list is what the refusal already produced: {value}"
        );
        assert_eq!(
            value["modes"],
            json!([
                {"id": "auto"}, {"id": "chat"}, {"id": "work"}, {"id": "code"}, {"id": "design"}, {"id": "research"}, {"id": "trade"}
            ])
        );
        assert_eq!(value["mode"], "auto");
    }

    #[test]
    fn explicit_work_remains_the_global_choice() {
        let mut cfg = Config::default();
        cfg.policies = toml::from_str(r#"mode = "work""#).unwrap();
        assert_eq!(exec_permissions_value(&cfg).unwrap()["mode"], "work");
    }

    /// The member carve-out only exposes session dial positions and choices.
    #[tokio::test]
    async fn a_member_does_not_receive_the_server_global_policy_axes() {
        let value = tool_permissions_as(Some("member")).await;

        for key in aleph_protocol::tool_permissions::OPERATOR_ONLY_KEYS {
            assert!(
                value.get(*key).is_none(),
                "`{key}` is server-global config and must stay withheld: {value}"
            );
        }
    }

    /// The cross-crate half of the contract.
    ///
    /// The member shape is defined by what is ABSENT, and absence is exactly
    /// what a hand-written client DTO fails to decode — which is how the whole
    /// carve-out shipped inert for a round while both this file's tests and the
    /// Panel's stayed green, each reading only its own literal. The key set now
    /// lives in `aleph_protocol`, the crate both sides depend on, and this
    /// asserts the server emits exactly it. The NSH reasoning picker reads `think_levels` from the partial reply.
    #[tokio::test]
    async fn the_emitted_key_sets_are_exactly_the_declared_wire_contract() {
        use aleph_protocol::tool_permissions::{all_keys, MEMBER_VISIBLE_KEYS};

        let member: Vec<String> = tool_permissions_as(Some("member"))
            .await
            .as_object()
            .expect("object response")
            .keys()
            .cloned()
            .collect();
        let mut member_sorted = member.clone();
        member_sorted.sort();
        let mut declared: Vec<String> = MEMBER_VISIBLE_KEYS.iter().map(|k| (*k).into()).collect();
        declared.sort();
        assert_eq!(
            member_sorted, declared,
            "the member response no longer matches aleph_protocol::tool_permissions::\
             MEMBER_VISIBLE_KEYS. Update the contract AND check the Panel DTO tolerates the \
             change — a key the client requires and the server withholds fails the entire \
             decode, not just that field."
        );

        let operator: Vec<String> = tool_permissions_as(Some("operator"))
            .await
            .as_object()
            .expect("object response")
            .keys()
            .cloned()
            .collect();
        let mut operator_sorted = operator;
        operator_sorted.sort();
        let mut all: Vec<String> = all_keys().into_iter().map(String::from).collect();
        all.sort();
        assert_eq!(operator_sorted, all);
    }

    /// Role, not ownership. A second operator principal carries a `CALLER_USER`
    /// of their own, so an owner-keyed predicate would have stripped exactly the
    /// fields their settings page exists to edit.
    #[tokio::test]
    async fn an_operator_still_receives_the_whole_surface() {
        for role in [Some("operator"), None] {
            let value = tool_permissions_as(role).await;
            assert!(
                value.get("overrides").is_some() && value.get("default").is_some(),
                "role {role:?} is unrestricted and must see the full surface: {value}"
            );
        }
    }

    /// The narrowing is built by removal, so the member response can only ever
    /// be a subset. This pins that direction: every key a member sees must also
    /// be a key the operator sees — a member shape that grew a key of its own
    /// would be a second response, not a narrowing of one.
    #[tokio::test]
    async fn the_member_surface_is_a_subset_of_the_operator_surface() {
        let member = tool_permissions_as(Some("member")).await;
        let operator = tool_permissions_as(Some("operator")).await;

        for key in member
            .as_object()
            .expect("member surface is an object")
            .keys()
        {
            assert!(
                operator.get(key).is_some(),
                "`{key}` reaches a member but not an operator — the member \
                 response must be a narrowing, never a second shape"
            );
        }
    }
}
