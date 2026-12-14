use crate::config::types::generation::presets::{generation_metadata, PRESETS};
use crate::config::Config;
use crate::gateway::event_bus::{GatewayEventBus, TopicEvent};
use crate::gateway::handlers::generation_providers::helpers::{
    default_modalities, find_provider_type, get_typed_provider_map, get_typed_provider_map_mut,
    parse_generation_type, provider_exists,
};
use crate::gateway::handlers::generation_providers::wire::{
    config_from_wire, modality_str, provider_row,
};
use crate::gateway::handlers::generation_providers::{
    build_generation_provider_for_persistence, resolve_api_key, save_config, vault_key,
    TestConnectionResult,
};
use crate::gateway::handlers::parse_params;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::security::SharedTokenManager;
use crate::generation::probe::openai_voice_default_base_url;
use crate::generation::providers::canonical_provider_type;
use crate::generation::{GenerationProviderRegistry, GenerationType};
use crate::sync_primitives::Arc;
use aleph_protocol::providers::{
    GenerationPresetRow, GenerationProviderConfigJson, GenerationProviderRow,
};
use serde::Deserialize;
use tokio::sync::RwLock;
use tracing::{error, warn};

/// Topic every generation-provider config change is published on (a
/// [`TopicEvent`]; `data` = `{action, provider[, generation_type]}`). Read by
/// boot's registry hot-reload listener (`agent_init/generation_init.rs`,
/// which matches the top-level `topic` only). Operator-only on the event
/// plane: `event_visibility::classify` names it, so the raw-producer census
/// sees every publish site.
pub const GENERATION_PROVIDERS_CHANGED_TOPIC: &str = "config.generation.providers.changed";

/// Shared by all management transports. The config write guard serializes
/// preparation, persistence and live publication with event reconciliation.
#[derive(Clone)]
pub struct GenerationWriter {
    pub(super) vault: Arc<SharedTokenManager>,
    pub(super) registry: Option<Arc<crate::sync_primitives::RwLock<GenerationProviderRegistry>>>,
}

impl GenerationWriter {
    pub fn new(
        vault: Arc<SharedTokenManager>,
        registry: Arc<crate::sync_primitives::RwLock<GenerationProviderRegistry>>,
    ) -> Self {
        Self {
            vault,
            registry: Some(registry),
        }
    }

    fn save(
        &self,
        current: &mut Config,
        mut next: Config,
        edited: Option<(&str, &str)>,
    ) -> Result<(), String> {
        let mut prepared = self
            .registry
            .as_ref()
            .map(|registry| {
                GenerationProviderRegistry::preview(registry, &next.generation, &self.vault)
            })
            .transpose()?;
        let secret = edited.and_then(|(kind, name)| {
            get_typed_provider_map_mut(&mut next.generation, kind)
                .get_mut(name)?
                .api_key
                .take()
                .map(|key| {
                    if let Some(update) = prepared.as_mut() {
                        update.expect_stored_key(name, &key);
                    }
                    (vault_key(name), key)
                })
        });
        let receipt = self
            .vault
            .store_secret_batch_with_receipt(secret.as_slice())
            .map_err(|_| "Failed to store generation credential")?;
        if let Err(error) = save_config(&next) {
            if self.vault.rollback_secret_batch(receipt).is_err() {
                if let Some(registry) = &self.registry {
                    let _ = GenerationProviderRegistry::reconcile(
                        registry,
                        &current.generation,
                        &self.vault,
                        false,
                    );
                }
                return Err("Generation config save and credential rollback failed".into());
            }
            return Err(format!("Failed to save config: {error}"));
        }
        *current = next;
        if let (Some(update), Some(registry)) = (prepared, &self.registry) {
            update
                .commit(registry, &self.vault)
                .map_err(|_| "Generation configuration saved but not applied")?;
        }
        Ok(())
    }
}

impl From<Arc<GenerationWriter>> for GenerationWriter {
    fn from(writer: Arc<GenerationWriter>) -> Self {
        (*writer).clone()
    }
}

// Preserve the original vault-only handler API for standalone callers.
impl From<Arc<SharedTokenManager>> for GenerationWriter {
    fn from(vault: Arc<SharedTokenManager>) -> Self {
        Self {
            vault,
            registry: None,
        }
    }
}

/// List all generation providers
pub async fn handle_list(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let cfg = config.read().await;

    let mut rows: Vec<GenerationProviderRow> = cfg
        .generation
        .merged_providers()
        .into_iter()
        .map(|(name, provider_config, gen_type)| {
            let is_default_for = default_modalities(&cfg.generation, &name);
            let has_api_key = resolve_api_key(&name, &vault).is_some();
            provider_row(
                name,
                &provider_config,
                &is_default_for,
                gen_type,
                has_api_key,
            )
        })
        .collect();

    // Sort by name for consistent ordering
    rows.sort_by(|a, b| a.name.cmp(&b.name));

    match serde_json::to_value(&rows) {
        Ok(v) => JsonRpcResponse::success(request.id, v),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to serialize providers: {e}"),
        ),
    }
}

