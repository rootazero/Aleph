//! MCP Configuration RPC Handlers (`mcp_config.*`)
//!
//! The Settings → MCP page's CRUD surface. These handlers operate on the live
//! MCP manager store (`~/.aleph/mcp_config.json`) — the same store the Hub
//! and the runtime use — so servers added here actually run and stay in sync
//! with the Hub. Secret-looking env vars are stored in the vault as
//! `{{secret:NAME}}` references (never plaintext on disk), mirroring the Hub
//! install path.

use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use tracing::{error, info};

use super::super::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use super::parse_params;
use crate::extension::plugin_target::PluginAccess;
use crate::gateway::mcp_provider::ProviderSnapshot;
use crate::gateway::security::SharedTokenManager;
use crate::hub::secrets::{field_key, secret_ref};
use crate::hub::types::ExtensionKind;
use crate::mcp::manager::{McpManagerConfig, McpManagerHandle, PersistedDefinitions};

// ============================================================================
// Types
// ============================================================================

/// MCP server info for JSON serialization (panel read DTO).
#[derive(Debug, Clone, Serialize)]
pub struct McpServerInfo {
    /// Stable server id (definition key). Hub-installed servers carry derived ids
    /// like `aleph-hub_github`; Settings-created servers derive theirs from the
    /// name. The panel keys/edits/deletes by this.
    pub id: String,
    pub name: String,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub env: HashMap<String, String>,
    pub enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires_runtime: Option<String>,
    /// Invocation record for this server: call count, last-used date, idle
    /// days. `None` when the usage report could not be built at all — which is
    /// a different statement from a row whose `calls` is `Some(0)`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub usage: Option<aleph_protocol::extension_usage::UsageSummary>,
}

/// MCP server config from JSON
#[derive(Debug, Clone, Deserialize)]
pub struct McpServerConfigJson {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub cwd: Option<String>,
    #[serde(default)]
    pub requires_runtime: Option<String>,
    #[serde(default)]
    pub timeout_seconds: Option<u64>,
    #[serde(default)]
    pub enabled: Option<bool>,
}

// ============================================================================
// Secret env redaction (stable-echo at the trust boundary)
// ============================================================================

/// Env var names matching these substrings (case-insensitive) are treated as
/// secrets: their values are redacted on read and preserved on blank update.
/// Mirrors the Panel's `is_secret_env_key` so masking is consistent both ways.
fn is_secret_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    ["KEY", "SECRET", "TOKEN", "PASSWORD", "PASS", "CREDENTIAL"]
        .iter()
        .any(|needle| upper.contains(needle))
}

/// Redact secret env values before sending to the Panel: secret-looking keys
/// keep their name but their value is blanked, so the stored secret never leaves
/// the host. Non-secret values (e.g. `DOMAIN`, `SERVICE_ID`) pass through.
fn redact_secret_env(env: &HashMap<String, String>) -> HashMap<String, String> {
    env.iter()
        .map(|(k, v)| {
            if is_secret_env_key(k) {
                (k.clone(), String::new())
            } else {
                (k.clone(), v.clone())
            }
        })
        .collect()
}

/// Derive a deterministic, placeholder-safe server id from a user-given name.
/// Mirrors the charset enforced by `crate::secrets::extract_secret_refs`.
pub(crate) fn derive_server_id(name: &str) -> String {
    name.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.') {
                c
            } else {
                '_'
            }
        })
        .collect()
}

/// Plan how an incoming env (from the Panel) is persisted.
///
/// Returns `(env_to_store, vault_writes)`:
/// - secret-looking key + non-blank value → store the value in the vault and
///   write a `{{secret:NAME}}` reference into the env; the (name, value) pair is
///   returned in `vault_writes` for the caller to persist.
/// - secret-looking key + blank value → keep the existing stored ref (stable
///   echo: blank means "unchanged"); dropped if there was none.
/// - non-secret key → plaintext, unchanged.
pub(crate) fn plan_secret_env(
    id: &str,
    incoming: HashMap<String, String>,
    existing: &HashMap<String, String>,
) -> (HashMap<String, String>, Vec<(String, String)>) {
    let mut env = HashMap::new();
    let mut writes = Vec::new();
    for (k, v) in incoming {
        if is_secret_env_key(&k) {
            if v.is_empty() {
                if let Some(prev) = existing.get(&k) {
                    env.insert(k, prev.clone());
                }
            } else {
                let name = field_key(ExtensionKind::Mcp, id, &k);
                env.insert(k, secret_ref(&name));
                writes.push((name, v));
            }
        } else {
            env.insert(k, v);
        }
    }
    (env, writes)
}

