//! Provider RPC handler functions.

use crate::providers::model_catalog::discovery_authority;
use crate::sync_primitives::Arc;
use serde_json::json;
use tokio::sync::RwLock;
use tracing::{error, info};

use super::helpers::{
    build_provider_config_for_persistence, provider_info_row, provider_matches_tested_snapshot,
    resolve_api_key, save_config, save_config_with_removal, vault_key,
};
use super::parse_params;
use super::types::{
    failure_kind, AuthKind, CatalogEntry, CatalogParams, CatalogResult, CatalogView, CreateParams,
    DeleteParams, GetParams, ModelsRefreshParams, ModelsRefreshResult, ModelsRefreshRow,
    ProviderGetResult, ProviderHealthResult, ProviderHealthRow, ProviderInfo, ProviderListResult,
    SetDefaultParams, TestParams, TestResult, UpdateParams,
};
use crate::config::{Config, ProviderConfig};
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::security::SharedTokenManager;
use crate::providers::model_catalog::ModelSource;
use crate::providers::probe::probe_provider_bounded;

/// Refresh configured model IDs after a registry write. Construction in the
/// thinker registry can narrow availability but cannot certify a named run
/// transport or re-enable one that a config/credential mutation revoked.
pub(in crate::gateway::handlers) async fn refresh_selectable_publication(
    config: &Arc<RwLock<Config>>,
    registry: Option<&Arc<crate::thinker::MultiProviderRegistry>>,
    changed: &str,
    constructed: bool,
) {
    use crate::providers::session_model_handle as selection;
    let config = config.read().await;
    selection::refresh_selectable_models(&config, |previous, routable| {
        let available: std::collections::BTreeSet<String> = registry
            .map(|registry| registry.list_providers())
            .unwrap_or_default()
            .into_iter()
            .filter(|name| {
                if name == changed {
                    constructed
                } else {
                    previous.provider_is_available(name)
                }
            })
            .collect();
        // The publication carries forward mounted authentication; no credential
        // lookup can attest the old named transport after a config change.
        selection::SelectableModelsSnapshot::from_config(&config, routable, &available, |_| false)
    });
}

// ============================================================================
// List
// ============================================================================

/// List all providers
pub async fn handle_list(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let config = config.read().await;
    let default_provider = config.general.default_provider.clone();

    let providers: Vec<ProviderInfo> = config
        .providers
        .iter()
        .map(|(name, cfg)| {
            let has_api_key = resolve_api_key(name, &vault).is_some();
            provider_info_row(name, cfg, default_provider.as_ref(), has_api_key)
        })
        .collect();

    JsonRpcResponse::success(
        request.id,
        serde_json::to_value(ProviderListResult { providers })
            .unwrap_or_else(|_| json!({ "providers": [] })),
    )
}

// ============================================================================
// Get
// ============================================================================

/// Get a single provider
pub async fn handle_get(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params: GetParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let config = config.read().await;
    match config.providers.get(&params.name) {
        Some(cfg) => {
            let default_provider = config.general.default_provider.clone();
            let info = provider_info_row(
                &params.name,
                cfg,
                default_provider.as_ref(),
                resolve_api_key(&params.name, &vault).is_some(),
            );
            JsonRpcResponse::success(
                request.id,
                serde_json::to_value(ProviderGetResult { provider: info })
                    .unwrap_or_else(|_| json!({})),
            )
        }
        None => JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!("Provider not found: {}", params.name),
        ),
    }
}

enum ProviderWrite {
    Create,
    Update,
}

// Keep the write lock and publication in the same task as the durable save,
// even when a transport drops its response future during blocking I/O.
async fn complete_provider_change(
    id: Option<serde_json::Value>,
    change: impl std::future::Future<Output = JsonRpcResponse> + Send + 'static,
) -> JsonRpcResponse {
    tokio::spawn(change).await.unwrap_or_else(|_| {
        JsonRpcResponse::error(id, INTERNAL_ERROR, "Provider mutation task failed")
    })
}

/// Update a provider (config-only, no runtime swap)
pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    complete_provider_change(
        request.id.clone(),
        write_provider(
            ProviderWrite::Update,
            request,
            config,
            event_bus,
            vault,
            None,
        ),
    )
    .await
}

/// Update a provider and hot-reload the live registry instance.
pub async fn handle_update_hot(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
    multi_registry: Arc<crate::thinker::MultiProviderRegistry>,
) -> JsonRpcResponse {
    complete_provider_change(
        request.id.clone(),
        write_provider(
            ProviderWrite::Update,
            request,
            config,
            event_bus,
            vault,
            Some(multi_registry),
        ),
    )
    .await
}