/// Get a specific generation provider
pub async fn handle_get(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    #[derive(Deserialize)]
    struct Params {
        name: String,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let cfg = config.read().await;

    // Find provider across all typed maps and legacy
    let found = cfg
        .generation
        .merged_providers()
        .into_iter()
        .find(|(name, _, _)| name == &params.name);

    match found {
        Some((name, provider_config, gen_type)) => {
            let is_default_for = default_modalities(&cfg.generation, &name);
            let has_api_key = resolve_api_key(&name, &vault).is_some();
            let row = provider_row(
                name,
                &provider_config,
                &is_default_for,
                gen_type,
                has_api_key,
            );
            match serde_json::to_value(&row) {
                Ok(v) => JsonRpcResponse::success(request.id, v),
                Err(e) => JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    format!("Failed to serialize provider: {e}"),
                ),
            }
        }
        None => JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("Provider '{}' not found", params.name),
        ),
    }
}

/// Create a new generation provider
pub async fn handle_create(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    writer: impl Into<GenerationWriter>,
) -> JsonRpcResponse {
    let writer = writer.into();
    #[derive(Deserialize)]
    struct Params {
        name: String,
        config: GenerationProviderConfigJson,
        #[serde(default)]
        generation_type: Option<String>,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let incoming = config_from_wire(params.config);

    // Determine generation type from explicit param or capabilities
    let gen_type_str = params
        .generation_type
        .as_deref()
        .or_else(|| incoming.capabilities.first().copied().map(modality_str))
        .unwrap_or("image");
    let gen_type = parse_generation_type(gen_type_str);

    {
        let mut cfg = config.write().await;

        // Check if provider already exists in any map
        if provider_exists(&cfg.generation, &params.name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Provider '{}' already exists", params.name),
            );
        }

        let mut provider_config = build_generation_provider_for_persistence(
            &params.name,
            incoming,
            &cfg.presets_override.generation,
            // Create: nothing stored yet, so there is nothing to preserve.
            None,
        );

        // Set capabilities from generation type
        provider_config.capabilities = vec![gen_type];

        // Validate provider config
        if let Err(e) = provider_config.validate(&params.name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Validation failed: {e}"),
            );
        }

        let mut next = cfg.clone();
        get_typed_provider_map_mut(&mut next.generation, gen_type_str)
            .insert(params.name.clone(), provider_config);
        if let Err(error) = writer.save(&mut cfg, next, Some((gen_type_str, &params.name))) {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        GENERATION_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "created",
            "provider": params.name,
        }),
    ));

    JsonRpcResponse::success(request.id, serde_json::json!({ "success": true }))
}

/// Update an existing generation provider
pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    writer: impl Into<GenerationWriter>,
) -> JsonRpcResponse {
    let writer = writer.into();
    #[derive(Deserialize)]
    struct Params {
        name: String,
        config: GenerationProviderConfigJson,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let incoming = config_from_wire(params.config);

    {
        let mut cfg = config.write().await;

        // Find which typed map contains the provider
        let gen_type_str = match find_provider_type(&cfg.generation, &params.name) {
            Some(t) => t,
            None => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("Provider '{}' not found", params.name),
                );
            }
        };

        // The stored entry, read before the mutable borrow. Everything the
        // wire type cannot express lives only here.
        let prior = get_typed_provider_map(&cfg.generation, &gen_type_str)
            .get(&params.name)
            .cloned();

        let mut provider_config = build_generation_provider_for_persistence(
            &params.name,
            incoming,
            &cfg.presets_override.generation,
            prior.as_ref(),
        );
        if gen_type_str != "legacy" {
            provider_config.capabilities = vec![parse_generation_type(&gen_type_str)];
        }

        // Validate provider config
        if let Err(e) = provider_config.validate(&params.name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Validation failed: {e}"),
            );
        }

        let mut next = cfg.clone();
        provider_config.verified = false;
        get_typed_provider_map_mut(&mut next.generation, &gen_type_str)
            .insert(params.name.clone(), provider_config);
        if let Err(error) = writer.save(&mut cfg, next, Some((&gen_type_str, &params.name))) {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        GENERATION_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "updated",
            "provider": params.name,
        }),
    ));

    JsonRpcResponse::success(request.id, serde_json::json!({ "success": true }))
}