/// Build the panel read DTO from an persisted config. Secret env values are blanked
/// for display (the stored `{{secret:..}}` ref never leaves the host); the keys
/// stay so the panel shows the var is configured.
fn info_from_config(cfg: &McpManagerConfig) -> McpServerInfo {
    McpServerInfo {
        id: cfg.id.clone(),
        name: cfg.name.clone(),
        command: cfg.command.clone().unwrap_or_default(),
        args: cfg.args.clone(),
        env: redact_secret_env(&cfg.env),
        enabled: cfg.auto_start,
        requires_runtime: cfg.requires_runtime.clone(),
        usage: None,
    }
}

/// Fill in each row's `usage` from the shared report.
///
/// Project the usage sidecar over the definitions already read for this response.
/// The sidecar keys on stable IDs, so a renamed server keeps its history.
async fn attach_usage(servers: &mut [McpServerInfo]) {
    if servers.is_empty() {
        return;
    }
    let rows = servers
        .iter()
        .map(|row| (row.id.as_str(), row.name.as_str(), row.enabled));
    let summaries = crate::tools::usage::report::summarize_mcp(rows).await;
    for (row, usage) in servers.iter_mut().zip(summaries) {
        row.usage = Some(usage);
    }
}

// ============================================================================
// List
// ============================================================================

/// Read the passive status of the outbound MCP provider.
pub async fn handle_provider_status(
    request: JsonRpcRequest,
    mcp: McpManagerHandle,
) -> JsonRpcResponse {
    provider_response(request, mcp.provider_runtime().snapshot(), None)
}

pub async fn handle_provider_start(
    request: JsonRpcRequest,
    mcp: McpManagerHandle,
) -> JsonRpcResponse {
    let runtime = mcp.provider_runtime();
    let error = match runtime.start().await {
        Ok(_) => {
            let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(8);
            let discovery = mcp.prepare_scope(&PluginAccess::global(), deadline).await;
            match discovery {
                Ok(()) => mcp
                    .wait_for_tool_projection(deadline)
                    .await
                    .err()
                    .map(|error| error.to_string()),
                Err(error) => Some(error.to_string()),
            }
        }
        Err(error) => Some(error.to_string()),
    };
    provider_response(request, runtime.snapshot(), error)
}

pub async fn handle_provider_stop(
    request: JsonRpcRequest,
    mcp: McpManagerHandle,
) -> JsonRpcResponse {
    let runtime = mcp.provider_runtime();
    let error = runtime.stop().await.err().map(|error| error.to_string());
    provider_response(request, runtime.snapshot(), error)
}

fn provider_response(
    request: JsonRpcRequest,
    status: ProviderSnapshot,
    error: Option<String>,
) -> JsonRpcResponse {
    JsonRpcResponse::success(
        request.id,
        json!({
            "state": format!("{:?}", status.state).to_ascii_lowercase(),
            "enabled": status.enabled,
            "desired_revision": status.provider_revision,
            "actual_revision": status.active_revision,
            "error": error.or(status.detail),
        }),
    )
}

pub async fn handle_list(request: JsonRpcRequest, mcp: McpManagerHandle) -> JsonRpcResponse {
    match mcp.list_server_configs().await {
        Ok(configs) => {
            let mut servers: Vec<McpServerInfo> = configs.iter().map(info_from_config).collect();
            attach_usage(&mut servers).await;
            JsonRpcResponse::success(request.id, json!({ "servers": servers }))
        }
        Err(e) => JsonRpcResponse::error(request.id, INTERNAL_ERROR, e.to_string()),
    }
}