async fn write_provider(
    operation: ProviderWrite,
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
    multi_registry: Option<Arc<crate::thinker::MultiProviderRegistry>>,
) -> JsonRpcResponse {
    let (params, action) = match operation {
        ProviderWrite::Create => match parse_params::<CreateParams>(&request) {
            Ok(CreateParams { name, config }) => (UpdateParams { name, config }, "created"),
            Err(e) => return e,
        },
        ProviderWrite::Update => match parse_params::<UpdateParams>(&request) {
            Ok(p) => (p, "updated"),
            Err(e) => return e,
        },
    };
    let constructed;
    {
        let mut cfg = config.write().await;
        let creating = matches!(operation, ProviderWrite::Create);
        if cfg.providers.contains_key(&params.name) == creating {
            let message = if creating {
                "Provider already exists"
            } else {
                "Provider not found"
            };
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("{message}: {}", params.name),
            );
        }

        // Convert JSON config to ProviderConfig. The stored entry is the
        // baseline so fields the DTO cannot carry (cache_retention,
        // stop_sequences, thinking_level, service_tier, effort, …) survive an
        // edit to an unrelated field.
        let prior = cfg.providers.get(&params.name).cloned();
        let mut provider_config = match build_provider_config_for_persistence(
            &params.name,
            params.config,
            &cfg.presets_override,
            prior.as_ref(),
        ) {
            Ok(cfg) => cfg,
            Err(e) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, e),
        };

        let registry = multi_registry.as_deref();
        let stored = resolve_api_key(&params.name, &vault);
        if let Some(registry) = registry.filter(|_| !provider_config.enabled) {
            if let Err(e) = registry.check_removal(&params.name) {
                return JsonRpcResponse::error(request.id, INVALID_PARAMS, e.to_string());
            }
        }
        // Creation validates the protocol even for config-only registrations.
        let activate = registry.is_some() && provider_config.enabled;
        let transport = if creating || activate {
            let mut input = provider_config.clone();
            if !creating && input.api_key.is_none() {
                input.api_key.clone_from(&stored);
            }
            match crate::providers::create_provider(&params.name, input) {
                Ok(provider) => activate.then_some(provider),
                Err(_) => {
                    return JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        "Failed to build provider",
                    )
                }
            }
        } else {
            None
        };
        // Only a successful independent credential change invalidates the old
        // route ahead of persistence, including cancellation during the save.
        let mut restore_default = false;
        if let Some(key) = provider_config.api_key.take() {
            if stored.as_ref() != Some(&key) {
                if vault.store_secret(&vault_key(&params.name), &key).is_err() {
                    return JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        "Failed to store API key",
                    );
                }
                if let Some(registry) = registry {
                    restore_default = registry.is_default(&params.name);
                    registry.withdraw(&params.name);
                }
            }
        }
        provider_config.verified = false;

        // H5-04: persist a candidate copy and publish it to the shared config
        // only after the save succeeded — a failed save must not leave the
        // in-memory config diverged from the file.
        let replace_default = !provider_config.enabled
            && cfg.general.default_provider.as_deref() == Some(params.name.as_str());
        let mut cfg_candidate = (*cfg).clone();
        cfg_candidate
            .providers
            .insert(params.name.clone(), provider_config);
        let sections: &[&str] = if replace_default {
            // Persist the same successor that withdrawal selects. An env-only
            // successor has no config key, so leave automatic selection enabled.
            cfg_candidate.general.default_provider = registry
                .and_then(|live| live.default_after_removal(&params.name))
                .filter(|name| cfg_candidate.providers.get(name).is_some_and(|p| p.enabled));
            &["providers", "general"]
        } else {
            &["providers"]
        };

        if let Err(e) = save_config(&cfg_candidate, sections).await {
            error!(error = %e, "Failed to save config");
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save config: {e}"),
            );
        }
        discovery_authority::replace_config(&mut cfg, cfg_candidate);

        constructed = transport.is_some();
        if let Some(registry) = registry {
            if let Some(provider) = transport {
                if let Err(e) = registry.install_committed(&params.name, provider, restore_default)
                {
                    return JsonRpcResponse::error(request.id, INTERNAL_ERROR, e.to_string());
                }
            } else {
                registry.withdraw(&params.name);
            }
        }
    }

    refresh_selectable_publication(&config, multi_registry.as_ref(), &params.name, constructed)
        .await;

    // Broadcast event
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("providers".to_string()),
        value: json!({ "action": action, "provider": params.name }),
        timestamp,
    });

    if let Err(e) = event_bus.publish_gateway_event(&event) {
        error!(error = %e, "Failed to broadcast event");
    }

    info!(name = %params.name, action, "Provider configuration committed");
    JsonRpcResponse::success(request.id, json!({ "ok": true }))
}

// ============================================================================
// Create
// ============================================================================

/// Create a new provider
pub async fn handle_create(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    complete_provider_change(
        request.id.clone(),
        write_provider(
            ProviderWrite::Create,
            request,
            config,
            event_bus,
            vault,
            None,
        ),
    )
    .await
}

/// Like [`handle_create`] but also registers the new provider into the live
/// `MultiProviderRegistry`, so it is immediately usable — and an auto-derived
/// failover fallback — without a server restart.
pub async fn handle_create_hot(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
    multi_registry: Arc<crate::thinker::MultiProviderRegistry>,
) -> JsonRpcResponse {
    complete_provider_change(
        request.id.clone(),
        write_provider(
            ProviderWrite::Create,
            request,
            config,
            event_bus,
            vault,
            Some(multi_registry),
        ),
    )
    .await
}

// ============================================================================
// Delete
// ============================================================================

/// Delete a provider
pub async fn handle_delete(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    complete_provider_change(
        request.id.clone(),
        delete_provider_inner(request, config, event_bus, vault, None),
    )
    .await
}

/// Like [`handle_delete`] but also removes the provider from the live
/// `MultiProviderRegistry`, so it stops being an auto-derived failover fallback
/// without a server restart.
pub async fn handle_delete_hot(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
    multi_registry: Arc<crate::thinker::MultiProviderRegistry>,
) -> JsonRpcResponse {
    complete_provider_change(
        request.id.clone(),
        delete_provider_inner(request, config, event_bus, vault, Some(multi_registry)),
    )
    .await
}