/// Delete a generation provider
pub async fn handle_delete(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    writer: impl Into<GenerationWriter>,
) -> JsonRpcResponse {
    let writer = writer.into();
    #[derive(Deserialize)]
    struct Params {
        name: String,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Set when the provider is gone from the config but its credential is
    // still in the vault — the delete succeeded, the cleanup did not.
    let mut credential_cleanup_error: Option<String> = None;

    {
        let mut cfg = config.write().await;

        if !provider_exists(&cfg.generation, &params.name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Provider '{}' not found", params.name),
            );
        }

        let default_for = default_modalities(&cfg.generation, &params.name)
            .into_iter()
            .map(modality_str)
            .collect::<Vec<_>>();

        if !default_for.is_empty() {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!(
                    "Cannot delete provider '{}': it is set as default for {}",
                    params.name,
                    default_for.join(", ")
                ),
            );
        }

        // One primary owns one credential. Remove every fallback, including
        // shadowed legacy entries, before preparing the replacement registry.
        let mut next_cfg = cfg.clone();
        let generation = &mut next_cfg.generation;
        for providers in [
            &mut generation.image_providers,
            &mut generation.video_providers,
            &mut generation.speech_providers,
            &mut generation.audio_providers,
            &mut generation.transcription_providers,
            &mut generation.providers,
        ] {
            providers.remove(&params.name);
        }

        if let Err(error) = writer.save(&mut cfg, next_cfg, None) {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }

        // The config no longer names the provider, so the vault entry is now
        // an orphan: it can no longer be loaded, but it is still a live
        // credential until it is deleted. The delete can fail on its own (a
        // vault I/O error), and that failure has to reach the caller —
        // reporting plain success is what makes the leftover secret
        // invisible.
        if let Err(e) = writer.vault.delete_secret(&vault_key(&params.name)) {
            warn!(provider = %params.name, error = %e, "Failed to delete generation API key from vault");
            credential_cleanup_error = Some(e.to_string());
        }
    }

    let mut payload = serde_json::json!({ "success": true });
    if let Some(err) = credential_cleanup_error {
        payload["credential_cleanup"] = serde_json::json!(format!("failed: {err}"));
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        GENERATION_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "deleted",
            "provider": params.name,
        }),
    ));

    JsonRpcResponse::success(request.id, payload)
}

/// Set default provider for a generation type
pub async fn handle_set_default(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    writer: impl Into<GenerationWriter>,
) -> JsonRpcResponse {
    let writer = writer.into();
    #[derive(Deserialize)]
    struct Params {
        name: String,
        generation_type: GenerationType,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    {
        let mut cfg = config.write().await;

        // Find provider across all typed maps
        let gen_type_str = match find_provider_type(&cfg.generation, &params.name) {
            Some(t) => t,
            None => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("Provider '{}' not found", params.name),
                );
            }
        };

        let provider_config =
            match get_typed_provider_map(&cfg.generation, &gen_type_str).get(&params.name) {
                Some(c) => c,
                None => {
                    return JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        format!("Provider '{}' disappeared unexpectedly", params.name),
                    );
                }
            };

        if !provider_config.verified {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!(
                    "Provider '{}' must pass a connection test before being set as default",
                    params.name
                ),
            );
        }

        // The registration and the actual adapter must both support the modality.
        let supports_modality = if gen_type_str == "legacy" {
            let mut provider = provider_config.clone();
            if provider.api_key.as_deref().is_none_or(|key| key.is_empty()) {
                provider.api_key = resolve_api_key(&params.name, &writer.vault);
            }
            provider.capabilities.contains(&params.generation_type)
                && crate::generation::providers::create_provider(
                    &params.name,
                    &provider,
                    params.generation_type,
                )
                .is_ok()
        } else {
            parse_generation_type(&gen_type_str) == params.generation_type
        };
        if !supports_modality {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!(
                    "Provider '{}' is a {} provider and cannot be set as default for {:?}",
                    params.name, gen_type_str, params.generation_type
                ),
            );
        }

        let mut next = cfg.clone();
        let default = match params.generation_type {
            GenerationType::Image => &mut next.generation.default_image_provider,
            GenerationType::Video => &mut next.generation.default_video_provider,
            GenerationType::Audio => &mut next.generation.default_audio_provider,
            GenerationType::Speech => &mut next.generation.default_speech_provider,
            GenerationType::Transcription => &mut next.generation.default_transcription_provider,
        };
        *default = Some(params.name.clone());
        if let Err(error) = writer.save(&mut cfg, next, None) {
            return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error);
        }
    }

    // Broadcast event
    let _ = event_bus.publish_json(&TopicEvent::new(
        GENERATION_PROVIDERS_CHANGED_TOPIC,
        serde_json::json!({
            "action": "set_default",
            "provider": params.name,
            "generation_type": params.generation_type,
        }),
    ));

    JsonRpcResponse::success(request.id, serde_json::json!({ "success": true }))
}

#[cfg(test)]
mod probe_verification_tests {
    use super::*;
    use crate::capability::{ownership::OwnershipTree, zahir_facade::ZahirFacade};
    use crate::config::types::generation::GenerationProviderConfig;
    use crate::gateway::security::SecurityStore;
    use serde_json::json;

