//! `search.test` — probe one backend and record the outcome.
//!
//! # Why this file has no provider names in it
//!
//! It used to be a nine-arm `match` on `provider_type`, each arm calling a
//! concrete `XxxProvider::new(...)` and carrying its own "API key is required
//! for X" copy — a second implementation of "build a provider from a config",
//! sitting next to `ProviderFactoryRegistry`, which exists to be the first
//! one. Two consequences, both live:
//!
//! * A tenth backend would get a provider, a factory, a config shape and a
//!   Panel card, and its Test button would answer `Unknown provider type` —
//!   the tail arm was the only thing that told you the two lists had drifted,
//!   and it said it to the operator rather than to the build.
//! * The arms restated the factories' construction rules (which field is
//!   mandatory for whom) from memory. `searxng` needing a `base_url` was
//!   written down in three places: the factory, the preset table the form is
//!   built from, and here.
//!
//! Now the factory builds it and `aleph_protocol::search`'s preset table
//! explains a refusal. What is left that is genuinely this file's own is the
//! probe (a one-result live search) and the `verified` bookkeeping.

use super::dto::{resolve_api_key, same_connection, vault_key};
use crate::config::types::SearchBackendConfig;
use crate::config::Config;
use crate::gateway::handlers::{
    normalize_optional_string, parse_params, present, ConnectionTestMode,
};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::security::SharedTokenManager;
use crate::search::{ProviderFactoryRegistry, SearchOptions};
use crate::sync_primitives::Arc;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SearchTestResult {
    pub success: bool,
    pub message: String,
    #[serde(default)]
    pub verified: bool,
}

impl SearchTestResult {
    fn failed(message: impl Into<String>) -> Self {
        Self {
            success: false,
            message: message.into(),
            verified: false,
        }
    }
}

/// Why the factory refused to build this backend, phrased for the operator
/// looking at the form.
///
/// Derived from the same preset table the form's fields come from, so the
/// sentence names a field that is actually on screen. The factory itself
/// answers `Ok(None)` for every refusal and logs the reason at WARN; that is
/// right for boot (one skipped backend must not abort the load) and useless
/// for a button whose entire job is to say what is wrong.
fn missing_requirement(provider_type: &str, backend: &SearchBackendConfig) -> Option<String> {
    let preset = aleph_protocol::search::preset(provider_type)?;
    let blank = |v: &Option<String>| v.as_deref().is_none_or(|s| s.trim().is_empty());
    if preset.needs_api_key && blank(&backend.api_key) {
        return Some(format!("API key is required for {}", preset.display_name));
    }
    if preset.needs_base_url && blank(&backend.base_url) {
        return Some(format!("Base URL is required for {}", preset.display_name));
    }
    if preset.needs_engine_id && blank(&backend.engine_id) {
        return Some(format!(
            "Search engine ID is required for {}",
            preset.display_name
        ));
    }
    None
}

/// Test a search backend connection
pub async fn handle_test(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    test_connection(request, config, vault, probe_with_timeout).await
}

