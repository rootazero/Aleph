//! Fetch provider settings. Firecrawl shares the Search connection and vault key.

mod source;
pub use source::FetchContext;
pub(crate) use source::SavedConnections;

use super::{
    normalize_optional_string, parse_params, present, resolve_vault_secret, ConnectionTestMode,
    CredentialChange,
};
use crate::config::types::{FetchBackendConfig, FetchConfigInternal, SearchConfigInternal};
use crate::config::{Config, ReloadImpact};
use crate::fetch::providers::{Crawl4aiFetchProvider, FirecrawlFetchProvider};
use crate::fetch::FetchProvider;
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::security::SharedTokenManager;
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchBackendDto {
    pub name: String,
    pub provider_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub base_url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_seconds: Option<u64>,
    #[serde(default, skip_serializing)]
    pub api_key: Option<String>,
    #[serde(default)]
    pub has_api_key: bool,
    #[serde(default)]
    pub verified: bool,
    #[serde(default)]
    pub shares_search: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchConfigDto {
    #[serde(default)]
    pub supports_patch_v1: bool,
    // web_fetch does not route through these optional connection settings.
    #[serde(default)]
    pub backends: Vec<FetchBackendDto>,
}

fn vault_key(name: &str) -> String {
    format!("fetch:{name}")
}

fn firecrawl_base_url_from_search(search: Option<&SearchConfigInternal>) -> Option<String> {
    let row = search?.backends.get("firecrawl")?;
    if row.provider_type != "firecrawl" {
        return None;
    }
    normalize_optional_string(row.base_url.clone()).or_else(|| {
        aleph_protocol::search::preset("firecrawl")?
            .default_base_url
            .map(str::to_owned)
    })
}

fn synth_firecrawl_dto(
    search: Option<&SearchConfigInternal>,
    has_api_key: bool,
    fetch: Option<&FetchConfigInternal>,
) -> Option<FetchBackendDto> {
    let legacy = fetch.and_then(|config| config.backends.get("firecrawl"));
    let base_url = firecrawl_base_url_from_search(search)
        .or_else(|| normalize_optional_string(legacy?.base_url.clone()))?;
    Some(FetchBackendDto {
        name: "firecrawl".into(),
        provider_type: "firecrawl".into(),
        base_url: Some(base_url),
        timeout_seconds: legacy.and_then(|row| row.timeout_seconds),
        api_key: None,
        has_api_key,
        verified: fetch.and_then(|value| value.verified_shared.get("firecrawl")) == Some(&true),
        shares_search: true,
    })
}

/// A change to the Search endpoint or key also invalidates the separate Fetch probe.
pub(super) fn invalidate_shared_firecrawl(cfg: &mut Config) -> bool {
    let Some(fetch) = &mut cfg.fetch else {
        return false;
    };
    let removed = fetch.verified_shared.remove("firecrawl").is_some();
    let legacy = fetch.backends.get_mut("firecrawl");
    legacy.is_some_and(|row| std::mem::take(&mut row.verified)) || removed
}

pub async fn handle_get(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    context: impl Into<FetchContext>,
) -> JsonRpcResponse {
    let context = context.into();
    let connections = match context.connections(&mut *config.write().await) {
        Ok(rows) => rows,
        Err(message) => return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message),
    };
    let mut backends: Vec<_> = connections
        .into_iter()
        .map(|(name, row)| FetchBackendDto {
            shares_search: name == "firecrawl",
            name,
            provider_type: row.provider_type,
            base_url: row.base_url,
            timeout_seconds: row.timeout_seconds,
            api_key: None,
            has_api_key: row.api_key.is_some(),
            verified: row.verified,
        })
        .collect();
    backends.sort_by(|left, right| left.name.cmp(&right.name));
    JsonRpcResponse::success(
        request.id,
        serde_json::json!(FetchConfigDto {
            supports_patch_v1: true,
            backends
        }),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FetchPatch {
    backends: Vec<BackendPatch>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackendPatch {
    name: String,
    provider_type: Option<String>,
    api_key: Option<String>,
    #[serde(default, deserialize_with = "present")]
    base_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    timeout_seconds: Option<Option<u64>>,
}

impl From<FetchBackendDto> for BackendPatch {
    fn from(dto: FetchBackendDto) -> Self {
        Self {
            name: dto.name,
            provider_type: Some(dto.provider_type),
            api_key: dto.api_key,
            base_url: Some(dto.base_url),
            timeout_seconds: Some(dto.timeout_seconds),
        }
    }
}

pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    context: impl Into<FetchContext>,
) -> JsonRpcResponse {
    let context = context.into();
    let vault = context.vault.clone();
    let Some(mut params) = request.params else {
        return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params");
    };
    let patch = params.get_mut("patch");
    let is_patch = patch.is_some();
    let backends = if let Some(fields) = patch {
        serde_json::from_value::<FetchPatch>(fields.take()).map(|patch| patch.backends)
    } else {
        serde_json::from_value::<FetchConfigDto>(params)
            .map(|dto| dto.backends.into_iter().map(Into::into).collect())
    };
    let Ok(backends) = backends else {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Invalid Fetch configuration parameters",
        );
    };
    let mut touched = Vec::new();
    {
        let mut cfg = config.write().await;
        let mut next = cfg.clone();
        let fetch = next.fetch.get_or_insert_with(Default::default);
        let mut key_changes = Vec::new();
        let mut unique = HashSet::new();
        for change in backends {
            if change.name == "firecrawl" {
                continue;
            }
            let old = fetch.backends.get(&change.name);
            let provider_type = change
                .provider_type
                .as_deref()
                .or_else(|| old.map(|row| row.provider_type.as_str()))
                .unwrap_or(&change.name);
            if change.name.trim().is_empty() || !unique.insert(change.name.clone()) {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Invalid or duplicate Fetch backend name",
                );
            }
            if is_patch
                && (change.name != change.name.trim()
                    || provider_type != "crawl4ai"
                    || old.is_some_and(|row| row.provider_type != provider_type))
            {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Fetch patches require a unique Crawl4AI backend name and type",
                );
            }
            if is_patch
                && change
                    .timeout_seconds
                    .flatten()
                    .is_some_and(|value| !(5..=300).contains(&value))
            {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "timeout_seconds must be between 5 and 300 for Crawl4AI",
                );
            }
            let mut row = old.cloned().unwrap_or_else(|| FetchBackendConfig {
                provider_type: provider_type.into(),
                api_key: None,
                base_url: None,
                timeout_seconds: None,
                verified: false,
                enabled: true,
            });
            row.provider_type = provider_type.into();
            if let Some(value) = change.base_url {
                row.base_url = normalize_optional_string(value);
                if is_patch && row.base_url.as_deref().is_none_or(|url| !http_url(url)) {
                    return JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        "Crawl4AI requires an HTTP or HTTPS Base URL",
                    );
                }
            } else if is_patch && old.is_none() {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Crawl4AI requires a Base URL",
                );
            }
            row.timeout_seconds = change.timeout_seconds.unwrap_or(row.timeout_seconds);
            let key = vault_key(&change.name);
            let previous = resolve_vault_secret(&key, &vault);
            let effective_key = previous
                .clone()
                .or_else(|| resolve_vault_secret(&format!("web_fetch:{}", change.name), &vault))
                .or_else(|| row.api_key.clone());
            let replacement = normalize_optional_string(change.api_key)
                .filter(|new_key| Some(new_key) != effective_key.as_ref());
            row.verified = row.verified
                && replacement.is_none()
                && old.is_some_and(|old| {
                    old.provider_type == row.provider_type
                        && old.base_url == row.base_url
                        && old.timeout_seconds == row.timeout_seconds
                });
            if let Some(replacement) = replacement {
                row.api_key = None;
                key_changes.push(CredentialChange {
                    key,
                    previous,
                    replacement,
                });
            }
            touched.push(change.name.clone());
            fetch.backends.insert(change.name, row);
        }
        if !touched.is_empty() {
            if CredentialChange::apply_all(&vault, &key_changes).is_err() {
                let _ = context.refresh(&mut cfg);
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "Failed to store Fetch API key",
                );
            }
            if let Err(error) = next.save_incremental(&["fetch"]) {
                CredentialChange::restore_all(&vault, &key_changes);
                let _ = context.refresh(&mut cfg);
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("Failed to save config: {error}"),
                );
            }
            *cfg = next;
            if let Err(message) = context.refresh(&mut cfg) {
                return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message);
            }
        }
    }
    if !touched.is_empty() {
        let _ = event_bus.publish_gateway_event(&GatewayEvent::ConfigChanged(ConfigChangedEvent {
            section: Some("fetch".into()),
            value: serde_json::json!({"backends": touched}),
            timestamp: chrono::Utc::now().timestamp_millis(),
        }));
    }
    let impact = ReloadImpact::classify("fetch");
    JsonRpcResponse::success(
        request.id,
        serde_json::json!({"success": true, "reload_impact": impact.wire(impact.user_hint_zh())}),
    )
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FetchTestResult {
    pub success: bool,
    pub message: String,
    #[serde(default)]
    pub verified: bool,
}