async fn delete_provider_inner(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
    multi_registry: Option<Arc<crate::thinker::MultiProviderRegistry>>,
) -> JsonRpcResponse {
    let params: DeleteParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    // Delete provider
    {
        let mut cfg = config.write().await;

        // Check if provider exists
        if !cfg.providers.contains_key(&params.name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Provider not found: {}", params.name),
            );
        }

        // Check if it's the default provider
        if cfg.general.default_provider.as_ref() == Some(&params.name) {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Cannot delete default provider: {}", params.name),
            );
        }

        if let Some(registry) = &multi_registry {
            if let Err(e) = registry.check_removal(&params.name) {
                return JsonRpcResponse::error(request.id, INVALID_PARAMS, e.to_string());
            }
        }

        // H5-04: remove the provider from a candidate copy and publish it to
        // the shared config only after the save succeeded — a failed save must
        // not leave the in-memory config missing a provider that is still on
        // disk and still usable.
        let mut cfg_candidate = (*cfg).clone();
        cfg_candidate.providers.remove(&params.name);

        // Scrub the deleted provider from the failover chain so deletion does
        // not leave a dangling reference behind. The `[fallback_provider]`
        // section is only persisted when the chain actually changed.
        let mut sections: Vec<&str> = vec!["providers"];
        if let Some(fb) = cfg_candidate.fallback_provider.as_mut() {
            if crate::gateway::handlers::remove_from_chain(&mut fb.chain, &params.name) {
                sections.push("fallback_provider");
            }
        }

        // Save to file first; only delete the credential once the removal is
        // durably committed. If the config write fails the provider still
        // exists on disk with its credential intact and the caller gets an
        // error, so the state remains consistent and the operation is retryable.
        if let Err(e) =
            save_config_with_removal(&cfg_candidate, &sections, Some(&params.name)).await
        {
            error!(error = %e, "Failed to save config");
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save config: {e}"),
            );
        }
        discovery_authority::replace_config(&mut cfg, cfg_candidate);

        if let Some(registry) = &multi_registry {
            registry.withdraw(&params.name);
        }

        // Config is durably committed; now remove the API key from the vault.
        // A failure here is logged but does not roll back — the provider is
        // already removed from the config, so the orphaned secret is harmless
        // (it can no longer be loaded) and can be cleaned up manually.
        if let Err(e) = vault.delete_secret(&vault_key(&params.name)) {
            tracing::warn!(provider = %params.name, error = %e, "Failed to delete API key from vault");
        }
    }

    // Broadcast event
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("providers".to_string()),
        value: json!({ "action": "deleted", "provider": params.name }),
        timestamp,
    });

    if let Err(e) = event_bus.publish_gateway_event(&event) {
        error!(error = %e, "Failed to broadcast event");
    }

    info!(name = %params.name, "Provider deleted");
    JsonRpcResponse::success(request.id, json!({ "ok": true }))
}

// ============================================================================
// Test
// ============================================================================

/// Test a provider connection, resetting its circuit breaker on success.
///
/// This used to come in two variants — one taking the `MultiProviderRegistry`
/// and one without — because the reset went through that registry's own health
/// map. The breaker that actually gates dialing is the shared failover health,
/// so the registry is not needed here and the split collapsed with it.
pub async fn handle_test(
    request: JsonRpcRequest,
    config_store: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params: TestParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    let TestParams { name, config } = params;
    let (mut tested, was_saved) = {
        let cfg = config_store.read().await;
        let saved = name.as_ref().and_then(|name| cfg.providers.get(name));
        let saved_api_key = name
            .as_deref()
            .and_then(|name| resolve_api_key(name, &vault));
        let mut tested = match build_provider_config_for_persistence(
            name.as_deref().unwrap_or_default(),
            config,
            &cfg.presets_override,
            saved,
        ) {
            Ok(config) => config,
            Err(error) => {
                return JsonRpcResponse::success(
                    request.id,
                    json!(TestResult::from(crate::providers::probe::ProbeOutcome {
                        success: false,
                        error: Some(error),
                        latency_ms: None,
                    })),
                );
            }
        };
        tested.api_key = tested.api_key.or_else(|| saved_api_key.clone());
        let was_saved = saved.is_some_and(|saved| {
            provider_matches_tested_snapshot(&tested, saved, saved_api_key.as_deref())
        });
        (tested, was_saved)
    };

    // Keep the snapshot with the probe so late replies cannot verify a different edit.
    tested.verified = false;
    let result = TestResult::from(probe_provider_bounded("test", tested.clone()).await);
    if let Some(name) = name.filter(|_| result.success && was_saved) {
        let mut cfg = config_store.write().await;
        let api_key = resolve_api_key(&name, &vault);
        if let Some(saved) = cfg
            .providers
            .get(&name)
            .filter(|saved| provider_matches_tested_snapshot(&tested, saved, api_key.as_deref()))
        {
            let mut committed = saved.verified;
            if !committed {
                let mut candidate = cfg.clone();
                if let Some(record) = candidate.providers.get_mut(&name) {
                    record.verified = true;
                }
                match save_config(&candidate, &["providers"]).await {
                    Ok(()) => {
                        *cfg = candidate;
                        committed = true;
                    }
                    Err(e) => error!(error = %e, "Failed to save config after test"),
                }
            }
            if let Some(health) = crate::providers::failover::global_health().filter(|_| committed)
            {
                if health.reset(&name).await {
                    info!(provider = %name, "connection test passed; failover circuit reset");
                }
            }
        }
    }

    JsonRpcResponse::success(request.id, json!(result))
}

// Probe logic lives in `crate::providers::probe::probe_provider_bounded` — the
// single source of truth (probe + shared timeout) shared with the diagnostics
// engine's connectivity check. This module maps its `ProbeOutcome` onto the
// wire-stable `TestResult`.