pub(super) async fn test_connection(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
    probe: impl AsyncFn(&SearchBackendConfig, u64, bool) -> SearchTestResult,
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
        engine_id: Option<Option<String>>,
        #[serde(default, deserialize_with = "present")]
        engines: Option<Option<String>>,
    }

    let params: Params = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let read_error = || {
        JsonRpcResponse::error(
            request.id.clone(),
            INTERNAL_ERROR,
            "Failed to read search API key",
        )
    };
    let key = vault_key(&params.name);
    let (saved, timeout_seconds, allow_private_network, witness) = {
        let mut cfg = config.write().await;
        let mut saved = cfg
            .search
            .as_ref()
            .and_then(|s| s.backends.get(&params.name))
            .cloned();
        let mut witness = None;
        if let Some(row) = &mut saved {
            let Ok((value, credential)) = vault.secret_snapshot(&key) else {
                return read_error();
            };
            if let Some(value) = value {
                row.api_key = Some(value.expose().to_owned());
            }
            if params.mode != ConnectionTestMode::Draft {
                let identity = cfg
                    .search_probe_witnesses
                    .entry(params.name.clone())
                    .or_default();
                witness = Some((identity.clone(), credential));
            }
        }
        let timeout = cfg
            .search
            .as_ref()
            .map_or(10, |search| search.timeout_seconds);
        (saved, timeout, cfg.ssrf.allow_private_network, witness)
    };
    if params.mode == ConnectionTestMode::Saved
        && (saved.is_none()
            || params.provider_type.is_some()
            || params.api_key.is_some()
            || params.base_url.is_some()
            || params.engine_id.is_some()
            || params.engines.is_some())
    {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            "Saved Search test requires an existing backend and no connection overrides",
        );
    }

    let mut backend = saved.clone().unwrap_or_else(|| SearchBackendConfig {
        provider_type: params.name.clone(),
        api_key: resolve_api_key(&params.name, &vault),
        base_url: None,
        engine_id: None,
        engines: None,
        min_request_interval_ms: None,
        verified: false,
        allow_private_upstream: false,
    });
    if let Some(provider_type) = params.provider_type {
        backend.provider_type = provider_type;
    }
    if let Some(key) = normalize_optional_string(params.api_key) {
        backend.api_key = Some(key);
    }
    if let Some(value) = params.base_url {
        backend.base_url = normalize_optional_string(value);
    }
    if let Some(value) = params.engine_id {
        backend.engine_id = normalize_optional_string(value);
    }
    if let Some(value) = params.engines {
        backend.engines = normalize_optional_string(value);
    }
    // The same Core network policy applies to drafts. Private-upstream opt-in
    // is effective once saved, so the test uses the persisted authorization.
    backend.min_request_interval_ms = Some(0);
    let mut result = probe(&backend, timeout_seconds, allow_private_network).await;
    if let Some(key) = &backend.api_key {
        if !key.is_empty() {
            result.message = result.message.replace(key, "[REDACTED]");
        }
    }

    if let Some((identity, credential)) = witness.filter(|_| {
        result.success
            && saved
                .as_ref()
                .is_some_and(|row| same_connection(row, &backend))
    }) {
        let mut cfg = config.write().await;
        if cfg
            .search_probe_witnesses
            .get(&params.name)
            .is_some_and(|current| Arc::ptr_eq(&identity, current))
            && cfg.ssrf.allow_private_network == allow_private_network
            && cfg
                .search
                .as_ref()
                .is_some_and(|search| search.timeout_seconds == timeout_seconds)
        {
            let receipt = vault.with_current_secret(&key, &credential, |value| {
                let current = cfg
                    .search
                    .as_ref()
                    .and_then(|search| search.backends.get(&params.name));
                let Some(mut current) = current.cloned() else {
                    return Ok(false);
                };
                if let Some(value) = value {
                    current.api_key = Some(value.expose().to_owned());
                }
                result.verified = same_connection(&current, &backend);
                if !result.verified || current.verified {
                    return Ok(false);
                }
                save_verification(&mut cfg, &params.name).map(|()| true)
            });
            match receipt {
                Err(_) => return read_error(),
                Ok(Some(Err(error))) => {
                    return JsonRpcResponse::error(
                        request.id,
                        INTERNAL_ERROR,
                        format!("Failed to save Search verification: {error}"),
                    )
                }
                Ok(Some(Ok(true))) => {
                    super::publish_search(&cfg);
                }
                _ => {}
            }
        }
    }

    JsonRpcResponse::success(request.id, serde_json::json!(result))
}

fn save_verification(cfg: &mut Config, name: &str) -> crate::error::Result<()> {
    let mark = |cfg: &mut Config, verified| {
        cfg.search
            .as_mut()
            .and_then(|search| search.backends.get_mut(name))
            .expect("current backend")
            .verified = verified;
    };
    mark(cfg, true);
    cfg.save_incremental(&["search"])
        .inspect_err(|_| mark(cfg, false))
}