// ============================================================================
// Get
// ============================================================================

/// Parameters for `mcp_config.get`
#[derive(Debug, Deserialize)]
pub struct GetParams {
    pub id: String,
}

/// Get a single MCP server by id.
pub async fn handle_get(request: JsonRpcRequest, mcp: McpManagerHandle) -> JsonRpcResponse {
    let params: GetParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match mcp.get_server_config(&params.id).await {
        Some(cfg) => {
            JsonRpcResponse::success(request.id, json!({ "server": info_from_config(&cfg) }))
        }
        None => JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("MCP server not found: {}", params.id),
        ),
    }
}

// ============================================================================
// Create
// ============================================================================

/// Parameters for `mcp_config.create`
#[derive(Debug, Deserialize)]
pub struct CreateParams {
    pub name: String,
    pub config: McpServerConfigJson,
}

/// Broadcast a `ConfigChanged(section="mcp")` event (best-effort, keeps panel
/// live-refresh subscribers working).
fn publish_mcp_change(event_bus: &GatewayEventBus, action: &str, server: &str) {
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;
    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("mcp".to_string()),
        value: json!({ "action": action, "server": server }),
        timestamp,
    });
    if let Err(e) = event_bus.publish_gateway_event(&event) {
        error!(error = %e, "Failed to broadcast MCP config event");
    }
}

async fn save_definition(
    request: &JsonRpcRequest,
    definitions: &PersistedDefinitions<'_>,
    vault: &SharedTokenManager,
    config: McpManagerConfig,
    writes: &[(String, String)],
) -> Result<(), JsonRpcResponse> {
    if let Err(reason) = config.validate() {
        return Err(JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            reason,
        ));
    }
    let references: HashSet<_> = writes.iter().map(|(name, _)| secret_ref(name)).collect();
    let mut seen = HashSet::new();
    if config
        .env
        .values()
        .any(|value| references.contains(value) && !seen.insert(value))
    {
        return Err(JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            "MCP environment fields share a credential name",
        ));
    }
    let receipt = vault.store_secret_batch_with_receipt(writes).map_err(|_| {
        JsonRpcResponse::error(
            request.id.clone(),
            INTERNAL_ERROR,
            "Failed to store MCP credentials",
        )
    })?;
    if let Err(error) = definitions.save(config).await {
        error!(%error, "Failed to save MCP definition");
        if vault.rollback_secret_batch(receipt).is_err() {
            error!("Failed to restore MCP credentials after definition save failed");
            return Err(JsonRpcResponse::error_with_data(
                request.id.clone(),
                INTERNAL_ERROR,
                "Could not confirm the MCP configuration outcome",
                json!({ "reason": "mcp_config_outcome_unknown" }),
            ));
        }
        return Err(JsonRpcResponse::error(
            request.id.clone(),
            INTERNAL_ERROR,
            "Failed to save MCP definition",
        ));
    }
    Ok(())
}

/// Create a new MCP server in the manager store.
pub async fn handle_create(
    request: JsonRpcRequest,
    mcp: McpManagerHandle,
    vault: Arc<SharedTokenManager>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let params: CreateParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let id = derive_server_id(&params.name);
    let definitions = mcp.lock_persisted_definitions().await;
    if definitions.contains(&id) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("MCP server already exists: {}", params.name),
        );
    }

    let (env, writes) = plan_secret_env(&id, params.config.env, &HashMap::new());
    let mut cfg = McpManagerConfig::stdio(&id, &params.name, params.config.command)
        .with_args(params.config.args)
        .with_env(env)
        .with_auto_start(params.config.enabled.unwrap_or(true));
    if let Some(cwd) = params.config.cwd {
        cfg = cfg.with_cwd(cwd);
    }
    if let Some(rt) = params.config.requires_runtime {
        cfg = cfg.with_runtime(rt);
    }
    if let Some(t) = params.config.timeout_seconds {
        cfg = cfg.with_timeout(t);
    }

    if let Err(response) = save_definition(&request, &definitions, &vault, cfg, &writes).await {
        return response;
    }

    publish_mcp_change(&event_bus, "created", &params.name);
    info!(id = %id, name = %params.name, "MCP server created");
    JsonRpcResponse::success(request.id, json!({ "ok": true }))
}