#[derive(Clone, PartialEq, Eq)]
struct Connection {
    provider_type: String,
    api_key: Option<String>,
    base_url: Option<String>,
    timeout_seconds: Option<u64>,
    enabled: bool,
    verified: bool,
}

fn saved_connection(
    cfg: &Config,
    name: &str,
    read: impl Fn(&str) -> Result<Option<String>, &'static str>,
) -> Result<Option<Connection>, &'static str> {
    let backend = cfg.fetch.as_ref().and_then(|f| f.backends.get(name));
    if name == "firecrawl" {
        let Some(row) = synth_firecrawl_dto(cfg.search.as_ref(), false, cfg.fetch.as_ref()) else {
            return Ok(None);
        };
        return Ok(Some(Connection {
            provider_type: row.provider_type,
            api_key: read("search:firecrawl")?.or_else(|| {
                let row = cfg.search.as_ref()?.backends.get(name)?;
                (row.provider_type == "firecrawl")
                    .then(|| row.api_key.clone())
                    .flatten()
            }),
            base_url: row.base_url,
            timeout_seconds: row.timeout_seconds,
            enabled: backend.is_none_or(|row| row.enabled),
            verified: row.verified,
        }));
    }
    let Some(row) = backend else { return Ok(None) };
    let api_key = match read(&vault_key(name))? {
        Some(key) => Some(key),
        None => read(&format!("web_fetch:{name}"))?.or_else(|| row.api_key.clone()),
    };
    Ok(Some(Connection {
        provider_type: row.provider_type.clone(),
        api_key,
        base_url: row.base_url.clone(),
        timeout_seconds: row.timeout_seconds,
        enabled: row.enabled,
        verified: row.verified,
    }))
}

