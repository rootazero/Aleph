use super::dto::{same_connection, vault_key, SearchBackendDto, SearchConfigDto};
use crate::config::types::SearchBackendConfig;
use crate::config::Config;
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::handlers::{
    fetch_config::{invalidate_shared_firecrawl, FetchContext},
    normalize_optional_string, present, CredentialChange,
};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::sync_primitives::Arc;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashSet;
use tokio::sync::RwLock;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BackendPatch {
    name: String,
    provider_type: Option<String>,
    api_key: Option<String>,
    #[serde(default, deserialize_with = "present")]
    base_url: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    engine_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    engines: Option<Option<String>>,
    allow_private_upstream: Option<bool>,
}

impl From<SearchBackendDto> for BackendPatch {
    fn from(dto: SearchBackendDto) -> Self {
        Self {
            name: dto.name,
            provider_type: dto.provider_type,
            api_key: dto.api_key,
            base_url: Some(dto.base_url),
            engine_id: Some(dto.engine_id),
            engines: Some(dto.engines),
            allow_private_upstream: Some(dto.allow_private_upstream),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchPatch {
    enabled: Option<bool>,
    default_provider: Option<String>,
    max_results: Option<usize>,
    timeout_seconds: Option<u64>,
    pii_enabled: Option<bool>,
    pii_scrub_email: Option<bool>,
    pii_scrub_phone: Option<bool>,
    pii_scrub_ssn: Option<bool>,
    pii_scrub_credit_card: Option<bool>,
    #[serde(default)]
    backends: Vec<BackendPatch>,
}

impl From<SearchConfigDto> for SearchPatch {
    fn from(dto: SearchConfigDto) -> Self {
        Self {
            enabled: Some(dto.enabled),
            default_provider: Some(dto.default_provider),
            max_results: Some(usize::try_from(dto.max_results).unwrap_or(usize::MAX)),
            timeout_seconds: Some(dto.timeout_seconds),
            pii_enabled: Some(dto.pii_enabled),
            pii_scrub_email: Some(dto.pii_scrub_email),
            pii_scrub_phone: Some(dto.pii_scrub_phone),
            pii_scrub_ssn: Some(dto.pii_scrub_ssn),
            pii_scrub_credit_card: Some(dto.pii_scrub_credit_card),
            backends: dto.backends.into_iter().map(Into::into).collect(),
        }
    }
}

/// Update a Search configuration, accepting both complete legacy forms and targeted patches.
pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    context: impl Into<FetchContext>,
) -> JsonRpcResponse {
    let context = context.into();
    let vault = context.vault.clone();
    let mut fetch_refresh = Ok(());
    let invalid =
        |message: String| JsonRpcResponse::error(request.id.clone(), INVALID_PARAMS, message);
    let internal =
        |message: String| JsonRpcResponse::error(request.id.clone(), INTERNAL_ERROR, message);
    let Some(mut params) = request.params else {
        return invalid("Missing params".into());
    };
    let is_patch = params.get("patch").is_some();
    let fields = if is_patch {
        &mut params["patch"]
    } else {
        &mut params
    };
    let patch: SearchPatch = match if is_patch {
        serde_json::from_value(fields.clone())
    } else {
        serde_json::from_value::<SearchConfigDto>(fields.clone()).map(Into::into)
    } {
        Ok(patch) => patch,
        Err(_) => return invalid("Invalid Search configuration parameters".into()),
    };
    let max_results = crate::search::MAX_SEARCH_RESULTS;
    if patch
        .max_results
        .is_some_and(|value| !(1..=max_results).contains(&value))
    {
        return invalid(format!("max_results must be between 1 and {max_results}"));
    }
    if patch
        .timeout_seconds
        .is_some_and(|value| !(1..=300).contains(&value))
    {
        return invalid("timeout_seconds must be between 1 and 300".into());
    }

    let firecrawl_touched = patch.backends.iter().any(|row| row.name == "firecrawl");
    let search_changed = patch.enabled.is_some()
        || patch.default_provider.is_some()
        || patch.max_results.is_some()
        || patch.timeout_seconds.is_some()
        || !patch.backends.is_empty();
    let privacy_changed = [
        patch.pii_enabled,
        patch.pii_scrub_email,
        patch.pii_scrub_phone,
        patch.pii_scrub_ssn,
        patch.pii_scrub_credit_card,
    ]
    .iter()
    .any(Option::is_some);
    let mut sections = Vec::new();
    let mut key_changes = Vec::new();
    {
        let mut cfg = config.write().await;
        let mut next = cfg.clone();
        let mut shared_firecrawl_changed = false;
        if search_changed {
            sections.push("search");
            let search = next.search.get_or_insert_with(Default::default);
            search.enabled = patch.enabled.unwrap_or(search.enabled);
            let default_change = patch
                .default_provider
                .filter(|name| *name != search.default_provider);
            search.max_results = patch.max_results.unwrap_or(search.max_results);
            search.timeout_seconds = patch.timeout_seconds.unwrap_or(search.timeout_seconds);

            let factories = crate::search::ProviderFactoryRegistry::with_defaults();
            let known_types = is_patch.then(|| factories.known_provider_types());
            let mut unique = HashSet::new();
            for change in patch.backends {
                if is_patch
                    && (change.name.trim().is_empty()
                        || change.name != change.name.trim()
                        || !unique.insert(change.name.clone()))
                {
                    return invalid(
                        "Search backend names must be nonempty, trimmed and unique".into(),
                    );
                }
                let stored = search.backends.get(&change.name);
                let provider_type = stored
                    .map(|row| row.provider_type.as_str())
                    .or(change.provider_type.as_deref())
                    .unwrap_or(&change.name);
                if let Some(known) = &known_types {
                    if stored.is_none() {
                        if !known.contains(&provider_type) {
                            return invalid(format!(
                                "Unknown search provider type: {provider_type}"
                            ));
                        }
                        if change.name == "firecrawl" && provider_type != "firecrawl" {
                            return invalid(
                                "The firecrawl name is reserved for the Firecrawl provider".into(),
                            );
                        }
                    }
                    if change
                        .provider_type
                        .as_deref()
                        .is_some_and(|value| value != provider_type)
                    {
                        return invalid(
                            "An existing search backend retains its provider type".into(),
                        );
                    }
                }
                let mut row = stored.cloned().unwrap_or_else(|| SearchBackendConfig {
                    provider_type: provider_type.into(),
                    api_key: None,
                    base_url: None,
                    engine_id: None,
                    engines: None,
                    min_request_interval_ms: None,
                    verified: false,
                    allow_private_upstream: false,
                });
                let previous_key = match vault.get_secret(&vault_key(&change.name)) {
                    Ok(value) => value.map(|secret| secret.expose().to_owned()),
                    Err(_) => return internal("Failed to read search API key".into()),
                };
                if let Some(value) = change.base_url {
                    row.base_url = normalize_optional_string(value);
                }
                if let Some(value) = change.engine_id {
                    row.engine_id = normalize_optional_string(value);
                }
                if let Some(value) = change.engines {
                    row.engines = normalize_optional_string(value);
                }
                row.allow_private_upstream = change
                    .allow_private_upstream
                    .unwrap_or(row.allow_private_upstream);
                if let Some(preset) = aleph_protocol::search::preset(provider_type) {
                    if preset.needs_base_url
                        && row
                            .base_url
                            .as_deref()
                            .is_none_or(|value| value.trim().is_empty())
                    {
                        return invalid(format!(
                            "Search backend '{}' ({}) requires a base_url",
                            change.name, preset.display_name
                        ));
                    }
                    if preset.needs_engine_id
                        && row
                            .engine_id
                            .as_deref()
                            .is_none_or(|value| value.trim().is_empty())
                    {
                        return invalid(format!(
                            "Search backend '{}' ({}) requires an engine_id",
                            change.name, preset.display_name
                        ));
                    }
                }
                let new_key = normalize_optional_string(change.api_key)
                    .filter(|key| previous_key.as_ref().or(row.api_key.as_ref()) != Some(key));
                // Validate the effective credential without writing it to the vault
                // or keeping the replacement in the saved configuration.
                let mut candidate = row.clone();
                candidate.api_key = new_key
                    .clone()
                    .or(candidate.api_key)
                    .or_else(|| previous_key.clone());
                if factories
                    .build_for_reload(&change.name, &candidate, next.ssrf.allow_private_network)
                    .is_err()
                {
                    return invalid(format!("Cannot construct Search backend '{}'", change.name));
                }
                if new_key.is_some() || !stored.is_some_and(|prior| same_connection(prior, &row)) {
                    next.search_probe_witnesses.remove(&change.name);
                    row.verified = false;
                }
                if change.name == "firecrawl" {
                    shared_firecrawl_changed |= stored.is_none()
                        || new_key.is_some()
                        || stored.and_then(|prior| prior.base_url.as_ref())
                            != row.base_url.as_ref();
                }
                if let Some(replacement) = new_key {
                    row.api_key = None;
                    key_changes.push(CredentialChange {
                        key: vault_key(&change.name),
                        previous: previous_key,
                        replacement,
                    });
                }
                search.backends.insert(change.name, row);
            }
            if let Some(name) = default_change {
                if is_patch && !search.backends.get(&name).is_some_and(|row| row.verified) {
                    return invalid(
                        "The default Search backend must have a verified saved connection".into(),
                    );
                }
                search.default_provider = name;
            }
            if is_patch && search.enabled && !search.backends.contains_key(&search.default_provider)
            {
                return invalid(
                    "Set a verified default Search backend before enabling Search".into(),
                );
            }
        }

        if shared_firecrawl_changed && invalidate_shared_firecrawl(&mut next) {
            sections.push("fetch");
        }

        if CredentialChange::apply_all(&vault, &key_changes).is_err() {
            if firecrawl_touched {
                let _ = context.refresh(&mut cfg);
            }
            return internal("Failed to store search API key".into());
        }
        if privacy_changed {
            sections.extend(
                [
                    (patch.pii_enabled, "privacy.pii_filtering"),
                    (patch.pii_scrub_email, "privacy.email"),
                    (patch.pii_scrub_phone, "privacy.phone"),
                    (patch.pii_scrub_ssn, "privacy.id_card"),
                    (patch.pii_scrub_credit_card, "privacy.bank_card"),
                ]
                .into_iter()
                .filter_map(|(value, section)| value.map(|_| section)),
            );
        }
        if !sections.is_empty() {
            let saved = if privacy_changed {
                next.save_search_settings(&sections, |privacy| {
                    if let Some(enabled) = patch.pii_enabled {
                        privacy.pii_filtering = enabled;
                    }
                    for (action, enabled) in [
                        (&mut privacy.email, patch.pii_scrub_email),
                        (&mut privacy.phone, patch.pii_scrub_phone),
                        (&mut privacy.id_card, patch.pii_scrub_ssn),
                        (&mut privacy.bank_card, patch.pii_scrub_credit_card),
                    ] {
                        if let Some(enabled) = enabled {
                            action.set_detection_enabled(enabled);
                        }
                    }
                })
            } else {
                next.save_incremental(&sections)
            };
            if let Err(error) = saved {
                CredentialChange::restore_all(&vault, &key_changes);
                if firecrawl_touched {
                    let _ = context.refresh(&mut cfg);
                }
                return internal(format!("Failed to save config: {error}"));
            }
            *cfg = next;
            if firecrawl_touched {
                fetch_refresh = context.refresh(&mut cfg);
            }
        }
        if privacy_changed {
            crate::pii::PiiEngine::reload(cfg.privacy.clone());
        }
    }

    let impact = if search_changed {
        let cfg = config.read().await;
        let landed =
            crate::config::live_apply::apply_live_sections(&cfg, &["search"], None, None).await;
        crate::config::classify_verified("search", &landed)
    } else {
        crate::config::ReloadImpact::Live
    };

    if let Err(message) = fetch_refresh {
        return internal(message.into());
    }
    if let Some(backends) = fields.get_mut("backends").and_then(Value::as_array_mut) {
        for backend in backends {
            if let Some(row) = backend.as_object_mut() {
                row.remove("api_key");
                row.remove("base_url");
            }
        }
    }
    if let Some(body) = fields.as_object_mut() {
        body.remove("idempotency_key");
    }
    let _ = event_bus.publish_gateway_event(&GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("search".into()),
        value: fields.clone(),
        timestamp: chrono::Utc::now().timestamp_millis(),
    }));
    JsonRpcResponse::success(
        request.id,
        serde_json::json!({
            "success": true, "reload_impact": impact.wire(impact.user_hint_zh())
        }),
    )
}