// ============================================================================
// Update
// ============================================================================

/// Parameters for `mcp_config.update`
#[derive(Debug, Deserialize)]
pub struct UpdateParams {
    pub id: String,
    pub config: McpServerConfigJson,
}

/// Update an MCP server in the manager store (restart with new config).
pub async fn handle_update(
    request: JsonRpcRequest,
    mcp: McpManagerHandle,
    vault: Arc<SharedTokenManager>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let params: UpdateParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let definitions = mcp.lock_persisted_definitions().await;
    let Some(existing) = mcp.get_server_config(&params.id).await else {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("MCP server not found: {}", params.id),
        );
    };

    let (env, writes) = plan_secret_env(&params.id, params.config.env, &existing.env);
    // Preserve transport/url/auto_start/timeout/tool_filter; for stdio servers
    // also update command/args/requires_runtime from the panel. A remote
    // (url-bearing) server is env-only-editable here so its url is never lost.
    let is_remote = existing.url.is_some();
    let mut new_cfg = existing.clone();
    new_cfg.env = env;
    // `cwd: None` from the panel means "unchanged", not "clear it": the panel
    // never receives a `cwd` it did not send, so treating the absence as a
    // clear would let any unrelated edit erase a cwd set in `config.toml`.
    if let Some(cwd) = params.config.cwd {
        if is_remote {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!(
                    "MCP server '{}': cwd is only supported by the stdio transport, not http/sse",
                    params.id
                ),
            );
        }
        new_cfg.cwd = Some(cwd.into());
    }
    if !is_remote {
        new_cfg.command = Some(params.config.command);
        new_cfg.args = params.config.args;
        if let Some(runtime) = params.config.requires_runtime {
            new_cfg.requires_runtime = Some(runtime);
        }
    }
    if let Err(response) = save_definition(&request, &definitions, &vault, new_cfg, &writes).await {
        return response;
    }

    publish_mcp_change(&event_bus, "updated", &existing.name);
    info!(id = %params.id, "MCP server updated");
    JsonRpcResponse::success(request.id, json!({ "ok": true }))
}

// ============================================================================
// Delete
// ============================================================================

/// Parameters for `mcp_config.delete`
#[derive(Debug, Deserialize)]
pub struct DeleteParams {
    pub id: String,
}

/// Delete an MCP server from the manager store.
pub async fn handle_delete(
    request: JsonRpcRequest,
    mcp: McpManagerHandle,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let params: DeleteParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if let Err(e) = mcp.remove_server(&params.id).await {
        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, e.to_string());
    }

    publish_mcp_change(&event_bus, "deleted", &params.id);
    info!(id = %params.id, "MCP server deleted");
    JsonRpcResponse::success(request.id, json!({ "ok": true }))
}

// ============================================================================
// Legacy MCP definitions -> persisted Core definitions
// ============================================================================

/// Convert an effective legacy server and plan its Vault writes.
pub(crate) fn unified_entry_to_manager_config(
    name: &str,
    sc: &crate::config::McpServerConfig,
) -> (McpManagerConfig, Vec<(String, String)>) {
    let id = derive_server_id(name);
    let (env, writes) = plan_secret_env(&id, sc.env.clone(), &HashMap::new());
    let mut cfg = McpManagerConfig::stdio(&id, name, sc.command.clone())
        .with_args(sc.args.clone())
        .with_env(env)
        .with_auto_start(sc.enabled)
        .with_timeout(sc.timeout_seconds);
    if let Some(cwd) = sc.cwd.clone() {
        cfg = cfg.with_cwd(cwd);
    }
    if let Some(rt) = sc.requires_runtime.clone() {
        cfg = cfg.with_runtime(rt);
    }
    (cfg, writes)
}