/// `providers.healthcheck` — concurrently probe every configured provider.
///
/// Read-only liveness sweep: snapshots each provider's config (injecting its
/// vault key), then pings them all concurrently via [`futures::future::join_all`]
/// — superior to the reference's serial per-provider checks. Providers the
/// sweep must not dial (disabled, or a preset that opts out of `/models`
/// probing) are reported as `skipped` without a network call; which of the two
/// applies is readable from `enabled`. Returns a [`ProviderHealthResult`]
/// sorted by name.
///
/// The client is `aleph providers health`. `aleph doctor` answers a wider
/// question through `diagnostics.run` (`providers/connectivity`, prose findings
/// plus a total-outage gate over the whole engine); this is the narrow,
/// tabular one an operator wants right after rotating a key.
pub async fn handle_healthcheck(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    // Snapshot configs + resolve keys under the read lock, then release it
    // before any network I/O so probes never hold the config lock.
    let probes: Vec<(String, bool, ProviderConfig)> = {
        let cfg = config.read().await;
        cfg.providers
            .iter()
            .map(|(name, pc)| {
                let mut runtime = pc.clone();
                runtime.api_key = resolve_api_key(name, &vault);
                (name.clone(), pc.enabled, runtime)
            })
            .collect()
    };

    let probe_futures = probes
        .into_iter()
        .map(|(name, enabled, runtime)| async move {
            // Same disposition the doctor check reads. This arm used to test
            // `enabled` alone, so every preset that opts out of `/models`
            // probing was dialled anyway and reported `unreachable` — a red row
            // about a provider that is fine, from the one surface an operator
            // would consult to find out.
            if crate::providers::probe::probe_disposition(&name, enabled)
                != crate::providers::probe::ProbeDisposition::Probe
            {
                return ProviderHealthRow {
                    name,
                    enabled,
                    ok: false,
                    skipped: true,
                    latency_ms: None,
                    error: None,
                };
            }
            let result = probe_provider_bounded(&name, runtime).await;
            ProviderHealthRow {
                name,
                enabled,
                ok: result.success,
                skipped: false,
                latency_ms: result.latency_ms,
                error: result
                    .error
                    .map(|error| crate::diagnostics::redact_secrets(&error)),
            }
        });

    let mut providers = futures::future::join_all(probe_futures).await;
    providers.sort_by(|a, b| a.name.cmp(&b.name));

    JsonRpcResponse::success(
        request.id,
        serde_json::to_value(ProviderHealthResult { providers })
            .unwrap_or_else(|_| json!({ "providers": [] })),
    )
}

// ============================================================================
// Live model discovery
// ============================================================================

/// `providers.modelsRefresh` — ask configured providers what they serve now.
///
/// The operator-facing half of `model_catalog::discovery`; the LLM-facing half
/// is `list_models { refresh: true }`. Both call the same leaf, so the picker
/// and the model can never disagree about what a provider offers.
///
/// Optional `provider` param narrows the sweep to one id (what the picker's
/// per-row refresh button wants); omitted, it sweeps every enabled provider
/// concurrently. Per-provider failures are reported as rows, not as an RPC
/// error — one unreachable vendor must not blank the whole result.
///
/// # A narrowed sweep is an explicit request, so it bypasses `enabled`
///
/// The `enabled` filter exists so a blanket sweep does not dial vendors nobody
/// is using. Applied to a *named* target it does something else entirely:
/// asking to refresh one specific provider that happens to be switched off
/// returned an empty array, which reads exactly like "nothing happened". So the
/// filter is now the un-narrowed sweep's rule only — naming a provider is
/// saying "go look at this one", and the answer is about that one.
///
/// # Every target gets a row, including the ones that cannot be probed
///
/// A provider with no resolvable credential used to be dropped from the target
/// list with nothing but a `warn!`. From the caller's side that is
/// indistinguishable from "the sweep did nothing": they asked to refresh a
/// specific provider and got an empty array back. Skipping a bad record is
/// usually right; doing it *silently* is what costs — so the skip is now a row
/// carrying `MissingCredential`, which is also the one
/// state the UI can actually act on ("link this provider first").
///
/// The same is true one step earlier: a named id with **no config section at
/// all** — an unlinked preset — used to fall out of the iteration before any of
/// that could apply, and so did one whose address cannot be resolved. Both now
/// answer, and the two are deliberately different kinds: "link it first" is
/// actionable, "this cannot be addressed" is not.
pub async fn handle_models_refresh(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params: ModelsRefreshParams = match request.params {
        Some(ref v) if !v.is_null() => match serde_json::from_value(v.clone()) {
            Ok(p) => p,
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("invalid params: {e}"),
                );
            }
        },
        _ => ModelsRefreshParams::default(),
    };
    let only = params.provider;

    use crate::providers::model_catalog::{
        refresh_configured_models, DiscoveryError, RefreshMode, RefreshOutcome,
    };
    let mode = if only.is_some() {
        RefreshMode::ForceNamed
    } else {
        RefreshMode::Force
    };
    let mut names: Vec<_> = config
        .read()
        .await
        .providers
        .iter()
        .filter(|(name, pc)| {
            only.as_ref()
                .map_or(pc.enabled, |only| only.eq_ignore_ascii_case(name))
        })
        .map(|(name, _)| name.clone())
        .collect();
    if names.is_empty() {
        names.extend(only);
    }
    let outcomes = futures::future::join_all(names.into_iter().map(|name| {
        let config = &config;
        let vault = &vault;
        async move {
            let outcome = refresh_configured_models(config, &name, mode, |provider, _| {
                resolve_api_key(provider, vault)
            })
            .await;
            (name, outcome)
        }
    }))
    .await;

    // A fast provider can change scope while another provider is still fetching.
    let guard = config.read().await;
    let mut providers: Vec<_> = outcomes
        .into_iter()
        .map(|(name, outcome)| {
            let (mut listing, mut stale, mut error) = match outcome {
                Ok(RefreshOutcome::Fresh(listing) | RefreshOutcome::CacheHit(listing)) => {
                    (Some(listing), false, None)
                }
                Ok(RefreshOutcome::Stale { listing, cause }) => (Some(listing), true, Some(cause)),
                Err(error) => (None, false, Some(error)),
            };
            if let Some(accepted) = listing.as_ref() {
                let current = crate::providers::model_catalog::discovery::configured_inventory(
                    &config,
                    &guard,
                    &name,
                    |provider, _| resolve_api_key(provider, &vault),
                );
                if !current.is_some_and(|current| current.same_acceptance(accepted)) {
                    listing = None;
                    stale = false;
                    error = Some(DiscoveryError::Superseded(name.clone()));
                }
            }
            ModelsRefreshRow {
                provider: name,
                ok: listing.is_some(),
                stale,
                fetched_at: listing.as_ref().map(|listing| listing.fetched_at),
                models: listing.map(|listing| listing.models).unwrap_or_default(),
                kind: error.as_ref().map(failure_kind),
                error: error.map(|error| error.to_string()),
            }
        })
        .collect();
    providers.sort_by(|a, b| a.provider.cmp(&b.provider));

    JsonRpcResponse::success(
        request.id,
        serde_json::to_value(ModelsRefreshResult { providers })
            .unwrap_or_else(|_| json!({ "providers": [] })),
    )
}