    fn request(method: &str, params: serde_json::Value) -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".into(),
            method: format!("generation_providers.{method}"),
            params: Some(params),
            id: Some(json!(1)),
        }
    }

    fn saved_generation() -> crate::config::GenerationConfig {
        #[derive(Deserialize)]
        struct Saved {
            generation: crate::config::GenerationConfig,
        }
        let source = std::fs::read_to_string(Config::effective_path()).unwrap();
        toml::from_str::<Saved>(&source).unwrap().generation
    }

    fn mounted(cfg: Config, facade: Arc<ZahirFacade>) -> (Arc<RwLock<Config>>, GenerationWriter) {
        let path = Config::effective_path();
        cfg.save_to_file(&path).unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            path.with_extension("vault"),
        ));
        vault.generate_token().unwrap();
        for name in ["target", "legacy"] {
            vault.store_secret(&vault_key(name), "saved-key").unwrap();
        }
        let config = Arc::new(RwLock::new(cfg));
        let registry = GenerationProviderRegistry::mount(
            &config,
            &config.try_read().unwrap().generation,
            &vault,
            facade,
        )
        .unwrap();
        (config, GenerationWriter::new(vault, registry))
    }

    #[tokio::test]
    async fn generation_delete_withdraws_all_same_name_maps_before_vault_cleanup() {
        use crate::config::{
            backup::ConfigBackup,
            patcher::{ConfigPatcher, PatchRequest},
        };
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let mut cfg = Config::default();
        let mut legacy = GenerationProviderConfig::new("openai");
        legacy.capabilities = vec![GenerationType::Image, GenerationType::Speech];
        for name in ["target", "legacy"] {
            cfg.generation.providers.insert(name.into(), legacy.clone());
        }
        cfg.generation
            .image_providers
            .insert("target".into(), GenerationProviderConfig::new("openai"));
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let (config, writer) = mounted(cfg, facade);
        let path = Config::effective_path();
        let patcher = ConfigPatcher::new(
            config.clone(),
            path.clone(),
            ConfigBackup::new(path.with_extension("backups"), 2),
        )
        .with_vault(writer.vault.clone());
        patcher
            .apply(PatchRequest {
                path: "generation.speech_providers".into(),
                patch: json!({"target": {"provider_type":"openai_tts"}}),
                health_check: false,
                dry_run: false,
            })
            .await
            .unwrap();
        assert!(config
            .read()
            .await
            .generation
            .speech_providers
            .contains_key("target"));
        let registry = writer.registry.as_ref().unwrap();
        let retained = registry.read().unwrap().get("legacy").unwrap();
        let old = registry
            .read()
            .unwrap()
            .endpoint_lease("target", "openai", None, Some("saved-key"))
            .unwrap();
        old.admit().unwrap();
        let delete = || {
            handle_delete(
                request("delete", json!({"name":"target"})),
                config.clone(),
                Arc::new(GatewayEventBus::new()),
                writer.clone(),
            )
        };
        let saved = std::fs::read(&path).unwrap();
        std::fs::write(&path, "[invalid").unwrap();
        let error = delete().await.error.unwrap();
        assert_eq!(error.code, INTERNAL_ERROR);
        assert!(error.message.contains("Failed to save config"));
        assert!(provider_exists(&config.read().await.generation, "target"));
        assert!(resolve_api_key("target", &writer.vault).is_some());
        old.admit().unwrap();
        std::fs::write(&path, saved).unwrap();
        let response = delete().await;
        assert!(response.error.is_none(), "{:?}", response.error);
        assert!(old.admit().is_err());
        assert!(registry.read().unwrap().get("target").is_none());
        assert!(resolve_api_key("target", &writer.vault).is_none());
        assert!(!provider_exists(&config.read().await.generation, "target"));
        let disk = saved_generation();
        assert!(!provider_exists(&disk, "target"));
        assert_eq!(disk.providers["legacy"].capabilities, legacy.capabilities);
        assert_eq!(disk.merged_providers().len(), 2);
        assert!(Arc::ptr_eq(
            &retained,
            &registry.read().unwrap().get("legacy").unwrap()
        ));
    }

    #[tokio::test]
    async fn generation_probe_holds_admission_and_does_not_verify_recreated_primary() {
        use std::time::Duration;
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
        let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let mut cfg = Config::default();
        let mut provider = GenerationProviderConfig::new("openai");
        provider.base_url = Some(base.clone());
        cfg.generation
            .image_providers
            .insert("target".into(), provider);
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let policy = facade.policy();
        let (config, writer) = mounted(cfg, facade);
        let registry = writer.registry.as_ref().unwrap();
        for replace in [true, false] {
            let probe = handle_test_connection(
                request(
                    "test",
                    json!({
                        "name":"target", "provider_type":"openai", "base_url":base,
                    }),
                ),
                config.clone(),
                writer.clone(),
            );
            let server = async {
                let (stream, _) = listener.accept().await.unwrap();
                let mut stream = BufReader::new(stream);
                let mut line = String::new();
                stream.read_line(&mut line).await.unwrap();
                assert!(line.starts_with("GET "));
                while line != "\r\n" {
                    line.clear();
                    assert_ne!(stream.read_line(&mut line).await.unwrap(), 0);
                }
                assert!(
                    tokio::time::timeout(Duration::from_millis(10), policy.wait_for_idle())
                        .await
                        .is_err()
                );
                if replace {
                    let mut cfg = config.write().await;
                    let provider = cfg.generation.image_providers.remove("target").unwrap();
                    GenerationProviderRegistry::reconcile(
                        registry,
                        &cfg.generation,
                        &writer.vault,
                        false,
                    )
                    .unwrap();
                    cfg.generation
                        .image_providers
                        .insert("target".into(), provider);
                    GenerationProviderRegistry::reconcile(
                        registry,
                        &cfg.generation,
                        &writer.vault,
                        false,
                    )
                    .unwrap();
                }
                stream
                    .get_mut()
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\n\r\n")
                    .await
                    .unwrap();
            };
            let (response, ()) = tokio::time::timeout(Duration::from_secs(5), async {
                tokio::join!(probe, server)
            })
            .await
            .unwrap();
            assert_eq!(response.result.unwrap()["success"], true);
            tokio::time::timeout(Duration::from_secs(1), policy.wait_for_idle())
                .await
                .unwrap();
            assert_eq!(
                config.read().await.generation.image_providers["target"].verified,
                !replace
            );
            assert_eq!(
                saved_generation().image_providers["target"].verified,
                !replace
            );
        }
    }

    #[test]
    fn probe_snapshot_requires_saved_settings_and_credentials_to_remain_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let vault = SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        );
        vault.generate_token().unwrap();
        vault
            .store_secret(&vault_key("target"), "saved-key")
            .unwrap();
        let mut cfg = Config::default();
        cfg.generation.image_providers.insert(
            "target".into(),
            GenerationProviderConfig {
                provider_type: "openai".into(),
                base_url: Some("https://example.test/v1".into()),
                ..Default::default()
            },
        );
        let snapshot = |cfg: &Config, key: &str| {
            saved_generation_probe(
                &cfg.generation,
                &vault,
                "target",
                "openai",
                Some("https://example.test/v1"),
                key,
            )
        };
        let original = snapshot(&cfg, "saved-key");
        assert!(
            original.is_some(),
            "provider type is not the image map's modality"
        );
        assert!(snapshot(&cfg, "inline-wrong-key").is_none());
        assert!(saved_generation_probe(
            &cfg.generation,
            &vault,
            "target",
            "stability",
            Some("https://example.test/v1"),
            "saved-key"
        )
        .is_none());
        cfg.generation
            .image_providers
            .get_mut("target")
            .unwrap()
            .base_url = None;
        assert!(snapshot(&cfg, "saved-key").is_none());
        cfg.generation
            .image_providers
            .get_mut("target")
            .unwrap()
            .base_url = Some("https://example.test/v1".into());
        cfg.generation
            .image_providers
            .get_mut("target")
            .unwrap()
            .models
            .push("changed-during-probe".into());
        assert_ne!(original, snapshot(&cfg, "saved-key"));
        vault
            .store_secret(&vault_key("target"), "rotated-key")
            .unwrap();
        assert!(snapshot(&cfg, "saved-key").is_none());
        assert!(snapshot(&cfg, "rotated-key").is_some());
        cfg.generation.image_providers.remove("target");
        assert!(snapshot(&cfg, "rotated-key").is_none());
    }

    #[tokio::test]
    async fn saved_voice_key_requires_the_saved_destination_before_io() {
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        vault
            .store_secret(&vault_key("voice"), "saved-key")
            .unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut cfg = Config::default();
        cfg.generation.speech_providers.insert(
            "voice".into(),
            GenerationProviderConfig {
                provider_type: "openai_tts".into(),
                base_url: Some(url.clone()),
                ..Default::default()
            },
        );
        assert!(saved_generation_probe(
            &cfg.generation,
            &vault,
            "voice",
            "tts",
            Some(&url),
            "saved-key"
        )
        .is_some());
        let config = Arc::new(RwLock::new(cfg));
        for (provider_type, base_url) in [("whisper", url.clone()), ("tts", format!("{url}/other"))]
        {
            let params = serde_json::json!({"name":"voice", "provider_type":provider_type, "base_url":base_url});
            let response = handle_test_connection(
                JsonRpcRequest::with_id("generation_providers.test", Some(params), 1.into()),
                config.clone(),
                vault.clone(),
            )
            .await;
            assert_eq!(response.result.unwrap()["success"], false);
            assert_eq!(
                listener.accept().unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        }
    }

    #[test]
    fn omitted_voice_probe_url_is_bound_to_the_saved_provider() {
        let mut generation = Config::default().generation;
        generation.speech_providers.insert(
            "siliconflow".into(),
            GenerationProviderConfig {
                provider_type: "openai_tts".into(),
                base_url: Some("https://api.siliconflow.cn".into()),
                ..Default::default()
            },
        );
        assert_eq!(
            saved_voice_probe_base_url(&generation, "siliconflow", "tts", false),
            Ok(Some("https://api.siliconflow.cn".into()))
        );
        assert!(saved_voice_probe_base_url(&generation, "siliconflow", "tts", true).is_err());
        assert!(saved_voice_probe_base_url(&generation, "siliconflow", "whisper", false).is_err());
        assert!(saved_voice_probe_base_url(&generation, "unknown", "tts", false).is_err());
        generation.image_providers.insert(
            "wrong-modality".into(),
            generation.speech_providers["siliconflow"].clone(),
        );
        assert!(saved_voice_probe_base_url(&generation, "wrong-modality", "tts", false).is_err());

        for base_url in [None, Some("  ".into())] {
            generation
                .speech_providers
                .get_mut("siliconflow")
                .unwrap()
                .base_url = base_url.clone();
            assert_eq!(
                saved_voice_probe_base_url(&generation, "siliconflow", "tts", false),
                Ok(base_url.clone())
            );
            assert_eq!(
                saved_voice_probe_base_url(&generation, "siliconflow", "tts", true).is_ok(),
                base_url.is_none()
            );
        }
    }
}

