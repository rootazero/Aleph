//! Embedding Providers RPC handlers
//!
//! Provides RPC methods for managing embedding providers (vector embedding services).
//!
//! | Method | Description |
//! |--------|-------------|
//! | embedding_providers.list | List all configured embedding providers |
//! | embedding_providers.get | Get a single provider by id |
//! | embedding_providers.add | Add a new provider config |
//! | embedding_providers.update | Update an existing provider |
//! | embedding_providers.remove | Remove a provider by id |
//! | embedding_providers.setActive | Save the default provider |
//! | embedding_providers.runtimeStatus | Read the saved and live provider state |
//! | embedding_providers.test | Test provider connectivity |
//! | embedding_providers.probe | Probe for available embedding models |
//! | embedding_providers.presets | Return preset configurations |

use crate::config::types::memory::{EmbeddingPreset, EmbeddingProviderConfig, EmbeddingSettings};
use crate::config::Config;
use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::security::SharedTokenManager;
use crate::memory::embedding_manager::EmbeddingManager;
use crate::memory::embedding_provider::RemoteEmbeddingProvider;
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tracing::warn;

/// Topic every embedding-provider config change is published on (a
/// [`TopicEvent`]; `data` = `{action, provider_id}`). Operator-only on the
/// event plane: `event_visibility::classify` names it, so the raw-producer
/// census sees every publish site.
pub const EMBEDDING_PROVIDERS_CHANGED_TOPIC: &str = "config.embedding.providers.changed";

/// Get preset defaults for an embedding provider based on its preset field.
/// Returns (`default_api_base`, `default_model`).
const fn get_embedding_preset_defaults(
    preset: &EmbeddingPreset,
) -> Option<(&'static str, &'static str)> {
    match preset {
        EmbeddingPreset::SiliconFlow => Some(("https://api.siliconflow.cn/v1", "BAAI/bge-m3")),
        EmbeddingPreset::OpenAi => Some(("https://api.openai.com/v1", "text-embedding-3-small")),
        EmbeddingPreset::Ollama => Some(("http://localhost:11434/v1", "nomic-embed-text")),
        EmbeddingPreset::Jina => Some(("https://api.jina.ai/v1", "jina-embeddings-v3")),
        EmbeddingPreset::Mistral => Some(("https://api.mistral.ai/v1", "mistral-embed")),
        EmbeddingPreset::Custom => None,
    }
}

/// Restore preset defaults for empty `api_base` / model fields.
fn apply_embedding_preset_defaults(config: &mut EmbeddingProviderConfig) {
    if let Some((default_base, default_model)) = get_embedding_preset_defaults(&config.preset) {
        if config.api_base.trim().is_empty() {
            config.api_base = default_base.to_string();
        }
        if config.default_model().trim().is_empty() {
            config.models = vec![default_model.to_string()];
        }
    }
}

/// Vault key prefix for embedding provider API keys
fn vault_key(provider_id: &str) -> String {
    format!("embed:{provider_id}")
}

/// Resolve API key from vault for an embedding provider
fn resolve_api_key(id: &str, vault: &SharedTokenManager) -> Option<String> {
    super::resolve_vault_secret(&vault_key(id), vault)
}

/// Read the effective key, preferring the vault over an unmigrated legacy value.
fn effective_api_key(
    provider: &EmbeddingProviderConfig,
    vault: &SharedTokenManager,
) -> Option<String> {
    resolve_api_key(&provider.id, vault).or_else(|| provider.api_key.clone())
}

fn same_embedding_inputs(
    desired: &EmbeddingProviderConfig,
    desired_key: Option<&str>,
    live: &EmbeddingProviderConfig,
) -> bool {
    desired.id == live.id
        && desired.preset == live.preset
        && desired.api_base == live.api_base
        && desired.default_model() == live.default_model()
        && desired.dimensions == live.dimensions
        && desired.batch_size == live.batch_size
        && desired.timeout_ms == live.timeout_ms
        && desired.max_input_chars == live.max_input_chars
        && desired_key.unwrap_or_default() == live.api_key.as_deref().unwrap_or_default()
}

#[derive(Debug, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub(crate) enum EmbeddingRuntimeState {
    Ready,
    RestartRequired,
    Unavailable,
}

#[derive(Serialize)]
pub(crate) struct EmbeddingRuntimeStatus {
    saved_selector: String,
    desired_provider_id: Option<String>,
    pub(crate) live_provider_id: Option<String>,
    pub(crate) state: EmbeddingRuntimeState,
}