// ============================================================================
// Set Default
// ============================================================================

pub async fn handle_model_policy_get(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
) -> JsonRpcResponse {
    let cfg = config.read().await;
    let snapshot = crate::providers::session_model_handle::selectable_models().unwrap_or_default();
    JsonRpcResponse::success(request.id, json!(super::policy::view(&cfg, &snapshot)))
}

pub async fn handle_model_policy_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let catalog = crate::providers::session_model_handle::ModelCatalog::current();
    let edit = match parse_params(&request) {
        Ok(edit) => edit,
        Err(error) => return error,
    };
    complete_provider_change(request.id.clone(), async move {
        let mut candidate = config.read().await.clone();
        let snapshot = catalog.snapshot().unwrap_or_default();
        let mut policy = match super::policy::apply(&candidate, &snapshot, edit) {
            Ok(policy) => policy,
            Err(message) => return JsonRpcResponse::error(request.id, INVALID_PARAMS, message),
        };
        policy.revision = Some(policy.revision.unwrap_or_default().wrapping_add(1));
        let previous = candidate.fallback_provider.replace(policy.clone());
        let saved = tokio::task::spawn_blocking(move || {
            candidate.save_model_policy(&previous).map(|()| previous)
        })
        .await;
        let previous = match saved {
            Ok(Ok(previous)) => previous,
            Ok(Err(error)) => {
                return JsonRpcResponse::error(request.id, INTERNAL_ERROR, error.to_string())
            }
            Err(_) => {
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "Model policy save failed",
                )
            }
        };
        let view = {
            let mut live = config.write().await;
            if live.fallback_provider != previous
                && live.fallback_provider.as_ref() != Some(&policy)
            {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    "Model policy changed. Reload before saving.",
                );
            }
            live.fallback_provider = Some(policy);
            catalog.publish_policy(&live);
            super::policy::view(&live, &catalog.snapshot().unwrap_or_default())
        };
        let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
            section: Some("fallback_provider".into()),
            value: json!({"action":"model_policy_updated"}),
            timestamp: chrono::Utc::now().timestamp_millis(),
        });
        if let Err(error) = event_bus.publish_gateway_event(&event) {
            error!(%error, "Failed to broadcast model policy change");
        }
        JsonRpcResponse::success(request.id, json!(view))
    })
    .await
}

/// Set the default provider (config-only, no runtime swap)
pub async fn handle_set_default_config_only(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
) -> JsonRpcResponse {
    let params: SetDefaultParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    set_default_provider_inner(
        &request,
        &params,
        &config,
        &event_bus,
        None,
        None,
        save_default_config,
    )
    .await
}

/// Set the default provider with runtime hot-swap
pub async fn handle_set_default(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    multi_registry: Arc<crate::thinker::MultiProviderRegistry>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params: SetDefaultParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    set_default_provider_inner(
        &request,
        &params,
        &config,
        &event_bus,
        Some(&multi_registry),
        Some(&vault),
        save_default_config,
    )
    .await
}

async fn save_default_config(config: &Config) -> Result<(), String> {
    save_config(config, &["general"]).await
}