/// Bind an omitted Voice probe URL to the backend selected by the saved config.
fn saved_voice_probe_base_url(
    generation: &crate::config::types::generation::GenerationConfig,
    name: &str,
    provider_type: &str,
    has_inline_key: bool,
) -> Result<Option<String>, &'static str> {
    let no_provider = "未找到匹配的已保存语音服务商，无法测试连接";
    let canonical = canonical_provider_type(provider_type);
    let modality =
        crate::gateway::voice::provider::batch::dedicated_type(&canonical).ok_or(no_provider)?;
    let type_key = find_provider_type(generation, name).ok_or(no_provider)?;
    let saved = get_typed_provider_map(generation, &type_key)
        .get(name)
        .filter(|saved| {
            canonical_provider_type(&saved.provider_type) == canonical
                && if type_key == "legacy" {
                    saved.capabilities.contains(&modality)
                } else {
                    type_key == modality_str(modality)
                }
        })
        .ok_or(no_provider)?;
    if has_inline_key && saved.base_url.is_some() {
        return Err("请明确指定 base_url 以测试已保存的语音服务商");
    }
    Ok(saved.base_url.clone())
}

/// The typed map key of the saved provider `name`, when the probed settings
/// still describe it.
///
/// The probe verdict is written back to the saved provider only when the
/// settings that were probed are the settings that are stored: a probe of a
/// different provider type, of a different base URL, or with a different
/// credential must not mark the saved provider verified. `None` means the
/// probe says nothing about the saved provider.
fn saved_generation_probe(
    generation: &crate::config::types::generation::GenerationConfig,
    vault: &SharedTokenManager,
    name: &str,
    provider_type: &str,
    base_url: Option<&str>,
    key: &str,
) -> Option<(String, serde_json::Value)> {
    let type_key = find_provider_type(generation, name)?;
    let saved = get_typed_provider_map(generation, &type_key).get(name)?;
    if canonical_provider_type(&saved.provider_type) != canonical_provider_type(provider_type) {
        return None;
    }
    if saved.base_url.as_deref() != base_url {
        return None;
    }
    if resolve_api_key(name, vault).as_deref() != Some(key) {
        return None;
    }
    Some((type_key, serde_json::to_value(saved).ok()?))
}