/// Import the effective legacy MCP list without activating the provider.
/// Persisted definitions take precedence. Clear migrated source entries so a
/// later delete does not resurrect them at boot.
pub async fn migrate_legacy_definitions(
    config: &crate::sync_primitives::Arc<tokio::sync::RwLock<crate::config::Config>>,
    mcp: &McpManagerHandle,
    vault: &crate::sync_primitives::Arc<crate::gateway::security::SharedTokenManager>,
) {
    let (uses_unified, entries) = {
        let config = config.read().await;
        let entries = config
            .get_effective_tools_config()
            .mcp
            .into_iter()
            .collect::<std::collections::BTreeMap<_, _>>();
        (config.unified_tools.is_some(), entries)
    };
    if entries.is_empty() {
        return;
    }

    let configs = match mcp.list_server_configs().await {
        Ok(configs) => configs,
        Err(error) => {
            tracing::warn!(%error, "MCP migration could not read persisted definitions");
            return;
        }
    };
    let mut existing: HashMap<_, _> = configs.into_iter().map(|c| (c.id, c.name)).collect();
    let mut migrated = std::collections::HashSet::new();
    for (name, sc) in entries {
        let id = derive_server_id(&name);
        if let Some(existing_name) = existing.get(&id) {
            if existing_name == &name {
                migrated.insert(name);
            } else {
                tracing::warn!(
                    server = %name,
                    derived_id = %id,
                    existing_server = %existing_name,
                    "mcp migration: ID collision with different server; leaving source entry"
                );
            }
            continue;
        }
        let (cfg, writes) = unified_entry_to_manager_config(&name, &sc);
        let mut ok = true;
        for (vn, vv) in &writes {
            if let Err(e) = vault.store_secret(vn, vv) {
                tracing::warn!(server = %name, error = %e, "mcp migration: vault store failed; leaving source entry");
                ok = false;
                break;
            }
        }
        if !ok {
            continue;
        }
        match mcp.add_server(cfg).await {
            Ok(()) => {
                info!(id = %id, name = %name, "MCP migration imported a persisted definition");
                existing.insert(id, name.clone());
                migrated.insert(name);
            }
            Err(e) => {
                tracing::warn!(server = %name, error = %e, "mcp migration: add_server failed; leaving source entry");
            }
        }
    }

    if migrated.is_empty() {
        return;
    }
    let mut config = config.write().await;
    let mut candidate = config.clone();
    let section = if uses_unified {
        let Some(unified) = candidate.unified_tools.as_mut() else {
            return;
        };
        unified.mcp.retain(|name, _| !migrated.contains(name));
        "unified_tools"
    } else {
        candidate
            .mcp
            .external_servers
            .retain(|server| !migrated.contains(&server.name));
        "mcp"
    };
    match candidate.save_incremental(&[section]) {
        Ok(()) => *config = candidate,
        Err(error) => tracing::warn!(%error, section, "MCP migration could not clear its source"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect()
    }

    /// The Panel keeps its own `McpServerInfo` DTO (it cannot depend on
    /// `alephcore`), so the *value* type is shared via `aleph_protocol` — a
    /// rename inside `UsageSummary` is a compile error on both sides. What is
    /// still hand-kept is the container key, so pin the wire name here and in
    /// the Panel's `api::mcp` test: if one side renames it the other decodes
    /// `None` forever and the column silently goes blank, which is
    /// indistinguishable from "no server has ever been called".
    #[test]
    fn a_row_carries_usage_under_its_wire_name() {
        use aleph_protocol::extension_usage::UsageSummary;
        let row = McpServerInfo {
            id: "s".into(),
            name: "s".into(),
            command: "c".into(),
            args: vec![],
            env: HashMap::new(),
            enabled: true,
            requires_runtime: None,
            usage: Some(UsageSummary {
                calls: Some(3),
                errors: 1,
                ..Default::default()
            }),
        };
        let v = serde_json::to_value(&row).unwrap();
        let usage = v.get("usage").expect("wire key `usage` must be present");
        assert_eq!(
            usage.get("calls").and_then(serde_json::Value::as_u64),
            Some(3)
        );
    }

    /// A server with no report to attach must emit no `usage` key at all —
    /// "unknown", not `calls: 0`. The two mean opposite things to a reader
    /// deciding what to uninstall.
    #[test]
    fn an_absent_report_omits_the_key_rather_than_sending_zero() {
        let cfg = McpManagerConfig::stdio("s", "s", "c");
        let row = info_from_config(&cfg);
        let v = serde_json::to_value(&row).unwrap();
        assert!(
            v.get("usage").is_none(),
            "absent usage must be omitted, never serialized as a zero count"
        );
    }

    #[tokio::test]
    async fn rejected_create_and_update_leave_vault_values_untouched() {
        use crate::{gateway::security::SecurityStore, mcp::manager::test_support::ManagerFixture};

        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        let bus = Arc::new(GatewayEventBus::new());
        let token = field_key(ExtensionKind::Mcp, "existing", "API_TOKEN");
        vault.store_secret(&token, "previous").unwrap();
        let manager =
            ManagerFixture::new([McpManagerConfig::stdio("existing", "Existing", "fixture")
                .with_env(env(&[("API_TOKEN", &secret_ref(&token))]))]);
        let invalid = json!({
            "command": "fixture",
            "cwd": dir.path().join("missing"),
            "env": { "API_TOKEN": "replacement", "NEW_SECRET": "new" }
        });

        let created = handle_create(
            JsonRpcRequest::with_id(
                "mcp_config.create",
                Some(json!({ "name": "New", "config": invalid })),
                json!(1),
            ),
            manager.handle.clone(),
            vault.clone(),
            bus.clone(),
        )
        .await;
        assert_eq!(created.error.unwrap().code, INVALID_PARAMS);
        assert!(vault
            .get_secret(&field_key(ExtensionKind::Mcp, "New", "API_TOKEN"))
            .unwrap()
            .is_none());

        let updated = handle_update(
            JsonRpcRequest::with_id(
                "mcp_config.update",
                Some(json!({ "id": "existing", "config": invalid })),
                json!(2),
            ),
            manager.handle.clone(),
            vault.clone(),
            bus,
        )
        .await;
        assert_eq!(updated.error.unwrap().code, INVALID_PARAMS);
        assert_eq!(
            vault.get_secret(&token).unwrap().unwrap().expose(),
            "previous"
        );
        assert!(vault
            .get_secret(&field_key(ExtensionKind::Mcp, "existing", "NEW_SECRET"))
            .unwrap()
            .is_none());
    }

    #[tokio::test]
    async fn failed_config_commit_restores_rotated_and_previously_absent_secrets() {
        use crate::{gateway::security::SecurityStore, mcp::manager::test_support::ManagerFixture};

        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        let token = field_key(ExtensionKind::Mcp, "existing", "API_TOKEN");
        vault.store_secret(&token, "previous").unwrap();
        let manager =
            ManagerFixture::new([McpManagerConfig::stdio("existing", "Existing", "fixture")
                .with_env(env(&[("API_TOKEN", &secret_ref(&token))]))]);
        manager.block_config_writes();
        let rotation = json!({ "id": "existing", "config": { "command": "changed",
            "env": { "API_TOKEN": "replacement", "NEW_SECRET": "new" } } });

        let reply = handle_update(
            JsonRpcRequest::with_id("mcp_config.update", Some(rotation), json!(1)),
            manager.handle.clone(),
            vault.clone(),
            Arc::new(GatewayEventBus::new()),
        )
        .await;
        assert_eq!(reply.error.unwrap().code, INTERNAL_ERROR);
        assert_eq!(
            vault.get_secret(&token).unwrap().unwrap().expose(),
            "previous"
        );
        let new = field_key(ExtensionKind::Mcp, "existing", "NEW_SECRET");
        assert!(vault.get_secret(&new).unwrap().is_none());
        let configs = manager.handle.list_server_configs().await.unwrap();
        assert_eq!(configs[0].command.as_deref(), Some("fixture"));
    }

    #[tokio::test]
    async fn remote_edit_and_duplicate_create_preserve_the_saved_definition() {
        use crate::{gateway::security::SecurityStore, mcp::manager::test_support::ManagerFixture};

        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        let bus = Arc::new(GatewayEventBus::new());
        let token = "external-token";
        let remote = McpManagerConfig::sse("remote", "remote", "https://example.invalid/mcp")
            .with_runtime("external")
            .with_timeout(45)
            .with_auto_start(false)
            .with_headers(env(&[("Authorization", &secret_ref(token))]))
            .with_env(env(&[("API_TOKEN", &secret_ref(token))]));
        let manager = ManagerFixture::new([remote.clone()]);
        let duplicate = handle_create(
            JsonRpcRequest::with_id(
                "mcp_config.create",
                Some(json!({ "name": "remote", "config": {
                "command": "replace", "env": { "NEW_SECRET": "ignored" } } })),
                json!(1),
            ),
            manager.handle.clone(),
            vault.clone(),
            bus.clone(),
        )
        .await;
        assert_eq!(duplicate.error.unwrap().code, INVALID_PARAMS);
        assert!(vault.list_secret_names().unwrap().is_empty());

        let updated = handle_update(
            JsonRpcRequest::with_id(
                "mcp_config.update",
                Some(json!({ "id": "remote", "config": {
                "command": "", "enabled": true, "timeout_seconds": 7,
                "env": { "API_TOKEN": "", "REGION": "test" } } })),
                json!(2),
            ),
            manager.handle.clone(),
            vault.clone(),
            bus,
        )
        .await;
        assert_eq!(updated.result, Some(json!({ "ok": true })));
        let configs = manager.handle.list_server_configs().await.unwrap();
        let mut expected = serde_json::to_value(remote).unwrap();
        expected["env"]["REGION"] = json!("test");
        assert_eq!(serde_json::to_value(&configs[0]).unwrap(), expected);
        assert!(vault.list_secret_names().unwrap().is_empty());
    }

    #[test]
    fn secret_keys_detected_case_insensitively() {
        assert!(is_secret_env_key("VOLCENGINE_ACCESS_KEY"));
        assert!(is_secret_env_key("VOLCENGINE_SECRET_KEY"));
        assert!(is_secret_env_key("api_token"));
        assert!(is_secret_env_key("DB_PASSWORD"));
        assert!(!is_secret_env_key("SERVICE_ID"));
        assert!(!is_secret_env_key("DOMAIN"));
    }

    #[test]
    fn redact_blanks_secrets_keeps_keys_and_nonsecrets() {
        let input = env(&[
            ("VOLCENGINE_ACCESS_KEY", "ak-real"),
            ("SECRET_KEY", "sk-real"),
            ("SERVICE_ID", "svc-123"),
            ("DOMAIN", "img.example.com"),
        ]);
        let out = redact_secret_env(&input);
        assert_eq!(out.get("VOLCENGINE_ACCESS_KEY"), Some(&String::new()));
        assert_eq!(out.get("SECRET_KEY"), Some(&String::new()));
        assert_eq!(out.get("SERVICE_ID"), Some(&"svc-123".to_string()));
        assert_eq!(out.get("DOMAIN"), Some(&"img.example.com".to_string()));
        // Keys are preserved so the Panel still shows the var is configured.
        assert_eq!(out.len(), 4);
    }

    #[test]
    fn derive_server_id_sanitizes_to_placeholder_safe() {
        assert_eq!(super::derive_server_id("My Server"), "My_Server");
        assert_eq!(super::derive_server_id("a:b/c"), "a_b_c");
        assert_eq!(super::derive_server_id("github.mcp-1"), "github.mcp-1");
    }

    #[test]
    fn plan_secret_env_routes_secret_to_vault_ref() {
        let incoming = env(&[("GITHUB_TOKEN", "ghp_real"), ("REGION", "us")]);
        let (stored, writes) = super::plan_secret_env("srv", incoming, &HashMap::new());
        // secret value never stored inline; a {{secret:..}} ref is written instead.
        // The ref includes a per-id hash suffix to keep field_key collision-free
        // when two extension ids sanitize to the same string (see
        // crate::hub::secrets::field_key doc); we assert on the field_key shape
        // the helper produces rather than hard-coding the hash, so a future
        // hash-function change here only needs to update one place.
        let expected_ref = format!(
            "{{{{secret:{}}}}}",
            crate::hub::secrets::field_key(
                crate::hub::types::ExtensionKind::Mcp,
                "srv",
                "GITHUB_TOKEN"
            )
        );
        assert_eq!(stored.get("GITHUB_TOKEN"), Some(&expected_ref));
        assert_eq!(stored.get("REGION"), Some(&"us".to_string()));
        assert_eq!(
            writes,
            vec![(
                crate::hub::secrets::field_key(
                    crate::hub::types::ExtensionKind::Mcp,
                    "srv",
                    "GITHUB_TOKEN"
                ),
                "ghp_real".to_string()
            )]
        );
    }

    #[test]
    fn plan_secret_env_blank_secret_keeps_existing_ref() {
        let existing = env(&[("API_KEY", "{{secret:ext.mcp.srv.API_KEY}}")]);
        let incoming = env(&[("API_KEY", "")]); // panel echoes blank for an unchanged secret
        let (stored, writes) = super::plan_secret_env("srv", incoming, &existing);
        assert_eq!(
            stored.get("API_KEY"),
            Some(&"{{secret:ext.mcp.srv.API_KEY}}".to_string())
        );
        assert!(
            writes.is_empty(),
            "blank secret must not write to the vault"
        );
    }

    #[test]
    fn plan_secret_env_blank_secret_without_existing_is_dropped() {
        let incoming = env(&[("NEW_TOKEN", "")]);
        let (stored, writes) = super::plan_secret_env("srv", incoming, &HashMap::new());
        assert!(
            !stored.contains_key("NEW_TOKEN"),
            "blank secret with no existing entry must be dropped"
        );
        assert!(writes.is_empty());
    }

    #[test]
    fn unified_entry_converts_with_vault_secret() {
        let sc = crate::config::McpServerConfig {
            command: "npx".to_string(),
            args: vec!["-y".to_string(), "@x/y".to_string()],
            env: env(&[("API_TOKEN", "t-real"), ("REGION", "us")]),
            cwd: Some("/srv/mcp-work".to_string()),
            requires_runtime: Some("node".to_string()),
            timeout_seconds: 30,
            enabled: false,
        };
        let (cfg, writes) = super::unified_entry_to_manager_config("My Srv", &sc);
        assert_eq!(cfg.id, "My_Srv");
        assert_eq!(cfg.name, "My Srv");
        assert_eq!(cfg.command.as_deref(), Some("npx"));
        assert!(!cfg.auto_start); // enabled=false -> auto_start=false
        assert_eq!(cfg.requires_runtime.as_deref(), Some("node"));
        // The legacy entry's cwd used to stop here (the converter dropped it,
        // so the child started in the daemon's cwd while every call looked
        // healthy). It has to survive the conversion.
        assert_eq!(
            cfg.cwd.as_deref(),
            Some(std::path::Path::new("/srv/mcp-work"))
        );
        // secret -> vault ref + a write; non-secret stays inline. Same
        // field_key-with-hash shape as the inline test above; derive
        // expected values through the helper so a future hash change
        // only updates one place.
        let expected_token_ref = format!(
            "{{{{secret:{}}}}}",
            crate::hub::secrets::field_key(
                crate::hub::types::ExtensionKind::Mcp,
                "My_Srv",
                "API_TOKEN"
            )
        );
        assert_eq!(cfg.env.get("API_TOKEN"), Some(&expected_token_ref));
        assert_eq!(cfg.env.get("REGION"), Some(&"us".to_string()));
        assert_eq!(
            writes,
            vec![(
                crate::hub::secrets::field_key(
                    crate::hub::types::ExtensionKind::Mcp,
                    "My_Srv",
                    "API_TOKEN"
                ),
                "t-real".to_string()
            )]
        );
    }
}