pub(crate) fn project_runtime_status(
    settings: &EmbeddingSettings,
    vault: &SharedTokenManager,
    live_config: Option<&EmbeddingProviderConfig>,
    live_provider_id: Option<&str>,
) -> EmbeddingRuntimeStatus {
    let desired = crate::memory::embedding_resolver::resolve(settings).effective;
    let state = match (desired, live_config, live_provider_id) {
        (None, _, None) => EmbeddingRuntimeState::Unavailable,
        (Some(desired), Some(live), Some(live_id)) if desired.id == live_id => {
            match vault.get_secret(&vault_key(&desired.id)) {
                Ok(secret) => {
                    let key = secret
                        .as_ref()
                        .map(|secret| secret.expose())
                        .or(desired.api_key.as_deref());
                    if same_embedding_inputs(desired, key, live) {
                        EmbeddingRuntimeState::Ready
                    } else {
                        EmbeddingRuntimeState::RestartRequired
                    }
                }
                Err(error) => {
                    warn!(provider_id = %desired.id, %error, "Embedding runtime status could not read the vault");
                    EmbeddingRuntimeState::Unavailable
                }
            }
        }
        _ => EmbeddingRuntimeState::RestartRequired,
    };
    EmbeddingRuntimeStatus {
        saved_selector: settings.active_provider_id.clone(),
        desired_provider_id: desired.map(|provider| provider.id.clone()),
        live_provider_id: live_provider_id.map(str::to_owned),
        state,
    }
}

fn save_config(cfg: &Config) -> Result<(), String> {
    cfg.save_incremental(&["memory"]).map_err(|e| e.to_string())
}

fn publish_saved(cfg: &Config, vault: &SharedTokenManager) -> Result<(), String> {
    if let Some(source) = vault.embedding_source().map_err(|e| e.to_string())? {
        source
            .reconcile(&cfg.memory.embedding)
            .map_err(|_| "Embedding settings persisted but publication failed".to_owned())?;
    }
    Ok(())
}

fn commit_embedding_config(
    current: &mut Config,
    candidate: Config,
    provider_id: &str,
    new_key: Option<&str>,
    vault: &SharedTokenManager,
    save: impl FnOnce(&Config) -> Result<(), String>,
) -> Result<(), String> {
    EmbeddingManager::validate(&candidate.memory.embedding).map_err(|e| e.to_string())?;
    let credential = if let Some(new_key) = new_key {
        Some(
            vault
                .store_secret_batch_with_receipt(&[(vault_key(provider_id), new_key.to_owned())])
                .map_err(|error| format!("Failed to store API key: {error}"))?,
        )
    } else {
        None
    };
    if let Err(error) = save(&candidate) {
        let message = format!("Failed to save config: {error}");
        if let Some(credential) = credential {
            vault
                .rollback_secret_batch(credential)
                .map_err(|error| format!("{message}. Failed to restore API key: {error}"))?;
        }
        return Err(message);
    }
    *current = candidate;
    publish_saved(current, vault)
}

/// Serialize a provider config to JSON and inject `is_active` based on the active provider id.
/// The `verified` field is already part of `EmbeddingProviderConfig` and serialized automatically.
fn inject_is_active(provider: &EmbeddingProviderConfig, active_id: &str) -> serde_json::Value {
    let mut val = serde_json::to_value(provider).unwrap_or_default();
    if let Some(obj) = val.as_object_mut() {
        obj.insert(
            "is_active".into(),
            serde_json::json!(provider.id == active_id),
        );
        // Panel expects "model" (string), core serializes "models" (array)
        if !obj.contains_key("model") {
            obj.insert("model".into(), serde_json::json!(provider.default_model()));
        }
    }
    val
}

// =============================================================================
// RPC Handlers
// =============================================================================

/// List all configured embedding providers with `is_active` flag.
pub async fn handle_list(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let cfg = config.read().await;
    let settings = &cfg.memory.embedding;

    let providers: Vec<serde_json::Value> = settings
        .providers
        .iter()
        .map(|p| {
            let mut val = inject_is_active(p, &settings.active_provider_id);
            if let Some(obj) = val.as_object_mut() {
                let has_api_key = resolve_api_key(&p.id, &vault).is_some();
                obj.insert("has_api_key".into(), serde_json::json!(has_api_key));
            }
            val
        })
        .collect();

    JsonRpcResponse::success(request.id, serde_json::json!(providers))
}

/// Get a single embedding provider by id.
pub async fn handle_get(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        id: String,
    }

    let params: Params = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let cfg = config.read().await;
    let settings = &cfg.memory.embedding;

    match settings.providers.iter().find(|p| p.id == params.id) {
        Some(provider) => {
            let mut val = inject_is_active(provider, &settings.active_provider_id);
            if let Some(obj) = val.as_object_mut() {
                let has_api_key = resolve_api_key(&params.id, &vault).is_some();
                obj.insert("has_api_key".into(), serde_json::json!(has_api_key));
            }
            JsonRpcResponse::success(request.id, val)
        }
        None => JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("Embedding provider '{}' not found", params.id),
        ),
    }
}

/// Add a new embedding provider config (validate id uniqueness).
pub async fn handle_add(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        config: EmbeddingProviderConfig,
    }

    let params: Params = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let mut provider_config = params.config;
    provider_config.verified = false;
    apply_embedding_preset_defaults(&mut provider_config);

    // Take the API key but don't persist it until we've confirmed this is a NEW
    // provider — writing to the vault before the duplicate-id check would clobber
    // an existing provider's stored key on a failed "add".
    let api_key = provider_config.api_key.take().filter(|k| !k.is_empty());

    {
        let mut cfg = config.write().await;

        // Check if provider id already exists
        if cfg
            .memory
            .embedding
            .providers
            .iter()
            .any(|p| p.id == provider_config.id)
        {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Embedding provider '{}' already exists", provider_config.id),
            );
        }

        let mut candidate = cfg.clone();
        candidate
            .memory
            .embedding
            .providers
            .push(provider_config.clone());
        if let Err(error) = commit_embedding_config(
            &mut cfg,
            candidate,
            &provider_config.id,
            api_key.as_deref(),
            &vault,
            save_config,
        ) {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        EMBEDDING_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "added",
            "provider_id": provider_config.id,
        }),
    ));

    JsonRpcResponse::success(request.id, serde_json::json!({ "success": true }))
}