/// Shared implementation for setting the default provider
async fn set_default_provider_inner(
    request: &JsonRpcRequest,
    params: &SetDefaultParams,
    config: &Arc<RwLock<Config>>,
    event_bus: &Arc<GatewayEventBus>,
    multi_registry: Option<&Arc<crate::thinker::MultiProviderRegistry>>,
    vault: Option<&Arc<SharedTokenManager>>,
    persist: impl AsyncFnOnce(&Config) -> Result<(), String>,
) -> JsonRpcResponse {
    // Resolve canonical name through the preset alias table (e.g. "codex" →
    // "chatgpt"). An exact config key match wins first (applied below against
    // the live config): an operator who literally named a provider "codex"
    // keeps their own entry. Anything the alias table doesn't know is used
    // as-is (custom providers).
    let name = crate::providers::presets::canonical_preset_id(&params.name.to_lowercase())
        .map(str::to_string)
        .unwrap_or_else(|| params.name.clone());

    // Set default provider and build new provider instance
    // H5-05: the provider built for the runtime swap, produced before the
    // switch is persisted so a build failure aborts the request.
    let (constructed, promoted) = {
        let mut cfg = config.write().await;

        // An exact (case-insensitive) config key beats the alias resolution:
        // `canonical_preset_id("kimi")` is `moonshot`, but if the operator
        // configured a provider literally named "kimi", that is the one they
        // mean.
        let name = cfg
            .providers
            .keys()
            .find(|k| k.eq_ignore_ascii_case(&params.name))
            .cloned()
            .unwrap_or(name);

        // Guard: provider must exist and be verified
        match cfg.providers.get(&name) {
            None => {
                return JsonRpcResponse::error(
                    request.id.clone(),
                    INVALID_PARAMS,
                    format!("Provider not found: {name}"),
                );
            }
            Some(provider) if !provider.enabled => {
                return JsonRpcResponse::error(
                    request.id.clone(),
                    INVALID_PARAMS,
                    format!("Provider '{name}' is disabled"),
                );
            }
            Some(provider) if !provider.verified => {
                return JsonRpcResponse::error(
                    request.id.clone(),
                    INVALID_PARAMS,
                    format!(
                        "Provider '{name}' must pass a connection test before being set as default"
                    ),
                );
            }
            _ => {}
        }

        // Capture provider config before setting default (for runtime swap).
        // api_key is #[serde(skip)] so it's None on the in-memory config — inject from vault.
        let provider_config_for_swap = if multi_registry.is_some() {
            cfg.providers.get(&name).map(|pc| {
                let mut pc = pc.clone();
                if pc.api_key.as_ref().is_none_or(|k| k.is_empty()) {
                    if let Some(v) = vault {
                        pc.api_key = resolve_api_key(&name, v);
                    }
                }
                (name.clone(), pc)
            })
        } else {
            None
        };

        // H5-05: build the replacement provider BEFORE the default switch is
        // persisted — a provider that cannot be constructed must not leave a
        // saved "new default" that the runtime never adopts, and the caller
        // must learn about it now.
        let built_provider = if let Some((provider_name, pc)) = provider_config_for_swap {
            match crate::providers::create_provider(&provider_name, pc) {
                Ok(provider) => Some(provider),
                Err(e) => {
                    error!(name = %provider_name, error = %e, "Failed to build provider for the default switch");
                    return JsonRpcResponse::error(
                        request.id.clone(),
                        INTERNAL_ERROR,
                        format!("Failed to build provider: {e}"),
                    );
                }
            }
        } else {
            None
        };

        // H5-04: same candidate-then-publish discipline as create/update — the
        // default switch is only published to the shared config once the file
        // write succeeded.
        let mut cfg_candidate = (*cfg).clone();
        // Use the existing set_default_provider method
        if let Err(e) = cfg_candidate.set_default_provider(&name) {
            return JsonRpcResponse::error(
                request.id.clone(),
                INVALID_PARAMS,
                format!("Failed to set default provider: {e}"),
            );
        }

        // Save to file (redact resolved secrets before write)
        if let Err(e) = persist(&cfg_candidate).await {
            error!(error = %e, "Failed to save config");
            return JsonRpcResponse::error(
                request.id.clone(),
                INTERNAL_ERROR,
                format!("Failed to save config: {e}"),
            );
        }
        discovery_authority::replace_config(&mut cfg, cfg_candidate);

        // OAuth renewal takes a Config read guard before replacing the bearer
        // and transport. Publish the transport built under this write guard
        // before releasing it, or an older bearer could overwrite a renewal.
        if let (Some(registry), Some(new_provider)) = (multi_registry, built_provider) {
            #[cfg(test)]
            default_promotion_tests::assert_promotion_holds_write_lock(config);
            match registry.install(name.clone(), new_provider, true, None) {
                Ok(_) => (true, Some((registry, name))),
                Err(e) => {
                    return JsonRpcResponse::error(
                        request.id.clone(),
                        INTERNAL_ERROR,
                        e.to_string(),
                    )
                }
            }
        } else {
            (false, None)
        }
    };

    if let Some((registry, name)) = promoted {
        // Reset the breaker that gates dialing, not the registry's badge state.
        if let Some(health) = crate::providers::failover::global_health() {
            if health.reset(&name).await {
                info!(name = %name, "set as default; failover circuit reset");
            }
        }
        info!(name = %name, providers = ?registry.list_providers(), "Provider set as default in multi-registry");
    }

    refresh_selectable_publication(config, multi_registry, &params.name, constructed).await;

    // Broadcast event
    let timestamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as i64;

    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("providers".to_string()),
        value: json!({ "action": "set_default", "provider": params.name }),
        timestamp,
    });

    if let Err(e) = event_bus.publish_gateway_event(&event) {
        error!(error = %e, "Failed to broadcast event");
    }

    info!(name = %params.name, "Default provider set");
    JsonRpcResponse::success(request.id.clone(), json!({ "ok": true }))
}

// ============================================================================
// Catalog (chat-side picker)
// ============================================================================