/// Test connection to a generation provider
pub async fn handle_test_connection(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    writer: impl Into<GenerationWriter>,
) -> JsonRpcResponse {
    let writer = writer.into();
    let vault = writer.vault;
    #[derive(Deserialize)]
    struct Params {
        /// Provider name (if provided, persist verified=true on success)
        #[serde(default)]
        name: Option<String>,
        provider_type: String,
        api_key: Option<String>,
        base_url: Option<String>,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let provider_name = params.name;
    let inline_key = super::super::normalize_optional_string(params.api_key);
    let uses_vault = inline_key.is_none();
    let (api_key, base_url, snapshot, binding) = if let Some(name) = provider_name.as_deref() {
        let cfg = config.read().await;
        // An omitted Voice URL must agree with the backend selected by name.
        let base_url = if params.base_url.is_none()
            && openai_voice_default_base_url(&params.provider_type).is_some()
        {
            saved_voice_probe_base_url(
                &cfg.generation,
                name,
                &params.provider_type,
                inline_key.is_some(),
            )
        } else {
            Ok(params.base_url)
        };
        let api_key = inline_key.or_else(|| resolve_api_key(name, &vault));
        let snapshot = match (api_key.as_deref(), &base_url) {
            (Some(key), Ok(url)) => saved_generation_probe(
                &cfg.generation,
                &vault,
                name,
                &params.provider_type,
                url.as_deref(),
                key,
            ),
            _ => None,
        };
        // The saved key may only travel to its own configured backend. A draft
        // can still test a different destination with an explicit inline key.
        let base_url = if uses_vault && snapshot.is_none() && base_url.is_ok() {
            Err("服务商类型或地址与保存配置不符，请为草稿提供 API 密钥")
        } else {
            base_url
        };
        // Capture the installed instance and its lease under the same config read.
        let binding = writer.registry.as_ref().and_then(|registry| {
            let live = registry
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let lease = live.endpoint_lease(
                name,
                &params.provider_type,
                base_url.as_ref().ok()?.as_deref(),
                Some(api_key.as_deref()?),
            )?;
            Some((live.get(name)?, lease))
        });
        (api_key, base_url, snapshot, binding)
    } else {
        (inline_key, Ok(params.base_url), None, None)
    };

    // An authenticated GET checks credentials without generating media.
    let result = match (api_key, base_url) {
        (None, _) => TestConnectionResult {
            success: false,
            message: "API key is required".to_string(),
        },
        (Some(_), Err(message)) => TestConnectionResult {
            success: false,
            message: message.to_string(),
        },
        (Some(key), Ok(base_url)) => {
            // Unsaved inline credentials can probe a draft. Installed endpoints
            // keep their admission through the entire network request.
            let admission = binding.as_ref().and_then(|(_, lease)| lease.begin().ok());
            if admission.is_none()
                && (binding.is_some() || (uses_vault && writer.registry.is_some()))
            {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Generation provider is unavailable",
                );
            }
            let outcome = crate::generation::probe_generation_provider(
                &params.provider_type,
                &key,
                base_url.as_deref(),
            )
            .await;
            drop(admission);

            if let (Some(name), Some(snapshot)) = (&provider_name, snapshot) {
                let mut cfg = config.write().await;
                // No registry is attached for standalone vault-only callers.
                let same_instance = writer.registry.as_ref().is_none_or(|registry| {
                    binding.as_ref().is_some_and(|(original, _)| {
                        registry
                            .read()
                            .unwrap_or_else(std::sync::PoisonError::into_inner)
                            .get(name)
                            .is_some_and(|live| Arc::ptr_eq(original, &live))
                    })
                });
                let matched = saved_generation_probe(
                    &cfg.generation,
                    &vault,
                    name,
                    &params.provider_type,
                    base_url.as_deref(),
                    &key,
                );
                if let Some((type_str, _)) =
                    matched.filter(|current| same_instance && &snapshot == current)
                {
                    if let Some(p) =
                        get_typed_provider_map_mut(&mut cfg.generation, &type_str).get_mut(name)
                    {
                        p.verified = outcome.success;
                        if let Err(e) = save_config(&cfg) {
                            tracing::error!(error = %e, "Failed to save config after generation test");
                        }
                    }
                }
            }

            TestConnectionResult {
                success: outcome.success,
                message: outcome.message,
            }
        }
    };

    match serde_json::to_value(result) {
        Ok(v) => JsonRpcResponse::success(request.id, v),
        Err(e) => JsonRpcResponse::error(
            request.id,
            INTERNAL_ERROR,
            format!("Failed to serialize result: {e}"),
        ),
    }
}