/// Build the backend through the factory and ask it one real question.
///
/// Split out of the handler so the construction half is testable without a
/// `JsonRpcRequest`, a `Config` or a vault — see the census below, which runs
/// every preset through it and never reaches the network because every one of
/// them stops at a missing credential first.
async fn probe_with_timeout(
    backend: &SearchBackendConfig,
    timeout_seconds: u64,
    allow_private_network: bool,
) -> SearchTestResult {
    let factories = ProviderFactoryRegistry::with_defaults();
    let provider = match factories.build("search.test", backend, allow_private_network) {
        Ok(Some(p)) => p,
        Ok(None) => {
            let message = missing_requirement(&backend.provider_type, backend).unwrap_or_else(|| {
                if aleph_protocol::search::preset(&backend.provider_type).is_some() {
                    "Could not initialize the search provider. Check its endpoint and the Gateway network policy.".into()
                } else {
                    format!("Unknown provider type: {}", backend.provider_type)
                }
            });
            return SearchTestResult::failed(message);
        }
        Err(e) => return SearchTestResult::failed(format!("Failed to create provider: {e}")),
    };

    let opts = SearchOptions {
        max_results: 1,
        timeout_seconds,
        ..Default::default()
    };
    match provider.search("test", &opts).await {
        Ok(_) => SearchTestResult {
            success: true,
            message: "Connection successful".to_string(),
            verified: false,
        },
        Err(e) => SearchTestResult::failed(format!("Search failed: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn blank(provider_type: &str) -> SearchBackendConfig {
        SearchBackendConfig {
            provider_type: provider_type.to_string(),
            api_key: None,
            base_url: None,
            engine_id: None,
            engines: None,
            min_request_interval_ms: Some(0),
            verified: false,
            allow_private_upstream: false,
        }
    }

    /// Every card the Panel offers has to be reachable by the button on it.
    ///
    /// The old nine-arm `match` made this a promise nobody checked: a backend
    /// added to the factory and the preset table but not to the arm list got
    /// `Unknown provider type`, and the only way to find out was to click it.
    /// The assertion is on the *phrase*, because that is the one answer this
    /// handler must never give about a backend it ships a card for.
    ///
    /// No network: every preset either needs a credential (so `probe` stops at
    /// `missing_requirement`) or is DuckDuckGo, which is excluded here and
    /// covered by `duckduckgo_constructs_without_credentials` in the factory.
    #[tokio::test]
    async fn no_advertised_backend_answers_unknown_provider_type() {
        for preset in aleph_protocol::search::CONFIGURABLE_SEARCH_PROVIDERS {
            if !(preset.needs_api_key || preset.needs_base_url || preset.needs_engine_id) {
                continue; // would go to the network; see doc comment
            }
            let result = probe_with_timeout(&blank(preset.name), 10, false).await;
            assert!(
                !result.success,
                "{}: a blank config must not pass",
                preset.name
            );
            assert!(
                !result.message.contains("Unknown provider type"),
                "`{}` is offered as a card but the test face does not recognise it: {}",
                preset.name,
                result.message
            );
        }
    }

    /// A refusal has to name the field the operator can fill in. "Failed" with
    /// no noun is the apology this codebase spends its notes avoiding.
    #[test]
    fn a_refusal_names_the_field_that_is_missing() {
        for preset in aleph_protocol::search::CONFIGURABLE_SEARCH_PROVIDERS {
            let backend = blank(preset.name);
            let msg = missing_requirement(preset.name, &backend);
            if preset.needs_api_key {
                let msg = msg.expect("a backend needing a key must say so");
                assert!(msg.contains("API key"), "{}: {msg}", preset.name);
                assert!(msg.contains(preset.display_name), "{}: {msg}", preset.name);
            } else if preset.needs_base_url {
                let msg = msg.expect("a backend needing a base_url must say so");
                assert!(msg.contains("Base URL"), "{}: {msg}", preset.name);
            } else if preset.needs_engine_id {
                let msg = msg.expect("a backend needing an engine_id must say so");
                assert!(msg.contains("engine ID"), "{}: {msg}", preset.name);
            } else {
                assert!(
                    msg.is_none(),
                    "{} requires nothing, so nothing is missing: {msg:?}",
                    preset.name
                );
            }
        }
    }

    /// Whitespace is not a credential. The form posts what is in the box, and
    /// a box holding a space used to reach `TavilyProvider::new`, which only
    /// rejected the empty string — so the probe went to the network with a
    /// blank key and reported an auth failure instead of an unfilled field.
    #[test]
    fn an_all_whitespace_credential_is_treated_as_absent() {
        let mut backend = blank("tavily");
        backend.api_key = Some("   ".to_string());
        assert!(missing_requirement("tavily", &backend).is_some());
    }

    /// A `provider_type` no factory claims is the one case where "unknown" is
    /// the true answer, and it must still be reported rather than swallowed.
    #[tokio::test]
    async fn a_genuinely_unknown_provider_type_still_says_so() {
        let result = probe_with_timeout(&blank("brrrrave"), 10, false).await;
        assert!(!result.success);
        assert!(
            result.message.contains("Unknown provider type"),
            "{}",
            result.message
        );
    }
}