pub async fn handle_test(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    context: impl Into<FetchContext>,
) -> JsonRpcResponse {
    test_connection(request, config, context.into(), probe).await
}

async fn test_connection(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    context: FetchContext,
    probe: impl AsyncFnOnce(&Connection) -> Result<(), String>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        name: String,
        #[serde(default)]
        mode: ConnectionTestMode,
        provider_type: Option<String>,
        api_key: Option<String>,
        #[serde(default, deserialize_with = "present")]
        base_url: Option<Option<String>>,
        #[serde(default, deserialize_with = "present")]
        timeout_seconds: Option<Option<u64>>,
    }
    let params: Params = match parse_params(&request) {
        Ok(params) => params,
        Err(error) => return error,
    };
    let (saved, lease) = {
        let mut cfg = config.write().await;
        let saved = match context.connections(&mut cfg) {
            Ok(mut rows) => rows.remove(&params.name),
            Err(message) => return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message),
        };
        let lease = match &saved {
            Some(row) if !row.enabled => {
                return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Fetch backend disabled")
            }
            Some(row) => match context.capture(&params.name, row) {
                Ok(lease) => lease,
                Err(message) => return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message),
            },
            None => None,
        };
        (saved, lease)
    };
    let has_overrides = params.provider_type.is_some()
        || params.api_key.is_some()
        || params.base_url.is_some()
        || params.timeout_seconds.is_some();
    if params.mode == ConnectionTestMode::Saved && (has_overrides || saved.is_none()) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Saved Fetch test requires an existing backend and no connection overrides",
        );
    }
    let mut connection = saved.clone().unwrap_or_else(|| Connection {
        provider_type: params.provider_type.unwrap_or_else(|| params.name.clone()),
        api_key: None,
        base_url: None,
        timeout_seconds: None,
        enabled: true,
        verified: false,
    });
    if connection.provider_type == "firecrawl" {
        if params.mode == ConnectionTestMode::Draft
            || saved.is_none()
            || params
                .base_url
                .as_ref()
                .is_some_and(|url| *url != connection.base_url)
        {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                "Firecrawl Fetch tests use its saved Search connection",
            );
        }
    } else if let Some(key) = normalize_optional_string(params.api_key) {
        connection.api_key = Some(key);
    }
    if let Some(value) = params.base_url {
        connection.base_url = normalize_optional_string(value);
    }
    if let Some(value) = params.timeout_seconds {
        connection.timeout_seconds = value;
    }
    let Ok(admission) = lease.as_ref().map(|binding| binding.begin()).transpose() else {
        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, "Fetch connection unavailable");
    };
    let probe = probe(&connection).await;
    drop(admission);
    let mut result = FetchTestResult {
        success: probe.is_ok(),
        message: "Connection successful".into(),
        verified: false,
    };
    if let Err(mut message) = probe {
        if let Some(key) = &connection.api_key {
            if !key.is_empty() {
                message = message.replace(key, "[REDACTED]");
            }
        }
        result.message = message;
    }
    if result.success
        && params.mode != ConnectionTestMode::Draft
        && saved.as_ref() == Some(&connection)
    {
        let mut cfg = config.write().await;
        let mut rows = match context.connections(&mut cfg) {
            Ok(rows) => rows,
            Err(message) => return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message),
        };
        if rows.remove(&params.name).as_ref() == Some(&connection)
            && lease.as_ref().is_none_or(|lease| lease.admit().is_ok())
        {
            let mut next = cfg.clone();
            let fetch = next.fetch.get_or_insert_with(Default::default);
            let was_verified = if params.name == "firecrawl" {
                fetch.verified_shared.insert(params.name, true) == Some(true)
            } else {
                let row = fetch
                    .backends
                    .get_mut(&params.name)
                    .expect("current backend");
                std::mem::replace(&mut row.verified, true)
            };
            if !was_verified {
                if let Err(error) = next.save_incremental(&["fetch"]) {
                    return JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        format!("Failed to save Fetch verification: {error}"),
                    );
                }
                *cfg = next;
                if let Err(message) = context.refresh(&mut cfg) {
                    return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message);
                }
            }
            result.verified = true;
        }
    }
    JsonRpcResponse::success(request.id, serde_json::json!(result))
}

fn http_url(value: &str) -> bool {
    url::Url::parse(value)
        .is_ok_and(|url| matches!(url.scheme(), "http" | "https") && url.has_host())
}