/// `generation_providers.list_presets` — return the authoritative preset
/// catalogue (id, `provider_type`, `default_model`, `base_url`, `display_name`,
/// modalities, homepage, notes, `signup_url`) read off the unified
/// `GenerationPreset` (Phase 2 fold removed the parallel metadata map).
///
/// Stateless. Panel consumes this to render the preset-card grid; the panel
/// no longer keeps a parallel hard-coded registry. Entries without metadata
/// (i.e. zero declared modalities) are skipped — `modality unknown` means
/// the catalog can't decide which category tab to show.
///
/// # Built from the contract type, not from a `json!` literal
///
/// [`GenerationPresetRow`] is what the Panel parses. Constructing the response
/// from it makes "the server sends a key the client never declared" a compile
/// error rather than a silent drop — which is exactly how `signup_url` reached
/// nobody for the whole life of this endpoint, on the one page where "where do
/// I get a key" is the only action available.
pub async fn handle_list_presets(request: JsonRpcRequest) -> JsonRpcResponse {
    let mut items: Vec<GenerationPresetRow> = PRESETS
        .iter()
        .filter_map(|(id, preset)| {
            let meta = generation_metadata(id)?;
            if preset.modalities.is_empty() {
                return None;
            }
            Some(GenerationPresetRow {
                id: (*id).to_string(),
                provider_type: preset.provider_type.to_string(),
                default_model: preset.default_model.to_string(),
                base_url: preset.base_url.map(String::from),
                display_name: meta.display_name.to_string(),
                modalities: preset
                    .modalities
                    .iter()
                    .map(|m| m.as_str().to_string())
                    .collect(),
                homepage: meta.homepage.map(String::from),
                notes: meta.notes.map(String::from),
                signup_url: preset.signup_url.map(String::from),
            })
        })
        .collect();

    // Stable order: by id ascending (HashMap iteration is unordered).
    items.sort_by(|a, b| a.id.cmp(&b.id));

    match serde_json::to_value(&items) {
        Ok(value) => JsonRpcResponse::success(request.id, value),
        // Unreachable for a Vec of plain owned strings, but an empty array is
        // a lie about the catalogue — say which it is.
        Err(e) => {
            error!(error = %e, "list_presets: failed to encode the preset catalogue");
            JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                "failed to encode the generation preset catalogue".to_string(),
            )
        }
    }
}

#[cfg(test)]
mod list_presets_tests {
    use super::*;
    use crate::gateway::protocol::JsonRpcRequest;