/// Update an existing embedding provider by id.
pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        id: String,
        config: EmbeddingProviderConfig,
    }

    let params: Params = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Reject any attempt to change the provider's identity — update is not rename.
    if params.config.id != params.id {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "Config id '{}' does not match provider id '{}'; updating the id is not allowed",
                params.config.id, params.id
            ),
        );
    }

    {
        let mut cfg = config.write().await;

        let mut candidate = cfg.clone();
        let Some(provider) = candidate
            .memory
            .embedding
            .providers
            .iter_mut()
            .find(|p| p.id == params.id)
        else {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Embedding provider '{}' not found", params.id),
            );
        };
        let mut updated = params.config;
        let api_key = updated.api_key.take().filter(|key| !key.is_empty());
        updated.verified = false;
        apply_embedding_preset_defaults(&mut updated);
        *provider = updated;
        if let Err(error) = commit_embedding_config(
            &mut cfg,
            candidate,
            &params.id,
            api_key.as_deref(),
            &vault,
            save_config,
        ) {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        EMBEDDING_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "updated",
            "provider_id": params.id,
        }),
    ));

    JsonRpcResponse::success(request.id, serde_json::json!({ "success": true }))
}

/// Remove an embedding provider by id (reject if it's the active one).
pub async fn handle_remove(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        id: String,
    }

    let params: Params = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Set when the provider is gone from the config but its credential is
    // still in the vault — the delete succeeded, the cleanup did not.
    let mut credential_cleanup_error: Option<String> = None;

    {
        let mut cfg = config.write().await;

        // Check if provider exists
        if !cfg
            .memory
            .embedding
            .providers
            .iter()
            .any(|p| p.id == params.id)
        {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Embedding provider '{}' not found", params.id),
            );
        }

        // Reject if it's the active provider
        if cfg.memory.embedding.active_provider_id == params.id {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!(
                    "Cannot remove provider '{}': it is the active embedding provider. Switch to another provider first.",
                    params.id
                ),
            );
        }

        let mut candidate = cfg.clone();
        candidate
            .memory
            .embedding
            .providers
            .retain(|p| p.id != params.id);

        // Save to file BEFORE the credential goes away. The other order leaves
        // a configured provider whose key has been deleted — a broken provider
        // the operator never asked for. This order can only leave an orphan
        // credential, which is inert.
        if let Err(e) = candidate.save_embedding_provider_removal(&params.id) {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save config: {e}"),
            );
        }
        *cfg = candidate;
        let publication = publish_saved(&cfg, &vault);

        // The credential is now an orphan: it can no longer be loaded, but it
        // is still a live secret until it is deleted. A vault failure here
        // has to reach the caller instead of being logged and forgotten.
        if let Err(e) = vault.delete_secret(&vault_key(&params.id)) {
            warn!(provider = %params.id, error = %e, "Failed to delete embedding API key from vault");
            credential_cleanup_error = Some(e.to_string());
        }
        if let Err(error) = publication {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }
    }

    let mut payload = serde_json::json!({ "success": true });
    if let Some(err) = credential_cleanup_error {
        payload["credential_cleanup"] = serde_json::json!(format!("failed: {err}"));
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        EMBEDDING_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "removed",
            "provider_id": params.id,
        }),
    ));

    JsonRpcResponse::success(request.id, payload)
}

/// Set a provider as active.
///
/// Multi-dimension vector columns allow different providers to coexist,
/// so switching providers does not require clearing the vector store.
pub async fn handle_set_active(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    set_active(request, config, event_bus, None).await
}

pub async fn handle_set_active_with_vault(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    set_active(request, config, event_bus, Some(vault)).await
}

async fn set_active(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Option<Arc<SharedTokenManager>>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        id: String,
    }

    let params: Params = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    {
        let mut cfg = config.write().await;

        // Check if provider exists and is verified
        match cfg
            .memory
            .embedding
            .providers
            .iter()
            .find(|p| p.id == params.id)
        {
            Some(provider) => {
                if !provider.enabled {
                    return JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        format!(
                            "Provider '{}' must be enabled before being set as default",
                            params.id
                        ),
                    );
                }
                if !provider.verified {
                    return JsonRpcResponse::error(
                        request.id,
                        INVALID_PARAMS,
                        format!(
                            "Provider '{}' must pass a connection test before being set as default",
                            params.id
                        ),
                    );
                }
            }
            None => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("Embedding provider '{}' not found", params.id),
                );
            }
        }

        let mut candidate = cfg.clone();
        candidate.memory.embedding.active_provider_id = params.id.clone();
        if let Err(error) = save_config(&candidate) {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save config: {error}"),
            );
        }
        *cfg = candidate;
        if let Some(vault) = vault {
            if let Err(error) = publish_saved(&cfg, &vault) {
                return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
            }
        }
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        EMBEDDING_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "set_active",
            "provider_id": params.id,
        }),
    ));

    JsonRpcResponse::success(request.id, serde_json::json!({ "success": true }))
}