async fn probe(connection: &Connection) -> Result<(), String> {
    const PROBE_URL: &str = "https://example.com";
    match connection.provider_type.as_str() {
        "crawl4ai" => {
            let base_url = connection
                .base_url
                .as_ref()
                .ok_or("No base URL configured for crawl4ai")?;
            if !http_url(base_url) {
                return Err(
                    "Base URL must start with http:// or https:// and include a host".into(),
                );
            }
            let row = FetchBackendConfig {
                provider_type: connection.provider_type.clone(),
                api_key: connection.api_key.clone(),
                base_url: Some(base_url.clone()),
                timeout_seconds: connection.timeout_seconds,
                verified: false,
                enabled: true,
            };
            let provider =
                Crawl4aiFetchProvider::from_backend(&row).ok_or("Invalid Crawl4AI Base URL")?;
            provider
                .fetch(PROBE_URL)
                .await
                .map_err(|error| format!("Fetch failed: {error}"))?;
        }
        "firecrawl" => {
            let api_key = connection
                .api_key
                .clone()
                .ok_or("API key is required for Firecrawl (configure in Search settings)")?;
            let base_url = connection
                .base_url
                .clone()
                .ok_or("Base URL is required for Firecrawl")?;
            let provider = FirecrawlFetchProvider::new_with_timeout(
                base_url,
                api_key,
                connection.timeout_seconds,
            )
            .map_err(|error| format!("Failed to create provider: {error}"))?;
            provider
                .fetch(PROBE_URL)
                .await
                .map_err(|error| format!("Fetch failed: {error}"))?;
        }
        other => return Err(format!("Unknown provider type: {other}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn firecrawl_connection_test_passes_configured_timeout() {
        let source = crate::utils::source_scan::production_prefix(include_str!("fetch_config.rs"));
        let handler = source.split("async fn probe(").nth(1).unwrap();
        let compact = handler
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>();
        assert!(compact.contains(
            "FirecrawlFetchProvider::new_with_timeout(base_url,api_key,connection.timeout_seconds"
        ));
        assert!(!compact.contains("FirecrawlFetchProvider::new(base_url,api_key)"));
    }

    #[tokio::test]
    async fn patch_keeps_crawl4ai_credentials_and_drafts_do_not_verify_saved_connections() {
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault
            .store_secret("web_fetch:crawl4ai", "fixture-key")
            .unwrap();
        let upstream = MockServer::start().await;
        Mock::given(path("/crawl"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "success": true, "results": [{"markdown": "# Fixture"}]
            })))
            .expect(2)
            .mount(&upstream)
            .await;
        let config = Arc::new(RwLock::new(Config::default()));
        let events = Arc::new(GatewayEventBus::new());
        let update = |fields| {
            handle_update(
                JsonRpcRequest::with_id(
                    "fetch_config.update",
                    Some(serde_json::json!({"patch": {"backends": [fields]}})),
                    serde_json::json!(1),
                ),
                config.clone(),
                events.clone(),
                vault.clone(),
            )
        };
        let response = update(serde_json::json!({"name": "crawl4ai", "base_url": upstream.uri(), "timeout_seconds": 30})).await;
        assert_eq!(response.result.unwrap()["reload_impact"]["kind"], "restart");
        let test = |mode| {
            handle_test(
                JsonRpcRequest::with_id(
                    "fetch_config.test",
                    Some(serde_json::json!({"name": "crawl4ai", "mode": mode})),
                    serde_json::json!(2),
                ),
                config.clone(),
                vault.clone(),
            )
        };
        let draft = test("draft").await.result.unwrap();
        assert_eq!(draft["success"], true, "{draft}");
        assert_eq!(draft["verified"], false);
        let saved = test("saved").await.result.unwrap();
        assert_eq!(saved["success"], true, "{saved}");
        assert_eq!(saved["verified"], true);
        assert!(
            update(serde_json::json!({"name": "crawl4ai", "api_key": ""}))
                .await
                .is_success()
        );
        let get = handle_get(
            JsonRpcRequest::with_id("fetch_config.get", None, serde_json::json!(3)),
            config,
            vault,
        )
        .await
        .result
        .unwrap();
        assert_eq!(get["supports_patch_v1"], true);
        assert_eq!(get["backends"][0]["has_api_key"], true);
        assert_eq!(get["backends"][0]["verified"], true);
        assert_eq!(get["backends"][0]["timeout_seconds"], 30);
        assert_eq!(get["backends"][0]["base_url"], upstream.uri());
        assert!(get["backends"][0].get("api_key").is_none());
    }

    #[tokio::test]
    async fn late_firecrawl_probe_cannot_verify_a_recreated_connection() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault.store_secret("search:firecrawl", "original").unwrap();
        let config = Arc::new(RwLock::new(Config {
            search: Some(search_with_firecrawl("https://api.firecrawl.dev")),
            ..Default::default()
        }));
        let context = mount_fetch(&config, vault).await;
        let response = test_connection(
            JsonRpcRequest::with_id(
                "fetch_config.test",
                Some(serde_json::json!({"name": "firecrawl", "mode": "saved"})),
                serde_json::json!(1),
            ),
            config.clone(),
            context.clone().into(),
            async |_| {
                // Hold the probe open through two committed writes. Comparing values
                // alone cannot distinguish the new connection from the old one.
                for key in ["replacement", "original"] {
                    let update = crate::gateway::handlers::search_config::handle_update(
                        JsonRpcRequest::with_id(
                            "search_config.update",
                            Some(serde_json::json!({"patch": {"backends": [
                                {"name": "firecrawl", "api_key": key}
                            ]}})),
                            serde_json::json!(2),
                        ),
                        config.clone(),
                        Arc::new(GatewayEventBus::new()),
                        context.clone(),
                    )
                    .await;
                    assert!(update.is_success());
                }
                Ok(())
            },
        )
        .await
        .result
        .unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["verified"], false);
        assert!(!config
            .read()
            .await
            .fetch
            .as_ref()
            .is_some_and(|row| row.verified_shared.get("firecrawl") == Some(&true)));
    }

    async fn mount_fetch(
        config: &RwLock<Config>,
        vault: Arc<SharedTokenManager>,
    ) -> Arc<FetchContext> {
        use crate::capability::{ownership::OwnershipTree, zahir_facade::ZahirFacade};
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        FetchContext::mount(&mut *config.write().await, vault, facade).unwrap()
    }

    fn saved_lease(
        context: &FetchContext,
        config: &Config,
        name: &str,
    ) -> crate::capability::resource_set::ResourceLease {
        let row = saved_connection(config, name, |key| {
            Ok(resolve_vault_secret(key, &context.vault))
        })
        .unwrap()
        .unwrap();
        context.capture(name, &row).unwrap().unwrap()
    }

    #[tokio::test]
    async fn fetch_replay_has_no_resource_event() {
        use crate::capability::{
            ownership::{OwnershipChange, OwnershipTree},
            zahir_facade::ZahirFacade,
        };
        use crate::gateway::events::GatewayEventFrame;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(RwLock::new(Config::default()));
        let tree = Arc::new(OwnershipTree::new());
        let facade = ZahirFacade::new(Default::default(), tree.clone());
        let context =
            FetchContext::mount(&mut *config.write().await, test_vault(&dir), facade).unwrap();
        let bus = Arc::new(GatewayEventBus::new());
        let mut notices = bus.subscribe_typed();
        let mut changes = tree.subscribe_changes();

        let mut save = async |id: u64| {
            let request = JsonRpcRequest::with_id(
                "fetch_config.update",
                Some(serde_json::json!({"patch": {"backends": [
                    {"name": "crawl4ai", "base_url": "https://crawl.invalid"}
                ]}})),
                serde_json::json!(id),
            );
            let response =
                handle_update(request, config.clone(), bus.clone(), context.clone()).await;
            assert!(response.is_success());
            assert!(matches!(
                notices.try_recv(),
                Ok(GatewayEventFrame::ConfigChanged { section: Some(section), value })
                    if section == "fetch" && value["backends"] == serde_json::json!(["crawl4ai"])
            ));
            assert!(notices.is_empty());
        };
        save(1).await;
        assert_eq!(
            changes.try_recv().unwrap(),
            OwnershipChange::SourceBindingsChanged
        );
        assert!(changes.is_empty());

        save(2).await;
        let resource_events = changes.len();
        assert_eq!(resource_events, 0);
    }

    #[tokio::test]
    async fn saved_fetch_replay_replacement_and_shared_deletion_fence_only_retired_leases() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault.store_secret("search:firecrawl", "secret").unwrap();
        let mut search = search_with_firecrawl("https://api.firecrawl.dev");
        search.enabled = false;
        search.default_provider = "other".into();
        let config = Arc::new(RwLock::new(Config {
            search: Some(search),
            fetch: Some(
                serde_json::from_value(serde_json::json!({"backends": {
                    "alpha": {"provider_type":"crawl4ai", "base_url":"https://alpha.invalid"},
                    "beta": {"provider_type":"crawl4ai", "base_url":"https://beta.invalid"}
                }}))
                .unwrap(),
            ),
            ..Default::default()
        }));
        let context = mount_fetch(&config, vault).await;
        let snapshot = config.read().await.clone();
        let alpha = saved_lease(&context, &snapshot, "alpha");
        let beta = saved_lease(&context, &snapshot, "beta");
        let first_shared = saved_lease(&context, &snapshot, "firecrawl");
        context.bind_config(&config).unwrap();
        context
            .vault
            .store_secret("search:firecrawl", "rotated")
            .unwrap();
        crate::gateway::handlers::secrets::reconcile_secret(&context.vault, "search:firecrawl")
            .await
            .unwrap();
        assert!(first_shared.admit().is_err());
        let shared = saved_lease(&context, &snapshot, "firecrawl");
        for (url, retained) in [
            ("https://beta.invalid", true),
            ("https://changed.invalid", false),
        ] {
            let response = handle_update(JsonRpcRequest::with_id(
                "fetch_config.update",
                Some(serde_json::json!({"patch": {"backends":[{"name":"beta", "base_url":url}]}})),
                serde_json::json!(1),
            ), config.clone(), Arc::new(GatewayEventBus::new()), context.clone()).await;
            assert!(response.is_success());
            assert_eq!(beta.admit().is_ok(), retained);
            assert!(alpha.admit().is_ok());
            assert!(shared.admit().is_ok());
        }
        let response = crate::gateway::handlers::search_config::handle_delete_backend(
            JsonRpcRequest::with_id(
                "search_config.deleteBackend",
                Some(serde_json::json!({"name":"firecrawl"})),
                serde_json::json!(2),
            ),
            config.clone(),
            Arc::new(GatewayEventBus::new()),
            context.clone(),
        )
        .await;
        assert!(response.is_success());
        assert!(shared.admit().is_err());
        assert!(alpha.admit().is_ok());
        drop(context);
        assert!(alpha.admit().is_err());
    }

    #[tokio::test]
    async fn legacy_fetch_secret_fences_cached_lease_without_a_config_read() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault.store_secret("web_fetch:alpha", "first").unwrap();
        let config = Arc::new(RwLock::new(Config {
            fetch: Some(serde_json::from_value(serde_json::json!({"backends": {
                "alpha": {"provider_type":"crawl4ai", "base_url":"https://alpha.invalid", "verified":true}
            }})).unwrap()),
            ..Default::default()
        }));
        let context = mount_fetch(&config, vault.clone()).await;
        context.bind_config(&config).unwrap();
        let lease = saved_lease(&context, &*config.read().await, "alpha");
        assert!(lease.admit().is_ok());
        let hold = config.write().await;
        let manager = vault.clone();
        let request = tokio::spawn(async move {
            crate::gateway::handlers::secrets::change_secret(
                &manager,
                "web_fetch:alpha",
                Some("second".into()),
            )
            .await
        });
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while !vault
                .get_secret("web_fetch:alpha")
                .unwrap()
                .is_some_and(|v| v.expose() == "second")
            {
                tokio::task::yield_now().await;
            }
            request.abort();
            assert!(request.await.unwrap_err().is_cancelled());
            drop(hold);
            while lease.admit().is_ok() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("Committed credentials must fence the lease even after cancellation");
        assert!(lease.admit().is_err());
        assert!(!config.read().await.fetch.as_ref().unwrap().backends["alpha"].verified);
    }

    #[tokio::test]
    async fn failed_fetch_batch_fences_committed_credential_change_without_replacing_siblings() {
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault.store_secret("search:firecrawl", "original").unwrap();
        let config = RwLock::new(Config {
            search: Some(search_with_firecrawl("https://api.firecrawl.dev")),
            fetch: Some(
                serde_json::from_value(serde_json::json!({"backends": {
                    "unchanged": {"provider_type":"crawl4ai", "base_url":"https://alpha.invalid"}
                }}))
                .unwrap(),
            ),
            ..Default::default()
        });
        let context = mount_fetch(&config, vault.clone()).await;
        let mut cfg = config.write().await;
        let unchanged = saved_lease(&context, &cfg, "unchanged");
        let shared = saved_lease(&context, &cfg, "firecrawl");
        vault
            .store_secret("search:firecrawl", "replacement")
            .unwrap();
        let backends = &mut cfg.fetch.as_mut().unwrap().backends;
        backends.insert(String::new(), backends["unchanged"].clone());
        assert!(context.refresh(&mut cfg).is_err());
        assert!(unchanged.admit().is_ok());
        assert!(shared.admit().is_err());
        cfg.fetch.as_mut().unwrap().backends.remove("");
        context.refresh(&mut cfg).unwrap();
        assert!(saved_lease(&context, &cfg, "firecrawl").admit().is_ok());
        assert!(shared.admit().is_err());
    }

    #[tokio::test]
    async fn disabled_fetch_cannot_probe_or_reuse_an_old_lease() {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(RwLock::new(Config {
            fetch: Some(serde_json::from_value(serde_json::json!({"backends": {
                "alpha": {"provider_type":"crawl4ai", "base_url":"https://alpha.invalid", "enabled":true}
            }})).unwrap()),
            ..Default::default()
        }));
        let context = mount_fetch(&config, test_vault(&dir)).await;
        let old = saved_lease(&context, &*config.read().await, "alpha");
        config
            .write()
            .await
            .fetch
            .as_mut()
            .unwrap()
            .backends
            .get_mut("alpha")
            .unwrap()
            .enabled = false;
        let response = test_connection(
            JsonRpcRequest::with_id(
                "fetch_config.test",
                Some(serde_json::json!({"name":"alpha", "mode":"saved"})),
                serde_json::json!(1),
            ),
            config,
            context.clone().into(),
            async |_| panic!("disabled connection probed"),
        )
        .await;
        assert!(!response.is_success());
        assert!(old.admit().is_err());
    }

    #[tokio::test]
    async fn rereading_fetch_recovers_a_missed_credential_rotation() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault.store_secret("search:firecrawl", "original").unwrap();
        let config = Arc::new(RwLock::new(Config {
            search: Some(search_with_firecrawl("https://api.firecrawl.dev")),
            fetch: Some(
                serde_json::from_value(serde_json::json!({"verified_shared": {"firecrawl":true}}))
                    .unwrap(),
            ),
            ..Default::default()
        }));
        let context = mount_fetch(&config, vault.clone()).await;
        let old = saved_lease(&context, &*config.read().await, "firecrawl");
        vault
            .store_secret("search:firecrawl", "replacement")
            .unwrap();
        let response = handle_get(
            JsonRpcRequest::with_id("fetch_config.get", None, serde_json::json!(1)),
            config.clone(),
            context.clone(),
        )
        .await
        .result
        .unwrap();
        assert_eq!(response["backends"][0]["verified"], false);
        assert!(old.admit().is_err());
        assert!(saved_lease(&context, &*config.read().await, "firecrawl")
            .admit()
            .is_ok());
    }

    #[tokio::test]
    async fn search_key_rotation_invalidates_only_the_shared_fetch_verification() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = test_vault(&dir);
        vault
            .store_secret("search:firecrawl", "fixture-old-key")
            .unwrap();
        let config = Arc::new(RwLock::new(Config {
            search: Some(search_with_firecrawl("https://api.firecrawl.dev")),
            fetch: Some(
                serde_json::from_value(serde_json::json!({
                    "verified_shared": {"firecrawl": true},
                    "backends": {"crawl4ai": {"provider_type": "crawl4ai", "verified": true}}
                }))
                .unwrap(),
            ),
            ..Default::default()
        }));
        let response = crate::gateway::handlers::search_config::handle_update(
            JsonRpcRequest::with_id(
                "search_config.update",
                Some(serde_json::json!({
                    "patch": {"backends": [{"name": "firecrawl", "api_key": "fixture-new-key"}]}
                })),
                serde_json::json!(1),
            ),
            config.clone(),
            Arc::new(GatewayEventBus::new()),
            vault.clone(),
        )
        .await;
        assert!(response.is_success(), "{response:?}");
        let get = handle_get(
            JsonRpcRequest::with_id("fetch_config.get", None, serde_json::json!(2)),
            config,
            vault,
        )
        .await
        .result
        .unwrap();
        assert_eq!(get["backends"][0]["name"], "crawl4ai");
        assert_eq!(get["backends"][0]["verified"], true);
        assert_eq!(get["backends"][1]["name"], "firecrawl");
        assert_eq!(get["backends"][1]["verified"], false);
        assert_eq!(get["backends"][1]["has_api_key"], true);
    }

    #[test]
    fn backend_dto_never_serializes_token_and_round_trips() {
        let dto = FetchBackendDto {
            name: "crawl4ai".into(),
            provider_type: "crawl4ai".into(),
            base_url: Some("http://x:11235".into()),
            timeout_seconds: Some(60),
            api_key: None,
            has_api_key: true,
            verified: false,
            shares_search: false,
        };
        let v = serde_json::to_value(&dto).unwrap();
        assert_eq!(v["has_api_key"], true);
        assert!(v.get("api_key").is_none() || v["api_key"].is_null());
        let back: FetchBackendDto = serde_json::from_value(v).unwrap();
        assert_eq!(back.base_url.as_deref(), Some("http://x:11235"));
    }

    fn search_with_firecrawl(base_url: &str) -> crate::config::types::SearchConfigInternal {
        serde_json::from_value(serde_json::json!({
            "enabled": true,
            "default_provider": "firecrawl",
            "backends": { "firecrawl": { "provider_type": "firecrawl", "base_url": base_url } }
        }))
        .unwrap()
    }

    #[test]
    fn synth_firecrawl_dto_present_when_search_configured() {
        let search = search_with_firecrawl("https://api.firecrawl.dev");
        let dto = synth_firecrawl_dto(Some(&search), true, None).expect("firecrawl available");
        assert_eq!(dto.name, "firecrawl");
        assert_eq!(dto.provider_type, "firecrawl");
        assert!(dto.shares_search);
        assert!(dto.has_api_key);
        assert_eq!(dto.base_url.as_deref(), Some("https://api.firecrawl.dev"));
        assert!(dto.api_key.is_none(), "never echo a secret");
        assert!(!dto.verified, "no fetch config → verified is false");
    }

    #[test]
    fn synth_firecrawl_dto_absent_without_search() {
        assert!(synth_firecrawl_dto(None, false, None).is_none());
        let empty: crate::config::types::SearchConfigInternal =
            serde_json::from_value(serde_json::json!({ "backends": {} })).unwrap();
        assert!(synth_firecrawl_dto(Some(&empty), true, None).is_none());
        let blank = search_with_firecrawl("");
        assert_eq!(
            synth_firecrawl_dto(Some(&blank), true, None)
                .unwrap()
                .base_url
                .as_deref(),
            Some("https://api.firecrawl.dev")
        );
    }

    #[test]
    fn firecrawl_base_url_from_search_resolves() {
        let search = search_with_firecrawl("https://api.firecrawl.dev");
        assert_eq!(
            firecrawl_base_url_from_search(Some(&search)).as_deref(),
            Some("https://api.firecrawl.dev")
        );
        assert!(firecrawl_base_url_from_search(None).is_none());
    }

    fn test_vault(dir: &tempfile::TempDir) -> Arc<SharedTokenManager> {
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            dir.path().join("test.vault").to_string_lossy().to_string(),
        ));
        let _ = vault.generate_token();
        vault
    }

    #[tokio::test]
    async fn ordinary_builtin_fetch_never_forwards_a_url_to_a_saved_backend() {
        use crate::builtin_tools::web_fetch::{WebFetchArgs, WebFetchTool};
        use crate::security::ssrf::SsrfPolicy;
        use crate::tools::AlephTool;
        use wiremock::{matchers::path, Mock, MockServer, ResponseTemplate};

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let third_party = MockServer::start().await;
        let target = MockServer::start().await;
        Mock::given(path("/article"))
            .respond_with(ResponseTemplate::new(200).set_body_string(format!(
                "<html><body><article>{}</article></body></html>",
                "A local article about independent providers. ".repeat(25)
            )))
            .expect(1)
            .mount(&target)
            .await;
        let config = RwLock::new(Config {
            fetch: Some(serde_json::from_value(serde_json::json!({"backends": {
                "crawl4ai": {"provider_type":"crawl4ai", "base_url":third_party.uri(), "verified":true}
            }})).unwrap()),
            ..Default::default()
        });
        let context = mount_fetch(&config, test_vault(&dir)).await;
        assert!(saved_lease(&context, &*config.read().await, "crawl4ai")
            .admit()
            .is_ok());
        // The test-only policy allows the local target fixture.
        WebFetchTool::new()
            .with_ssrf_policy(SsrfPolicy::disabled())
            .call(WebFetchArgs {
                url: format!("{}/article", target.uri()),
                extract_mode: Default::default(),
                prompt: None,
            })
            .await
            .unwrap();
        let third_party_requests = third_party.received_requests().await.unwrap().len();
        assert_eq!(third_party_requests, 0);
    }

    // A base_url without an http(s) scheme must produce a scheme error, not
    // the misleading "No base URL configured" (the provider factory collapses
    // both cases into `None`; the handler must distinguish them upfront).
    #[tokio::test]
    async fn handle_test_crawl4ai_rejects_schemeless_base_url_with_clear_message() {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(RwLock::new(Config::default()));
        let vault = test_vault(&dir);

        let params = serde_json::json!({
            "name": "crawl4ai",
            "provider_type": "crawl4ai",
            "base_url": "localhost:11235"
        });
        let request =
            JsonRpcRequest::with_id("fetch_config.test", Some(params), serde_json::json!(1));
        let response = handle_test(request, config, vault).await;
        let result: FetchTestResult =
            serde_json::from_value(response.result.expect("result")).unwrap();
        assert!(!result.success);
        assert!(
            result.message.contains("http://"),
            "message must explain the scheme requirement, got: {}",
            result.message
        );
    }

    // No base_url anywhere (params or config) → the original "not configured"
    // message. Whitespace-only input counts as missing.
    #[tokio::test]
    async fn handle_test_crawl4ai_reports_missing_base_url() {
        let dir = tempfile::tempdir().unwrap();
        let config = Arc::new(RwLock::new(Config::default()));
        let vault = test_vault(&dir);

        let params = serde_json::json!({
            "name": "crawl4ai",
            "provider_type": "crawl4ai",
            "base_url": "   "
        });
        let request =
            JsonRpcRequest::with_id("fetch_config.test", Some(params), serde_json::json!(1));
        let response = handle_test(request, config, vault).await;
        let result: FetchTestResult =
            serde_json::from_value(response.result.expect("result")).unwrap();
        assert!(!result.success);
        assert_eq!(result.message, "No base URL configured for crawl4ai");
    }

    // Strategy V defense-in-depth: even if a client includes a firecrawl entry
    // in the update payload, handle_update must NOT persist it as a [fetch]
    // backend nor write a fetch:firecrawl vault key (firecrawl shares [search]).
    // Other backends (crawl4ai) still round-trip.
    #[tokio::test]
    async fn handle_update_never_persists_firecrawl_backend() {
        // Single-source ALEPH_HOME isolation: hold the crate-wide guard for the
        // whole test so no concurrently-running test's override (or dropped
        // tempdir) is observed during the config save. Replaces the former
        // `aleph_home_env` serial group, which did NOT exclude the tests that
        // guard ALEPH_HOME via ALEPH_HOME_TEST_GUARD.
        let _home_guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let prev = std::env::var("ALEPH_HOME").ok();
        // SAFETY: test holds the ALEPH_HOME guard; scoped env override, restored below.
        unsafe {
            std::env::set_var("ALEPH_HOME", dir.path());
        }

        let base = Config {
            fetch: Some(FetchConfigInternal {
                backends: std::collections::HashMap::new(),
                verified_shared: std::collections::HashMap::new(),
            }),
            ..Default::default()
        };
        let config = Arc::new(RwLock::new(base));
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            dir.path().join("test.vault").to_string_lossy().to_string(),
        ));
        let _ = vault.generate_token();

        // A hostile/legacy client sends firecrawl alongside crawl4ai.
        // `enabled` / `default_provider` are legacy routing knobs: the DTO
        // ignores them, so a legacy client cannot resurrect them.
        let params = serde_json::json!({
            "enabled": true,
            "default_provider": "firecrawl",
            "backends": [
                { "name": "crawl4ai", "provider_type": "crawl4ai", "base_url": "http://x:11235" },
                { "name": "firecrawl", "provider_type": "firecrawl", "base_url": "http://evil", "api_key": "leak-me" }
            ]
        });
        let request =
            JsonRpcRequest::with_id("fetch_config.update", Some(params), serde_json::json!(1));
        let response = handle_update(request, config.clone(), event_bus, vault.clone()).await;
        assert!(response.is_success(), "update should succeed: {response:?}");

        {
            let cfg = config.read().await;
            let fetch = cfg.fetch.as_ref().unwrap();
            assert!(
                fetch.backends.contains_key("crawl4ai"),
                "crawl4ai persisted"
            );
            assert!(
                !fetch.backends.contains_key("firecrawl"),
                "Strategy V: firecrawl must never be persisted as a [fetch] backend"
            );
        }
        // The inline api_key must have been dropped — no fetch:firecrawl key.
        assert!(
            resolve_vault_secret("fetch:firecrawl", &vault).is_none()
                && resolve_vault_secret("web_fetch:firecrawl", &vault).is_none(),
            "no fetch:firecrawl vault key may be written"
        );

        match prev {
            // SAFETY: restoring previously-read env var while the ALEPH_HOME guard is held.
            Some(v) => unsafe { std::env::set_var("ALEPH_HOME", v) },
            // SAFETY: removing the env var we set above while the ALEPH_HOME guard is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }
}