/// `providers.catalog` — return the chat-side provider/model catalog joined
/// with per-user credential state. Drives the chat-window model picker.
///
/// Equivalent in shape to openclaw's `models.list { view }`. Aleph's Rust
/// implementation differs in two ways:
/// 1. Catalogue data is read directly from compile-time `Lazy<HashMap>`
///    constants — no async I/O on the hot path, no TTL cache, no
///    generation counter required.
/// 2. Credential filtering uses the already-populated
///    `config.providers[name].{verified, api_key}` fields, eliminating
///    openclaw's parallel `auth checker` round-trip.
pub async fn handle_catalog(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    use crate::providers::catalog;
    use crate::providers::metadata::Modality;
    use crate::providers::presets as chat_presets;

    let params: CatalogParams = match request.params {
        Some(ref v) if !v.is_null() => match serde_json::from_value(v.clone()) {
            Ok(p) => p,
            Err(e) => {
                return JsonRpcResponse::error(
                    request.id,
                    INVALID_PARAMS,
                    format!("invalid params: {e}"),
                );
            }
        },
        _ => CatalogParams::default(),
    };

    let config_guard = config.read().await;
    let default_provider = config_guard.general.default_provider.clone();
    // Read inventory against the same configuration as the roster; the
    // process-local lookup never fetches from the vendor.
    let providers = config_guard.providers.clone();
    let preset_overrides = config_guard.presets_override.clone();
    let discovered: std::collections::HashMap<_, Vec<_>> = providers
        .keys()
        .filter_map(|name| {
            crate::providers::model_catalog::discovery::configured_inventory(
                &config,
                &config_guard,
                name,
                |provider, _| resolve_api_key(provider, &vault),
            )
            .map(|listing| {
                (
                    name.clone(),
                    listing.models.into_iter().map(|model| model.id).collect(),
                )
            })
        })
        .collect();
    drop(config_guard);

    let entries = catalog::presets_for_modality(Modality::Chat);
    let view = match params.view() {
        Ok(v) => v,
        Err(e) => {
            // Unknown `view` value: fail-closed. Widening silently to `All`
            // would have leaked rows the caller did not ask for, so return
            // INVALID_PARAMS and let the caller fix the typo.
            return JsonRpcResponse::error(request.id, INVALID_PARAMS, e.to_string());
        }
    };

    let mut items: Vec<CatalogEntry> = Vec::new();
    for entry in entries {
        // Built-in template (always present for chat entries returned by
        // catalog::presets_for_modality). Phase 2 folded
        // display_name/modalities/homepage/notes into the preset itself,
        // so this is the single source of truth — no metadata-map fallback.
        let Some(preset) = chat_presets::get_preset(entry.name) else {
            continue;
        };
        // A provider configured under an *alias* (`kimi` for `moonshot`)
        // attaches to the canonical row rather than falling through to
        // the custom section — aliases are resolution keys, and the
        // enumeration above is canonical-only since this round. The
        // matched config key doubles as the vault key (`ai:<name>`), so
        // it is tracked alongside the config.
        let (cfg_name, cfg) = match providers.get_key_value(entry.name).or_else(|| {
            preset
                .aliases
                .iter()
                .find_map(|a| providers.get_key_value(*a))
        }) {
            Some((n, c)) => (n.as_str(), Some(c)),
            None => (entry.name, None),
        };
        let api_key = resolve_api_key(cfg_name, &vault);
        let has_api_key = api_key.is_some() || cfg.and_then(|c| c.api_key.as_ref()).is_some();
        let verified = cfg.is_some_and(|c| c.verified);
        let enabled = cfg.is_some_and(|c| c.enabled);
        let models = cfg.map(|c| c.models.clone()).unwrap_or_default();

        let display_name = preset
            .display_name
            .map_or_else(|| entry.name.to_string(), String::from);

        // Per-model metadata for the default model, via the one join
        // point (`ModelRecord::resolve`) rather than a hand-written
        // capability + cost + endpoint lookup. Best-effort: unknown /
        // unpriced families leave the JSON fields absent
        // (skip_serializing_if). This is the R7 "enable the LLM" surface —
        // reference data the picker and the model can reason over, not an
        // auto-router.
        let record = crate::providers::model_catalog::ModelRecord::resolve(
            entry.name,
            preset.default_model,
            Some(preset.base_url),
            crate::providers::model_catalog::ModelSource::PresetDefault,
            None,
        );

        let effective = chat_presets::get_merged_preset(entry.name, &preset_overrides);
        let base_url = cfg
            .and_then(|c| c.base_url.as_deref())
            .or_else(|| effective.as_ref().map(|p| p.base_url.as_str()));
        let protocol = cfg
            .and_then(|c| c.protocol.as_deref())
            .or_else(|| effective.as_ref().map(|p| p.protocol.as_str()));
        let mut roster = chat_presets::model_roster(
            entry.name,
            if models.is_empty() {
                let d = preset.default_model;
                if d.is_empty() {
                    Vec::new()
                } else {
                    vec![d.to_string()]
                }
            } else {
                models.clone()
            },
            if models.is_empty() {
                ModelSource::PresetDefault
            } else {
                ModelSource::Configured
            },
            discovered
                .get(cfg_name)
                .map(Vec::as_slice)
                .unwrap_or_default(),
            base_url,
            protocol,
            cfg.map_or(&[], |c| c.model_defs.as_slice()),
        );
        if effective.is_some() {
            chat_presets::append_catalog_models(&mut roster, entry.name, base_url, protocol);
        }

        items.push(CatalogEntry {
            id: entry.name.to_string(),
            display_name,
            default_model: preset.default_model.to_string(),
            base_url: preset.base_url.to_string(),
            protocol: preset.protocol.to_string(),
            color: preset.color.to_string(),
            homepage: preset.homepage.map(String::from),
            notes: preset.description.map(String::from),
            signup_url: preset.signup_url.map(String::from),
            aliases: preset.aliases.iter().map(|s| s.to_string()).collect(),
            modalities: preset
                .modalities
                .iter()
                .map(|m| m.as_str().to_string())
                .collect(),
            models,
            has_api_key,
            verified,
            enabled,
            is_default: default_provider.as_deref() == Some(entry.name),
            // Derived from the preset, so a client never has to keep its
            // own list of which providers log in versus paste a key — the
            // Panel kept one, and it went stale.
            auth_kind: if crate::gateway::handlers::oauth::is_supported_oauth_provider(entry.name) {
                AuthKind::OAuth
            } else {
                AuthKind::ApiKey
            },
            endpoint: record.endpoint.as_str().to_string(),
            requires_explicit_model: preset.requires_explicit_model,
            // The same bit `probe::supports_model_listing` answers for the
            // health sweep and the discovery leaf, surfaced so a client can
            // render manual entry instead of a refresh button that can only
            // ever fail for these six presets. "Same bit" is now one
            // function rather than three hand-copies that happened to agree.
            discoverable: preset.supports_health_check,
            roster,
        });
    }

    // Custom providers: user-defined entries in `config.providers` with no
    // matching built-in chat preset (e.g. an OpenAI-compatible relay added via
    // `providers.create`). The catalog above is preset-driven, so without this
    // a fully configured custom provider stays invisible to the model picker.
    let preset_ids: std::collections::HashSet<&str> = items.iter().map(|i| i.id.as_str()).collect();
    let mut custom: Vec<CatalogEntry> = Vec::new();
    for (name, cfg) in providers.iter() {
        // Custom = no built-in preset answers to this name, canonical *or*
        // alias (an alias-keyed config attached to its canonical row above).
        if preset_ids.contains(name.as_str()) || chat_presets::get_preset(name).is_some() {
            continue;
        }
        let api_key = resolve_api_key(name, &vault);
        let has_api_key = api_key.is_some() || cfg.api_key.is_some();
        let default_model = cfg.models.first().cloned().unwrap_or_default();
        let record = crate::providers::model_catalog::ModelRecord::resolve(
            name,
            &default_model,
            cfg.base_url.as_deref(),
            crate::providers::model_catalog::ModelSource::Configured,
            cfg.model_defs.iter().find(|d| d.id == default_model),
        );
        custom.push(CatalogEntry {
            id: name.clone(),
            display_name: name.clone(),
            default_model,
            base_url: cfg.base_url.clone().unwrap_or_default(),
            protocol: cfg.protocol.clone().unwrap_or_else(|| "openai".to_string()),
            color: cfg.color.clone(),
            homepage: None,
            notes: None,
            signup_url: None,
            aliases: Vec::new(),
            modalities: vec![Modality::Chat.as_str().to_string()],
            models: cfg.models.clone(),
            has_api_key,
            verified: cfg.verified,
            enabled: cfg.enabled,
            is_default: default_provider.as_deref() == Some(name.as_str()),
            auth_kind: AuthKind::ApiKey,
            endpoint: record.endpoint.as_str().to_string(),
            // Custom providers are operator-defined: whatever they listed
            // in `models` is the roster, so there is never a "no default
            // shipped" state to announce.
            requires_explicit_model: false,
            // No preset to opt out, and the endpoint is OpenAI-compatible
            // by construction, so a `/models` probe is worth offering.
            discoverable: true,
            roster: chat_presets::model_roster(
                name,
                cfg.models.clone(),
                ModelSource::Configured,
                discovered.get(name).map(Vec::as_slice).unwrap_or_default(),
                cfg.base_url.as_deref(),
                cfg.protocol.as_deref(),
                &cfg.model_defs,
            ),
        });
    }
    items.append(&mut custom);

    // Apply the requested credential view filter to the merged catalog.
    items.retain(|item| match view {
        CatalogView::Configured => item.verified && item.enabled,
        CatalogView::Available => item.has_api_key,
        CatalogView::All => true,
    });

    JsonRpcResponse::success(
        request.id,
        serde_json::to_value(CatalogResult { items }).unwrap_or_else(|_| json!({ "items": [] })),
    )
}