/// Test an embedding provider's connectivity.
///
/// Creates a temporary `RemoteEmbeddingProvider` from the provided config and
/// calls `test_connection()` (embeds the word "test" and checks dimension match).
pub async fn handle_test(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        /// Either a full config to test, or an id of an existing provider
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        config: Option<EmbeddingProviderConfig>,
    }

    let params: Params = match super::parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let verify_saved = params.config.is_none();
    let mut admission = None;
    let capture = |id: &str| {
        vault
            .embedding_source()?
            .map(|source| source.probe_target(id))
            .transpose()
    };
    let unavailable = || {
        JsonRpcResponse::error(
            request.id.clone(),
            INVALID_PARAMS,
            "Embedding provider unavailable",
        )
    };
    let provider_config = if let Some(mut draft) = params.config {
        if draft
            .api_key
            .as_deref()
            .is_none_or(|key| key.trim().is_empty())
        {
            draft.api_key = None;
            let saved = config.read().await;
            let draft_origin = url::Url::parse(&draft.api_base)
                .ok()
                .map(|url| url.origin());
            if saved.memory.embedding.providers.iter().any(|provider| {
                provider.id == draft.id
                    && url::Url::parse(&provider.api_base)
                        .is_ok_and(|url| Some(url.origin()) == draft_origin)
            }) {
                match capture(&draft.id) {
                    Ok(Some((target, lease)))
                        if url::Url::parse(&target.api_base)
                            .is_ok_and(|url| Some(url.origin()) == draft_origin) =>
                    {
                        admission = lease;
                        draft.api_key = target.api_key;
                    }
                    Ok(None) => draft.api_key = resolve_api_key(&draft.id, &vault),
                    _ => return unavailable(),
                }
            }
        }
        draft
    } else if let Some(id) = params.id {
        let cfg = config.read().await;
        match cfg.memory.embedding.providers.iter().find(|p| p.id == id) {
            Some(p) => match capture(&id) {
                Ok(Some((target, lease))) => {
                    admission = lease;
                    target
                }
                Ok(None) => {
                    let mut clone = p.clone();
                    clone.api_key = effective_api_key(p, &vault);
                    clone
                }
                Err(_) => return unavailable(),
            },
            None => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("Embedding provider '{id}' not found"),
                )
            }
        }
    } else {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Either 'id' or 'config' must be provided",
        );
    };

    // Create a temporary provider and test connectivity
    let provider = match RemoteEmbeddingProvider::from_config(&provider_config) {
        Ok(p) => p,
        Err(e) => {
            return JsonRpcResponse::success(
                request.id,
                serde_json::json!({
                    "success": false,
                    "message": format!("Failed to create provider: {}", e),
                }),
            )
        }
    };

    let provider = match admission.clone() {
        Some(lease) => provider.with_admission(move || lease.begin().map(Some)),
        None => provider,
    };
    match provider.test_connection().await {
        Ok(()) => {
            if verify_saved {
                let mut cfg = config.write().await;
                if admission
                    .as_ref()
                    .is_some_and(|lease| lease.admit().is_err())
                {
                    return unavailable();
                }
                let mut candidate = cfg.clone();
                if let Some(p) = candidate.memory.embedding.providers.iter_mut().find(|p| {
                    !p.verified
                        && p.name == provider_config.name
                        && p.enabled == provider_config.enabled
                        && p.models == provider_config.models
                        && p.preset == provider_config.preset
                        && same_embedding_inputs(
                            p,
                            effective_api_key(p, &vault).as_deref(),
                            &provider_config,
                        )
                }) {
                    p.verified = true;
                    if let Err(error) = save_config(&candidate) {
                        tracing::error!(%error, "Failed to save config after embedding test");
                        return JsonRpcResponse::error(
                            request.id,
                            INTERNAL_ERROR,
                            "Could not persist embedding provider verification",
                        );
                    }
                    *cfg = candidate;
                    if let Err(error) = publish_saved(&cfg, &vault) {
                        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
                    }
                }
            }

            JsonRpcResponse::success(
                request.id,
                serde_json::json!({
                    "success": true,
                    "message": format!(
                        "Connection successful — model '{}', {} dimensions",
                        provider_config.default_model(), provider_config.dimensions
                    ),
                }),
            )
        }
        Err(error) => {
            let mut detail = error.to_string();
            if let Some(key) = provider_config
                .api_key
                .as_deref()
                .filter(|key| !key.is_empty())
            {
                detail = detail.replace(key, "[redacted]");
            }
            JsonRpcResponse::success(
                request.id,
                serde_json::json!({
                    "success": false,
                    "message": format!("Connection test failed: {detail}"),
                }),
            )
        }
    }
}
/// Return preset embedding provider configurations.
pub async fn handle_presets(request: JsonRpcRequest) -> JsonRpcResponse {
    let presets = vec![
        serde_json::json!({
            "preset": "silicon_flow",
            "id": "siliconflow",
            "name": "SiliconFlow",
            "api_base": "https://api.siliconflow.cn/v1",
            "api_key_env": null,
            "model": "BAAI/bge-m3",
            "dimensions": 1024
        }),
        serde_json::json!({
            "preset": "open_ai",
            "id": "openai",
            "name": "OpenAI",
            "api_base": "https://api.openai.com/v1",
            "api_key_env": null,
            "model": "text-embedding-3-small",
            "dimensions": 1536
        }),
        serde_json::json!({
            "preset": "ollama",
            "id": "ollama",
            "name": "Ollama",
            "api_base": "http://localhost:11434/v1",
            "api_key_env": null,
            "model": "nomic-embed-text",
            "dimensions": 768
        }),
        serde_json::json!({
            "preset": "jina",
            "id": "jina",
            "name": "Jina",
            "api_base": "https://api.jina.ai/v1",
            "api_key_env": null,
            "model": "jina-embeddings-v3",
            "dimensions": 1024
        }),
        serde_json::json!({
            "preset": "mistral",
            "id": "mistral",
            "name": "Mistral",
            "api_base": "https://api.mistral.ai/v1",
            "api_key_env": null,
            "model": "mistral-embed",
            "dimensions": 1024
        }),
    ];

    JsonRpcResponse::success(request.id, serde_json::json!(presets))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::protocol::JsonRpcRequest;

    /// Returns the scratch guard alongside the vault — the manager writes a
    /// real `.vault` (plus its lock) at the path it is handed, so the directory
    /// needs an owner in the caller's frame.
    fn test_vault() -> (tempfile::TempDir, Arc<SharedTokenManager>) {
        use crate::gateway::security::SecurityStore;
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let (scratch, dir) = crate::utils::scratch::scratch_root();
        std::fs::create_dir_all(&dir).unwrap();
        (
            scratch,
            Arc::new(SharedTokenManager::new(store, dir.join("test.vault"))),
        )
    }

    /// Build a Config with siliconflow added and set as active
    fn config_with_siliconflow() -> Config {
        use crate::config::types::memory::EmbeddingProviderConfig;
        let mut cfg = Config::default();
        cfg.memory
            .embedding
            .providers
            .push(EmbeddingProviderConfig::siliconflow());
        cfg.memory.embedding.active_provider_id = "siliconflow".to_string();
        cfg
    }

    async fn lifetime_fixture(
        vault: &Arc<SharedTokenManager>,
    ) -> (
        wiremock::MockServer,
        EmbeddingSettings,
        Arc<EmbeddingManager>,
    ) {
        use wiremock::{Mock, MockServer, ResponseTemplate};
        let endpoint = MockServer::start().await;
        Mock::given(wiremock::matchers::method("POST"))
            .respond_with(ResponseTemplate::new(200).set_body_json(serde_json::json!({
                "data": [{ "index": 0, "embedding": [1.0, 0.0] }]
            })))
            .mount(&endpoint)
            .await;
        let mut provider = EmbeddingProviderConfig::ollama();
        provider.api_base = endpoint.uri();
        provider.dimensions = 2;
        let settings = EmbeddingSettings {
            active_provider_id: provider.id.clone(),
            providers: vec![provider, EmbeddingProviderConfig::openai()],
        };
        let facade = crate::capability::zahir_facade::ZahirFacade::new(
            Default::default(),
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        );
        let manager = EmbeddingManager::mounted(settings.clone(), facade, vault).unwrap();
        manager.init().await.unwrap();
        (endpoint, settings, manager)
    }

    #[tokio::test]
    async fn embedding_same_id_restart() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let (endpoint, mut settings, manager) = lifetime_fixture(&vault).await;
        let old_saved = manager.saved_lease(&settings.providers[0].id).unwrap();
        let retained = manager.saved_lease(&settings.providers[1].id).unwrap();
        let cached = manager.require_active_provider().await.unwrap();
        let old_runtime = Arc::as_ptr(&cached).cast::<()>();
        settings.providers[0].models = vec!["replacement".into()];
        manager.update_settings(settings.clone()).await;
        assert!(old_saved.admit().is_err());
        retained.admit().unwrap();
        let live = manager.active_snapshot().await.unwrap();
        let current_runtime = Arc::as_ptr(&live.embedder).cast::<()>();
        assert_eq!(old_runtime, current_runtime);
        let status = project_runtime_status(
            &settings,
            &vault,
            live.config.as_deref(),
            Some(live.embedder.provider_id()),
        );
        assert_eq!(status.state, EmbeddingRuntimeState::RestartRequired);
        cached.embed("pending").await.unwrap();
        manager.init().await.unwrap();
        let live = manager.active_snapshot().await.unwrap();
        let restarted_runtime = Arc::as_ptr(&live.embedder).cast::<()>();
        assert_ne!(old_runtime, restarted_runtime);
        let status = project_runtime_status(
            &settings,
            &vault,
            live.config.as_deref(),
            Some(live.embedder.provider_id()),
        );
        assert_eq!(status.state, EmbeddingRuntimeState::Ready);
        assert!(cached.embed("stale").await.is_err());
        assert_eq!(endpoint.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn restart_rejects_old_runtime() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let (endpoint, settings, manager) = lifetime_fixture(&vault).await;
        let saved = manager.saved_lease(&settings.active_provider_id).unwrap();
        let old_runtime = manager.require_active_provider().await.unwrap();
        manager.stop();
        assert!(manager.require_active_provider().await.is_err());
        assert!(saved.begin().is_ok());
        assert!(old_runtime.embed("stopped").await.is_err());
        manager.init().await.unwrap();
        assert!(saved.begin().is_ok());
        assert!(old_runtime.embed("stale").await.is_err());
        let current = manager.require_active_provider().await.unwrap();
        current.embed("restarted").await.unwrap();
        assert_eq!(endpoint.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn embedding_revoked_while_pending() {
        for delete in [false, true] {
            let (_scratch, vault) = test_vault();
            vault.generate_token().unwrap();
            let (endpoint, mut settings, manager) = lifetime_fixture(&vault).await;
            let cached = manager.require_active_provider().await.unwrap();
            settings.active_provider_id = "openai".into();
            manager.update_settings(settings.clone()).await;
            cached.embed("authorized").await.unwrap();
            if delete {
                settings.providers.remove(0);
            } else {
                settings.providers[0].enabled = false;
            }
            manager.update_settings(settings.clone()).await;
            assert!(manager.saved_lease(cached.provider_id()).is_err());
            let _ = cached.embed_batch(&["blocked"]).await;
            let new_calls = endpoint.received_requests().await.unwrap().len() - 1;
            assert_eq!(new_calls, 0);
            assert!(manager.require_active_provider().await.is_err());
            assert!(manager.active_snapshot().await.is_none());
            let status = project_runtime_status(&settings, &vault, None, None);
            assert_eq!(status.state, EmbeddingRuntimeState::RestartRequired);
            settings.providers.clear();
            manager.update_settings(settings.clone()).await;
            let status = project_runtime_status(&settings, &vault, None, None);
            assert_eq!(status.state, EmbeddingRuntimeState::Unavailable);
        }
    }

    #[tokio::test]
    async fn embedding_credential_removal_fences_pending_runtime() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let id = EmbeddingProviderConfig::ollama().id;
        let key = vault_key(&id);
        vault.store_secret(&key, "original").unwrap();
        let (endpoint, settings, manager) = lifetime_fixture(&vault).await;
        let cached = manager.require_active_provider().await.unwrap();
        let saved = manager.saved_lease(&id).unwrap();
        vault.store_secret(&key, "replacement").unwrap();
        assert!(saved.admit().is_err());
        let live = manager.active_snapshot().await.unwrap();
        let status = project_runtime_status(&settings, &vault, live.config.as_deref(), Some(&id));
        assert_eq!(status.state, EmbeddingRuntimeState::RestartRequired);
        cached.embed("pending").await.unwrap();
        vault.delete_secret(&key).unwrap();
        assert!(manager.require_active_provider().await.is_err());
        assert!(cached.embed("revoked").await.is_err());
        assert_eq!(endpoint.received_requests().await.unwrap().len(), 1);
    }

    #[tokio::test]
    async fn embedding_revocation_stops_later_http_waves() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let (endpoint, mut settings, manager) = lifetime_fixture(&vault).await;
        settings.providers[0].batch_size = 1;
        manager.reconcile(&settings).unwrap();
        manager.init().await.unwrap();
        let cached = manager.require_active_provider().await.unwrap();
        endpoint.reset().await;
        wiremock::Mock::given(wiremock::matchers::method("POST"))
            .respond_with(move |_: &wiremock::Request| {
                manager.stop();
                wiremock::ResponseTemplate::new(200).set_body_json(serde_json::json!({
                    "data": [{ "index": 0, "embedding": [1.0, 0.0] }]
                }))
            })
            .mount(&endpoint)
            .await;
        let result = cached.embed_batch(&["a", "b", "c", "d", "e"]).await;
        assert!(result.is_err());
        assert!((1..=4).contains(&endpoint.received_requests().await.unwrap().len()));
    }

    #[tokio::test]
    async fn embedding_switch_and_failed_reconciliation_fence_old_handles() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let (endpoint, mut settings, manager) = lifetime_fixture(&vault).await;
        let old = manager.require_active_provider().await.unwrap();
        let mut second = settings.providers[0].clone();
        second.id = "second".into();
        settings.providers.push(second.clone());
        manager.reconcile(&settings).unwrap();
        manager.switch_provider("second").await.unwrap();
        assert!(old.embed("stale").await.is_err());
        let current = manager.require_active_provider().await.unwrap();
        current.embed("admitted").await.unwrap();
        let saved = manager.saved_lease("second").unwrap();
        settings.providers.push(settings.providers[0].clone());
        settings.providers[2].enabled = false;
        assert!(manager.reconcile(&settings).is_err());
        assert!(saved.admit().is_err());
        assert!(current.embed("disabled").await.is_err());
        assert_eq!(endpoint.received_requests().await.unwrap().len(), 1);
    }

    #[test]
    fn runtime_status_tracks_resolved_provider_and_effective_changes() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let mut settings = config_with_siliconflow().memory.embedding;
        settings.active_provider_id = "auto".into();
        let stored = settings.providers.last_mut().unwrap();
        stored.verified = true;
        vault
            .store_secret("embed:siliconflow", "runtime-key")
            .unwrap();
        let mut live = stored.clone();
        live.api_key = Some("runtime-key".into());
        stored.name = "Display name only".into();

        let ready = serde_json::to_value(project_runtime_status(
            &settings,
            &vault,
            Some(&live),
            Some(&live.id),
        ))
        .unwrap();
        assert_eq!(
            ready,
            serde_json::json!({
                "saved_selector": "auto",
                "desired_provider_id": "siliconflow",
                "live_provider_id": "siliconflow",
                "state": "ready",
            })
        );

        type Change = fn(&mut EmbeddingProviderConfig);
        let changes: [(&str, Change); 7] = [
            ("network policy", |p| p.preset = EmbeddingPreset::Ollama),
            ("model", |p| p.models = vec!["different-model".into()]),
            ("dimensions", |p| p.dimensions += 1),
            ("endpoint", |p| {
                p.api_base = "https://other.example/v1".into()
            }),
            ("timeout", |p| p.timeout_ms += 1),
            ("max input", |p| p.max_input_chars += 1),
            ("disabled", |p| p.enabled = false),
        ];
        for (field, change) in changes {
            let mut edited = settings.clone();
            change(edited.providers.last_mut().unwrap());
            let status = project_runtime_status(&edited, &vault, Some(&live), Some(&live.id));
            assert_eq!(
                status.state,
                EmbeddingRuntimeState::RestartRequired,
                "{field}"
            );
        }

        vault
            .store_secret("embed:siliconflow", "replacement")
            .unwrap();
        let changed_key = project_runtime_status(&settings, &vault, Some(&live), Some(&live.id));
        assert_eq!(changed_key.state, EmbeddingRuntimeState::RestartRequired);

        settings.providers.clear();
        let removed = project_runtime_status(&settings, &vault, Some(&live), Some(&live.id));
        assert_eq!(removed.state, EmbeddingRuntimeState::RestartRequired);
        let unavailable = project_runtime_status(&settings, &vault, None, None);
        assert_eq!(unavailable.state, EmbeddingRuntimeState::Unavailable);
    }

    #[test]
    fn embedding_config_write_failure_restores_the_previous_vault_entry() {
        let (_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        vault.store_secret("embed:siliconflow", "old-key").unwrap();
        let mut config = config_with_siliconflow();
        let mut candidate = config.clone();
        candidate.memory.embedding.providers.clear();
        let result = commit_embedding_config(
            &mut config,
            candidate.clone(),
            "siliconflow",
            Some("new-key"),
            &vault,
            |_| Err("fixture write error".into()),
        );
        assert_eq!(
            result.unwrap_err(),
            "Failed to save config: fixture write error"
        );
        assert_eq!(
            resolve_api_key("siliconflow", &vault).as_deref(),
            Some("old-key")
        );
        assert_eq!(config.memory.embedding.providers.len(), 1);
        assert!(commit_embedding_config(
            &mut config,
            candidate,
            "new-provider",
            Some("new-key"),
            &vault,
            |_| Err("fixture write error".into()),
        )
        .is_err());
        assert!(resolve_api_key("new-provider", &vault).is_none());
    }

    #[tokio::test]
    async fn set_active_rejects_a_verified_but_disabled_provider() {
        let mut config = config_with_siliconflow();
        config.memory.embedding.active_provider_id = "auto".into();
        let mut disabled = EmbeddingProviderConfig::siliconflow();
        disabled.id = "disabled".into();
        disabled.verified = true;
        disabled.enabled = false;
        config.memory.embedding.providers.push(disabled);
        let config = Arc::new(RwLock::new(config));
        let request = JsonRpcRequest::with_id(
            "embedding_providers.setActive",
            Some(serde_json::json!({ "id": "disabled" })),
            serde_json::json!(1),
        );
        let response =
            handle_set_active(request, config.clone(), Arc::new(GatewayEventBus::new())).await;
        assert_eq!(response.error.unwrap().code, INVALID_PARAMS);
        assert_eq!(
            config.read().await.memory.embedding.active_provider_id,
            "auto"
        );
    }

    #[tokio::test]
    async fn test_handle_list_empty_default() {
        let config = Arc::new(RwLock::new(Config::default()));
        let (_vault_scratch, vault) = test_vault();
        let request =
            JsonRpcRequest::with_id("embedding_providers.list", None, serde_json::json!(1));
        let response = handle_list(request, config, vault).await;
        assert!(response.is_success());

        let result = response.result.unwrap();
        let providers = result.as_array().unwrap();
        assert_eq!(providers.len(), 0);
    }

    #[tokio::test]
    async fn test_handle_list_with_provider() {
        let config = Arc::new(RwLock::new(config_with_siliconflow()));
        let (_vault_scratch, vault) = test_vault();
        let request =
            JsonRpcRequest::with_id("embedding_providers.list", None, serde_json::json!(1));
        let response = handle_list(request, config, vault).await;
        assert!(response.is_success());

        let result = response.result.unwrap();
        let providers = result.as_array().unwrap();
        assert_eq!(providers.len(), 1);
        let first = &providers[0];
        assert_eq!(first["id"].as_str().unwrap(), "siliconflow");
        assert!(first["is_active"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_handle_get_found() {
        let config = Arc::new(RwLock::new(config_with_siliconflow()));
        let (_vault_scratch, vault) = test_vault();
        let request = JsonRpcRequest::with_id(
            "embedding_providers.get",
            Some(serde_json::json!({ "id": "siliconflow" })),
            serde_json::json!(1),
        );
        let response = handle_get(request, config, vault).await;
        assert!(response.is_success());
        let result = response.result.unwrap();
        assert_eq!(result["id"].as_str().unwrap(), "siliconflow");
        assert!(result["is_active"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_handle_get_not_found() {
        let config = Arc::new(RwLock::new(Config::default()));
        let (_vault_scratch, vault) = test_vault();
        let request = JsonRpcRequest::with_id(
            "embedding_providers.get",
            Some(serde_json::json!({ "id": "nonexistent" })),
            serde_json::json!(1),
        );
        let response = handle_get(request, config, vault).await;
        assert!(response.is_error());
    }

    #[tokio::test]
    async fn stored_embedding_probe_verifies_the_live_vault_credential() {
        use serde_json::json;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let home = tempfile::tempdir().unwrap();
        let _home = crate::utils::paths::AlephHomeEnvGuard::acquire_and_set(home.path());
        let (_vault_scratch, vault) = test_vault();
        vault.generate_token().unwrap();
        let endpoint = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .and(header("Authorization", "Bearer embedding-fixture"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [1.0, 0.0, 0.0]}]
            })))
            .expect(3)
            .mount(&endpoint)
            .await;
        let other_endpoint = MockServer::start().await;
        Mock::given(method("POST"))
            .and(path("/v1/embeddings"))
            .respond_with(ResponseTemplate::new(200).set_body_json(json!({
                "data": [{"index": 0, "embedding": [1.0, 0.0, 0.0]}]
            })))
            .expect(1)
            .mount(&other_endpoint)
            .await;
        vault
            .store_secret(&vault_key("siliconflow"), "embedding-fixture")
            .unwrap();
        let mut config = config_with_siliconflow();
        let provider = &mut config.memory.embedding.providers[0];
        provider.preset = EmbeddingPreset::Ollama;
        provider.api_base = endpoint.uri();
        provider.dimensions = 3;
        assert!(provider.api_key.is_none());
        let mut draft = provider.clone();
        let facade = crate::capability::zahir_facade::ZahirFacade::new(
            Default::default(),
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        );
        let source =
            EmbeddingManager::mounted(config.memory.embedding.clone(), facade, &vault).unwrap();
        let saved_lease = source.saved_lease("siliconflow").unwrap();
        let config = Arc::new(RwLock::new(config));
        let run = |params| {
            handle_test(
                JsonRpcRequest::with_id("embedding_providers.test", Some(params), json!(1)),
                config.clone(),
                vault.clone(),
            )
        };

        draft.models = vec!["another-model".to_string()];
        let same_origin = run(json!({"config": draft})).await;
        assert_eq!(same_origin.result.unwrap()["success"], true);
        assert!(!config.read().await.memory.embedding.providers[0].verified);

        draft.api_base = other_endpoint.uri();
        let other_origin = run(json!({"config": draft})).await;
        assert_eq!(other_origin.result.unwrap()["success"], true);
        let requests = other_endpoint.received_requests().await.unwrap();
        assert_eq!(requests.len(), 1);
        assert!(!requests[0].headers.contains_key("authorization"));
        assert!(!config.read().await.memory.embedding.providers[0].verified);

        let config_path = home.path().join("config.toml");
        std::fs::create_dir(&config_path).unwrap();
        let save_failure = run(json!({"id": "siliconflow"})).await;
        assert!(save_failure.is_error());
        saved_lease.admit().unwrap();
        assert!(!config.read().await.memory.embedding.providers[0].verified);
        std::fs::remove_dir(&config_path).unwrap();

        let response = run(json!({"id": "siliconflow"})).await;
        assert!(saved_lease.admit().is_err());
        source.saved_lease("siliconflow").unwrap().admit().unwrap();
        assert!(source.require_active_provider().await.is_err());
        assert_eq!(response.result.unwrap()["success"], true);
        assert!(config.read().await.memory.embedding.providers[0].verified);
        let saved = std::fs::read_to_string(config_path).unwrap();
        assert!(saved.contains("verified = true"));
        assert!(!saved.contains("embedding-fixture"));
    }

    #[tokio::test]
    async fn test_handle_remove_rejects_active() {
        let config = Arc::new(RwLock::new(config_with_siliconflow()));
        let event_bus = Arc::new(GatewayEventBus::new());
        let (_vault_scratch, vault) = test_vault();
        let request = JsonRpcRequest::with_id(
            "embedding_providers.remove",
            Some(serde_json::json!({ "id": "siliconflow" })),
            serde_json::json!(1),
        );
        let response = handle_remove(request, config, event_bus, vault).await;
        assert!(response.is_error());
    }
}