    fn request() -> JsonRpcRequest {
        JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(serde_json::json!(1)),
            method: "generation_providers.list_presets".to_string(),
            params: None,
        }
    }

    #[tokio::test]
    async fn list_presets_returns_known_presets_with_metadata() {
        let resp = handle_list_presets(request()).await;
        let arr = resp.result.expect("result").as_array().cloned().unwrap();
        assert!(arr.len() >= 20, "expected ≥20 presets, got {}", arr.len());

        // Every entry has the required UI fields.
        for entry in &arr {
            assert!(entry.get("id").and_then(|v| v.as_str()).is_some());
            assert!(entry
                .get("provider_type")
                .and_then(|v| v.as_str())
                .is_some());
            assert!(entry
                .get("default_model")
                .and_then(|v| v.as_str())
                .is_some());
            assert!(entry.get("display_name").and_then(|v| v.as_str()).is_some());
            let mods = entry.get("modalities").and_then(|v| v.as_array()).unwrap();
            assert!(!mods.is_empty(), "modalities cannot be empty for {entry}");
        }
    }

    #[tokio::test]
    async fn list_presets_includes_round3_additions() {
        let resp = handle_list_presets(request()).await;
        let arr = resp.result.expect("result").as_array().cloned().unwrap();
        let ids: Vec<&str> = arr
            .iter()
            .filter_map(|e| e.get("id").and_then(|v| v.as_str()))
            .collect();
        for required in [
            "deepgram-tts",
            "azure-speech",
            "suno",
            "bfl-flux",
            "cartesia",
        ] {
            assert!(ids.contains(&required), "missing preset {required}");
        }
    }

    #[tokio::test]
    async fn list_presets_is_sorted_by_id() {
        let resp = handle_list_presets(request()).await;
        let arr = resp.result.expect("result").as_array().cloned().unwrap();
        let ids: Vec<&str> = arr
            .iter()
            .filter_map(|e| e.get("id").and_then(|v| v.as_str()))
            .collect();
        let mut sorted = ids.clone();
        sorted.sort_unstable();
        assert_eq!(ids, sorted, "preset list must be sorted by id");
    }

    /// The catalogue speaks only the contract's vocabulary — no more, no less.
    ///
    /// Both directions matter and only one of them is free. Parsing proves the
    /// response is a *superset* of what the client declared, because serde
    /// ignores unknown keys; it can never see an over-send. So the expected key
    /// set is derived by serialising a fully populated contract row rather than
    /// written out as a literal — a literal list is the same enumeration error
    /// one level up.
    #[tokio::test]
    async fn the_preset_catalogue_speaks_only_the_contracts_vocabulary() {
        let expected: std::collections::BTreeSet<String> =
            serde_json::to_value(GenerationPresetRow {
                id: "x".into(),
                provider_type: "x".into(),
                default_model: "x".into(),
                base_url: Some("x".into()),
                display_name: "x".into(),
                modalities: vec!["image".into()],
                homepage: Some("x".into()),
                notes: Some("x".into()),
                signup_url: Some("x".into()),
            })
            .expect("contract row must serialise")
            .as_object()
            .expect("contract row must be an object")
            .keys()
            .cloned()
            .collect();

        let resp = handle_list_presets(request()).await;
        let arr = resp.result.expect("result").as_array().cloned().unwrap();
        assert!(!arr.is_empty(), "an empty catalogue proves nothing");

        for entry in &arr {
            // Every row must decode into the type the Panel holds…
            let row: GenerationPresetRow = serde_json::from_value(entry.clone())
                .unwrap_or_else(|e| panic!("client must decode {entry}: {e}"));
            // …and carry no key the contract does not declare. Optionals the
            // preset legitimately omits are absent, so compare the row's own
            // keys against the contract's, minus the ones it skipped.
            let sent: std::collections::BTreeSet<String> = entry
                .as_object()
                .expect("row must be an object")
                .keys()
                .cloned()
                .collect();
            assert!(
                sent.is_subset(&expected),
                "row {} sends {:?}, which the contract does not declare",
                row.id,
                sent.difference(&expected).collect::<Vec<_>>()
            );
        }
    }

    /// `signup_url` is the reason this endpoint has a typed row at all: it was
    /// served for every preset that declares one and declared by no client, so
    /// serde dropped it silently on the one page where "where do I get a key"
    /// is the only available action.
    #[tokio::test]
    async fn the_signup_link_reaches_the_client() {
        let resp = handle_list_presets(request()).await;
        let arr = resp.result.expect("result").as_array().cloned().unwrap();
        let rows: Vec<GenerationPresetRow> = arr
            .iter()
            .map(|e| serde_json::from_value(e.clone()).expect("decode"))
            .collect();

        let with_signup = rows.iter().filter(|r| r.signup_url.is_some()).count();
        assert!(
            with_signup >= 10,
            "expected the curated signup links to survive the wire, got {with_signup}"
        );
        let dalle = rows
            .iter()
            .find(|r| r.id == "openai-dalle")
            .expect("openai-dalle is in the registry");
        assert!(
            dalle.signup_url.is_some(),
            "openai-dalle declares a signup url in the registry"
        );
    }
}