#[cfg(test)]
mod default_promotion_tests {
    use super::*;
    use crate::gateway::security::store::SecurityStore;
    use crate::providers::DefaultProviderHandle;

    tokio::task_local! {
        static CHECK_PROMOTION_LOCK: ();
    }

    pub(super) fn assert_promotion_holds_write_lock(config: &RwLock<Config>) {
        if CHECK_PROMOTION_LOCK.try_with(|_| ()).is_ok() {
            assert!(
                config.try_read().is_err(),
                "transport published outside Config write lock"
            );
        }
    }

    #[tokio::test]
    async fn waiting_renewal_observes_promotion_before_installing_new_bearer() {
        // The chatgpt route epoch is shared even by otherwise independent vaults.
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        const PROVIDER: &str = "chatgpt";
        const BEARER_KEY: &str = "ai:chatgpt";
        const GRANT_KEY: &str = "ai:chatgpt:oauth";
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        vault
            .store_secret_batch([(BEARER_KEY, "old-fixture"), (GRANT_KEY, "old-grant")])
            .unwrap();
        let mut provider = crate::config::ProviderConfig::test_config("org/model");
        provider.api_key = None;
        provider.protocol = Some("openai".into());
        provider.base_url = Some("http://127.0.0.1:1/v1".into());
        provider.verified = true;
        let transport = |bearer: &str| {
            let mut pc = provider.clone();
            pc.api_key = Some(bearer.into());
            crate::providers::create_provider(PROVIDER, pc).unwrap()
        };
        let boot = transport("boot-fixture");
        let registry = Arc::new(crate::thinker::MultiProviderRegistry::new(
            PROVIDER.into(),
            boot,
        ));
        let boot = registry.current();
        let mut cfg = Config::default();
        cfg.providers.insert(PROVIDER.into(), provider.clone());
        let config = Arc::new(RwLock::new(cfg));
        let bus = Arc::new(GatewayEventBus::new());
        let request = JsonRpcRequest::new("providers.setDefault", None, Some(json!(1)));
        let params = SetDefaultParams {
            name: PROVIDER.into(),
        };
        let (persisting, persisted) = tokio::sync::oneshot::channel();
        let (release, resume) = tokio::sync::oneshot::channel();
        let promote = set_default_provider_inner(
            &request,
            &params,
            &config,
            &bus,
            Some(&registry),
            Some(&vault),
            async move |_| {
                persisting.send(()).unwrap();
                resume.await.unwrap();
                Ok(())
            },
        );
        let verify_and_renew = async {
            persisted.await.unwrap();
            assert!(config.try_read().is_err());
            assert!(Arc::ptr_eq(&registry.current(), &boot));
            release.send(()).unwrap();
            // With no queued readers or writers, the registration probe
            // distinguishes the write guard from an unlocked Config.
            tokio::task::yield_now().await;
            let config = config.read().await;
            let mounted = registry.current();
            assert!(mounted
                .as_http_provider()
                .unwrap()
                .matches_configured_transport(PROVIDER, "openai", "old-fixture", |_| true,));
            let (_, _, epoch) = vault
                .oauth_refresh_snapshot(&config, PROVIDER, BEARER_KEY, GRANT_KEY)
                .unwrap()
                .unwrap();
            let renewed = transport("new-fixture");
            assert_eq!(
                vault
                    .refresh_secrets_if_current(
                        PROVIDER,
                        epoch,
                        [(BEARER_KEY, "old-fixture"), (GRANT_KEY, "old-grant")],
                        [(BEARER_KEY, "new-fixture"), (GRANT_KEY, "new-grant")],
                        || registry.register(PROVIDER.into(), renewed),
                    )
                    .unwrap(),
                Some(())
            );
        };
        let (response, ()) =
            tokio::join!(biased; CHECK_PROMOTION_LOCK.scope((), promote), verify_and_renew);
        assert!(response.error.is_none(), "{:?}", response.error);
        assert!(registry
            .current()
            .as_http_provider()
            .unwrap()
            .matches_configured_transport(PROVIDER, "openai", "new-fixture", |_| true,));
    }
}
