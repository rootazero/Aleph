//! Tests for provider handlers.

use super::*;
use crate::config::{Config, ProviderConfig};
use crate::gateway::protocol::JsonRpcRequest;
use crate::gateway::security::{SecurityStore, SharedTokenManager};
use crate::sync_primitives::Arc;
use serde_json::json;
use tokio::sync::RwLock;

/// Returns the scratch guard alongside the vault: `SharedTokenManager` writes
/// a real `.vault` (plus its `.vault.lock`) at the path it is given, so the
/// directory needs an owner in the *caller's* frame. See
/// [`crate::utils::scratch::scratch_root`].
fn test_vault() -> (tempfile::TempDir, Arc<SharedTokenManager>) {
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let (scratch, dir) = crate::utils::scratch::scratch_root();
    std::fs::create_dir_all(&dir).unwrap();
    let vault = Arc::new(SharedTokenManager::new(store, dir.join("test.vault")));
    let _ = vault.generate_token().unwrap();
    (scratch, vault)
}

fn config_with_provider(name: &str) -> Config {
    let mut config = Config::default();
    config
        .providers
        .insert(name.to_string(), ProviderConfig::test_config("gpt-4o"));
    config
}

#[test]
fn test_update_params() {
    let json = json!({
        "name": "openai",
        "config": {
            "enabled": true,
            "model": "gpt-4"
        }
    });
    let params: UpdateParams = serde_json::from_value(json).unwrap();
    assert_eq!(params.name, "openai");
    assert_eq!(params.config.models, vec!["gpt-4"]);
}

#[test]
fn provider_config_json_accepts_context_window() {
    // create/update accept an operator-declared window through the JSON DTO.
    let parsed: ProviderConfigJson = serde_json::from_value(json!({
        "enabled": true,
        "model": "kimi-k2",
        "context_window": 200_000
    }))
    .unwrap();
    assert_eq!(parsed.context_window, Some(200_000));

    // Absent → None (back-compat: old panel/CLI payloads still deserialize).
    let bare: ProviderConfigJson =
        serde_json::from_value(json!({ "enabled": true, "model": "gpt-4o" })).unwrap();
    assert_eq!(bare.context_window, None);
}

#[test]
fn sampling_update_distinguishes_omission_from_clear() {
    let mut prior = ProviderConfig::test_config("gpt-4o");
    prior.top_p = Some(0.75);
    prior.top_k = Some(20);
    let presets = Default::default();
    let build = |config| {
        super::helpers::build_provider_config_for_persistence(
            "custom",
            config,
            &presets,
            Some(&prior),
        )
        .unwrap()
    };
    let omitted = build(ProviderConfigJson::new(vec!["gpt-4o".into()]));
    assert_eq!((omitted.top_p, omitted.top_k), (Some(0.75), Some(20)));

    let clear = serde_json::from_value(json!({
        "enabled": true,
        "models": ["gpt-4o"],
        "clear_sampling": ["top_p", "top_k"],
        "top_k": 30
    }))
    .unwrap();
    let cleared = build(clear);
    assert_eq!((cleared.top_p, cleared.top_k), (None, Some(30)));
}

#[test]
fn provider_info_round_trips_context_window() {
    // get/list expose the window; None is omitted from the wire (skip_if).
    let info = ProviderInfo {
        name: "kimi".into(),
        enabled: true,
        models: vec!["kimi-k2".into()],
        model: "kimi-k2".into(),
        provider_type: None,
        has_api_key: false,
        api_key: None,
        base_url: None,
        color: "#808080".into(),
        timeout_seconds: 300,
        max_tokens: None,
        context_window: Some(200_000),
        temperature: None,
        top_p: None,
        top_k: None,
        is_default: false,
        verified: false,
        model_defs: vec![],
        thinking_level: None,
        effort: None,
        cache_retention: None,
        service_tier: None,
        stop_sequences: None,
        media_resolution: None,
        system_prompt_mode: None,
        model_behavior: None,
        metadata_user_id: None,
        response_format: None,
        stream_idle_timeout_secs: None,
        frequency_penalty: None,
        presence_penalty: None,
        repeat_penalty: None,
        seed: None,
        logprobs: None,
        top_logprobs: None,
        parallel_tool_calls: None,
    };
    let j = serde_json::to_value(&info).unwrap();
    assert_eq!(j["context_window"], 200_000);

    let omitted = ProviderInfo {
        context_window: None,
        ..info
    };
    let j2 = serde_json::to_value(&omitted).unwrap();
    assert!(
        j2.get("context_window").is_none(),
        "None context_window omitted from response"
    );
}

#[test]
fn test_test_result_serialize() {
    let result = TestResult {
        success: true,
        error: None,
        latency_ms: Some(150),
    };
    let json = serde_json::to_value(&result).unwrap();
    assert_eq!(json["success"], true);
    assert_eq!(json["latency_ms"], 150);
}

#[tokio::test]
async fn test_provider_test_redacts_probe_error() {
    let (_vault_scratch, vault_) = test_vault();
    let secret = "dXNlcjpwYXNzd29yZA==";
    let request = JsonRpcRequest::with_id(
        "providers.test",
        Some(json!({
            "config": {
                "protocol": format!("Basic {secret}"),
                "enabled": true,
                "model": "test-model"
            }
        })),
        json!(1),
    );
    let response = handle_test(
        request,
        Arc::new(RwLock::new(Config::default())),
        vault_.clone(),
    )
    .await;
    let result = response.result.unwrap();
    let error = result["error"].as_str().unwrap();
    assert!(!error.contains(secret));
    assert!(error.contains("***"));
}

#[tokio::test]
async fn test_healthcheck_empty_providers() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let request = JsonRpcRequest::with_id("providers.healthcheck", None, json!(1));
    let response = handle_healthcheck(request, config, vault).await;
    let result = response.result.unwrap();
    let providers = result["providers"].as_array().unwrap();
    assert!(
        providers.is_empty(),
        "no providers configured → empty sweep"
    );
}

#[tokio::test]
async fn test_healthcheck_skips_disabled_without_probing() {
    // A disabled provider must be reported as skipped and must NOT trigger a
    // network probe — this keeps the test hermetic (no outbound I/O).
    let mut config = config_with_provider("openai");
    config.providers.get_mut("openai").unwrap().enabled = false;
    let config = Arc::new(RwLock::new(config));
    let (_vault_scratch, vault) = test_vault();

    let request = JsonRpcRequest::with_id("providers.healthcheck", None, json!(1));
    let response = handle_healthcheck(request, config, vault).await;
    let result = response.result.unwrap();
    let providers = result["providers"].as_array().unwrap();

    assert_eq!(providers.len(), 1);
    assert_eq!(providers[0]["name"], "openai");
    assert_eq!(providers[0]["enabled"], false);
    assert_eq!(providers[0]["skipped"], true);
    assert_eq!(providers[0]["ok"], false);
    assert!(providers[0].get("latency_ms").is_none());
}

/// The sweep must not dial a preset that declares `/models` probing cannot
/// answer for it.
///
/// This arm read `enabled` alone, so all six opt-out presets — the OAuth-only
/// endpoints and the per-deployment hosts — were dialled and came back
/// `unreachable`. The doctor check next door had honoured the opt-out since it
/// was written; the two faces of one verb had two derivations, and only the
/// wrong one was operator-facing. Both now read `probe::probe_disposition`.
///
/// `chatgpt` carries `.no_health_check()`. Skipped-because-opted-out is told
/// apart from skipped-because-disabled by `enabled`, which is why the row
/// needs no third field.
#[tokio::test]
async fn healthcheck_skips_a_preset_that_opts_out_of_probing() {
    let (_vault_scratch, vault_) = test_vault();
    let mut config = config_with_provider("chatgpt");
    config.providers.get_mut("chatgpt").unwrap().enabled = true;
    let request = JsonRpcRequest::with_id("providers.healthcheck", None, json!(1));
    let response = handle_healthcheck(request, Arc::new(RwLock::new(config)), vault_.clone()).await;
    let result = response.result.unwrap();
    let row = &result["providers"][0];

    assert_eq!(row["name"], "chatgpt");
    assert_eq!(
        row["skipped"], true,
        "an opt-out preset must not be dialled"
    );
    assert_eq!(
        row["enabled"], true,
        "the operator did not disable it — `enabled` is what separates the two \
         reasons to skip"
    );
    assert!(
        row.get("error").is_none(),
        "not dialling is not a failure, so there is nothing to report"
    );
}

#[tokio::test]
async fn test_healthcheck_redacts_probe_error() {
    let (_vault_scratch, vault_) = test_vault();
    let jwt = "eyJhbGciOiJIUzI1NiIsInR5cCI6IkpXVCJ9.eyJzdWIiOiIxMjM0NTY3ODkwIn0.SflKxwRJSMeKKF2QT4fwpMeJf36POk6yJV_adQssw5c";
    let mut config = config_with_provider("leaky");
    let provider = config.providers.get_mut("leaky").unwrap();
    provider.enabled = true;
    provider.protocol = Some(jwt.to_string());
    let request = JsonRpcRequest::with_id("providers.healthcheck", None, json!(1));
    let response = handle_healthcheck(request, Arc::new(RwLock::new(config)), vault_.clone()).await;
    let result = response.result.unwrap();
    let error = result["providers"][0]["error"].as_str().unwrap();
    assert!(!error.contains(jwt));
    assert!(error.contains("***"));
}

#[test]
fn test_provider_health_row_serialize() {
    let row = ProviderHealthRow {
        name: "openai".to_string(),
        enabled: true,
        ok: true,
        skipped: false,
        latency_ms: Some(120),
        error: None,
    };
    let json = serde_json::to_value(&row).unwrap();
    assert_eq!(json["name"], "openai");
    assert_eq!(json["ok"], true);
    assert_eq!(json["latency_ms"], 120);
    // error omitted when None
    assert!(json.get("error").is_none());
}

// Security (3def857c6): list/get report `has_api_key` from the vault but never
// echo the plaintext secret back in the response.
#[tokio::test]
async fn test_handle_list_reports_has_api_key_without_echoing_secret() {
    let config = Arc::new(RwLock::new(config_with_provider("toapis")));
    let (_vault_scratch, vault) = test_vault();
    vault
        .store_secret("ai:toapis", "test-toapis-key")
        .expect("store ai provider secret");

    let request = JsonRpcRequest::with_id("providers.list", None, json!(1));
    let response = handle_list(request, config, vault).await;
    assert!(response.is_success());

    let result = response.result.unwrap();
    let providers = result["providers"].as_array().unwrap();
    assert_eq!(providers.len(), 1);
    let provider = &providers[0];
    assert_eq!(provider["name"], "toapis");
    // Plaintext key is never serialized into list responses.
    assert!(provider.get("api_key").is_none() || provider["api_key"].is_null());
    assert_eq!(provider["has_api_key"], true);
}

#[tokio::test]
async fn test_handle_get_reports_has_api_key_without_echoing_secret() {
    let config = Arc::new(RwLock::new(config_with_provider("toapis")));
    let (_vault_scratch, vault) = test_vault();
    vault
        .store_secret("ai:toapis", "test-toapis-key")
        .expect("store ai provider secret");

    let request =
        JsonRpcRequest::with_id("providers.get", Some(json!({ "name": "toapis" })), json!(1));
    let response = handle_get(request, config, vault).await;
    assert!(response.is_success());

    let result = response.result.unwrap();
    let provider = &result["provider"];
    assert_eq!(provider["name"], "toapis");
    // Plaintext key is never serialized into get responses.
    assert!(provider.get("api_key").is_none() || provider["api_key"].is_null());
    assert_eq!(provider["has_api_key"], true);
}

// ============================================================================
// providers.catalog — chat-window picker join of presets + credentials.
// ============================================================================

fn catalog_request(view: Option<&str>) -> JsonRpcRequest {
    let params = view.map(|v| json!({ "view": v }));
    JsonRpcRequest::with_id("providers.catalog", params, json!(1))
}

fn items_array(response: &crate::gateway::protocol::JsonRpcResponse) -> Vec<serde_json::Value> {
    response
        .result
        .as_ref()
        .and_then(|v| v.get("items"))
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default()
}

/// The roster's ids, in order.
///
/// A roster row carries provenance and lifecycle beside the id — projecting it
/// back down to a `Vec<String>` here is fine because these tests are about
/// *order and membership*; the row shape has its own assertions.
fn roster_ids(entry: &serde_json::Value) -> Vec<String> {
    entry["roster"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|m| m.get("id").and_then(|v| v.as_str()).map(str::to_string))
                .collect()
        })
        .unwrap_or_default()
}

#[tokio::test]
async fn catalog_all_view_lists_every_chat_preset() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let response = handle_catalog(catalog_request(Some("all")), config, vault).await;
    assert!(response.is_success());
    let items = items_array(&response);
    assert!(
        items.len() >= 20,
        "expected ≥20 chat presets, got {}",
        items.len()
    );
    let ids: Vec<&str> = items
        .iter()
        .filter_map(|e| e.get("id").and_then(|v| v.as_str()))
        .collect();
    for required in ["openai", "claude", "deepseek", "qwen", "gemini"] {
        assert!(ids.contains(&required), "missing chat preset {required}");
    }
}

#[tokio::test]
async fn catalog_configured_view_filters_empty_config_to_empty() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let response = handle_catalog(catalog_request(Some("configured")), config, vault).await;
    assert!(response.is_success());
    let items = items_array(&response);
    assert!(
        items.is_empty(),
        "configured view on empty config should be empty"
    );
}

#[tokio::test]
async fn catalog_default_view_is_configured() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let response = handle_catalog(catalog_request(None), config, vault).await;
    assert!(response.is_success());
    assert!(
        items_array(&response).is_empty(),
        "omitting `view` must mirror 'configured'"
    );
}

#[tokio::test]
async fn catalog_configured_view_returns_verified_enabled_entry() {
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("gpt-4o");
    cfg.enabled = true;
    cfg.verified = true;
    config.providers.insert("openai".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));
    let (_vault_scratch, vault) = test_vault();

    let response = handle_catalog(catalog_request(Some("configured")), config, vault).await;
    let items = items_array(&response);
    assert_eq!(items.len(), 1);
    let entry = &items[0];
    assert_eq!(entry["id"], "openai");
    assert_eq!(entry["verified"], true);
    assert_eq!(entry["enabled"], true);
    // Endpoint locality is surfaced; the OpenAI preset is a public API.
    assert_eq!(entry["endpoint"], "cloud");
    // User-extended model list flows through.
    let models = entry["models"].as_array().unwrap();
    assert_eq!(models[0], "gpt-4o");
}

#[tokio::test]
async fn catalog_roster_merges_curated_rungs_behind_operator_models() {
    // The picker roster comes from the same `presets::model_ladder` leaf the
    // failover walk merges through: operator models first, unlisted curated
    // `fallback_models` rungs appended behind them.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("gpt-4o");
    cfg.enabled = true;
    cfg.verified = true;
    config.providers.insert("openai".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));
    let (_vault_scratch, vault) = test_vault();

    let response = handle_catalog(catalog_request(Some("configured")), config, vault).await;
    let items = items_array(&response);
    let entry = items.iter().find(|e| e["id"] == "openai").unwrap();
    let roster = roster_ids(entry);
    assert_eq!(roster[0], "gpt-4o", "operator's first model stays first");
    let preset = crate::providers::presets::get_preset("openai").unwrap();
    for rung in preset.fallback_models {
        assert!(
            roster.iter().any(|m| m.eq_ignore_ascii_case(rung)),
            "curated rung {rung} missing from the picker roster"
        );
    }
}

#[tokio::test]
async fn catalog_roster_skips_curated_rungs_when_base_url_moved() {
    // A relay whose base_url the operator moved serves its own inventory —
    // the curated preset ids would be opaque 400s there, so the roster must
    // be the operator's list alone. This is the guard the picker could not
    // evaluate frontend-side.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("gpt-4o");
    cfg.enabled = true;
    cfg.verified = true;
    cfg.base_url = Some("https://relay.internal/v1".to_string());
    config.providers.insert("openai".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));
    let (_vault_scratch, vault) = test_vault();

    let response = handle_catalog(catalog_request(Some("configured")), config, vault).await;
    let items = items_array(&response);
    let entry = items.iter().find(|e| e["id"] == "openai").unwrap();
    assert_eq!(roster_ids(entry), vec!["gpt-4o"]);
}

#[tokio::test]
async fn catalog_roster_defaults_to_preset_chain_when_unconfigured() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let response = handle_catalog(catalog_request(Some("all")), config, vault).await;
    let items = items_array(&response);

    // Unconfigured preset: roster is the curated chain, default first.
    let entry = items.iter().find(|e| e["id"] == "openai").unwrap();
    let roster = roster_ids(entry);
    assert_eq!(roster[0], entry["default_model"].as_str().unwrap());
    assert!(roster.len() > 1, "curated rungs must ride the roster");

    // BYO-model relay: no default, no rungs → empty roster, never [""].
    let byo = items.iter().find(|e| e["id"] == "t8star").unwrap();
    assert!(roster_ids(byo).is_empty());
}

#[tokio::test]
async fn catalog_configured_view_includes_custom_non_preset_provider() {
    // A user-defined provider whose name is NOT a built-in chat preset (e.g.
    // an OpenAI-compatible relay added via `providers.create`). It must still
    // surface in the model picker once enabled + verified — regression guard
    // for the preset-only catalog that hid such providers entirely.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("claude-sonnet-4-6");
    cfg.enabled = true;
    cfg.verified = true;
    config.providers.insert("302ai".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));
    let (_vault_scratch, vault) = test_vault();

    let response = handle_catalog(catalog_request(Some("configured")), config, vault).await;
    let items = items_array(&response);
    let entry = items
        .iter()
        .find(|e| e["id"] == "302ai")
        .expect("custom provider must appear in the configured catalog");
    assert_eq!(entry["verified"], true);
    assert_eq!(entry["enabled"], true);
    assert_eq!(entry["default_model"], "claude-sonnet-4-6");
    let mods = entry["modalities"].as_array().unwrap();
    assert!(mods.iter().any(|m| m.as_str() == Some("chat")));
}

#[tokio::test]
async fn catalog_configured_view_hides_unverified_custom_provider() {
    // Same custom provider but unverified → excluded from the "configured"
    // view, mirroring preset behaviour.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("claude-sonnet-4-6");
    cfg.enabled = true;
    cfg.verified = false;
    config.providers.insert("302ai".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));
    let (_vault_scratch, vault) = test_vault();

    let response = handle_catalog(catalog_request(Some("configured")), config, vault).await;
    let items = items_array(&response);
    assert!(
        !items.iter().any(|e| e["id"] == "302ai"),
        "unverified custom provider must not appear in the configured view"
    );
}

#[tokio::test]
async fn catalog_entries_carry_modalities_default_model() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let response = handle_catalog(catalog_request(Some("all")), config, vault).await;
    for item in items_array(&response) {
        assert!(item.get("id").and_then(|v| v.as_str()).is_some());
        assert!(item.get("display_name").and_then(|v| v.as_str()).is_some());
        assert!(item.get("default_model").and_then(|v| v.as_str()).is_some());
        assert!(item.get("protocol").and_then(|v| v.as_str()).is_some());
        let mods = item.get("modalities").and_then(|v| v.as_array()).unwrap();
        assert!(mods.iter().any(|m| m.as_str() == Some("chat")));
    }
}

/// An unknown `view` is REFUSED, not widened.
///
/// This test used to be `catalog_unknown_view_treats_as_all` and asserted the
/// opposite. `handlers.rs::handle_catalog` deliberately changed to fail
/// closed — widening silently to `All` returns rows the caller did not ask
/// for — and the test kept asserting the old contract, so it has been red
/// ever since. The rename is part of the fix: a test whose NAME states the
/// contract it no longer checks is the more expensive half of the drift
/// (判据 §1).
#[tokio::test]
async fn catalog_unknown_view_is_refused_not_widened() {
    let config = Arc::new(RwLock::new(Config::default()));
    let (_vault_scratch, vault) = test_vault();
    let response = handle_catalog(
        catalog_request(Some("nonsense")),
        config.clone(),
        vault.clone(),
    )
    .await;
    let error = response
        .error
        .as_ref()
        .expect("an unknown view must be an error, not an empty or full row set");
    assert_eq!(error.code, crate::gateway::protocol::INVALID_PARAMS);

    // The other half of the gate (判据 §14): a KNOWN view still returns the
    // catalog, so "refuses the unknown" is not "refuses everything".
    let response = handle_catalog(catalog_request(Some("all")), config, vault).await;
    let items = items_array(&response);
    assert!(
        items.len() >= 20,
        "a known view still returns the preset catalog, got {}",
        items.len()
    );
}

/// The Panel edits a provider through the closed `ProviderConfigJson` DTO,
/// which has no `server_context_editing` field. An edit to an unrelated
/// field must carry the stored value forward — on disk AND in the live
/// provider the registry is re-built with — not reset it to the default.
#[tokio::test]
async fn a_panel_edit_keeps_server_context_editing_on() {
    use crate::providers::create_provider;
    use crate::thinker::{MultiProviderRegistry, ProviderRegistry};

    let _guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev_aleph_home = std::env::var_os("ALEPH_HOME");
    let (_home_scratch, tmp) = crate::utils::scratch::scratch_root();
    tokio::fs::create_dir_all(&tmp)
        .await
        .expect("create test aleph home");
    std::env::set_var("ALEPH_HOME", &tmp);

    let mut initial = ProviderConfig::test_config("claude-sonnet-4-6");
    initial.protocol = Some("anthropic".to_string());
    initial.server_context_editing.enabled = true;
    let mut config = Config::default();
    config
        .providers
        .insert("custom".to_string(), initial.clone());
    let config = Arc::new(RwLock::new(config));

    let (_vault_scratch, vault) = test_vault();
    vault
        .store_secret("ai:custom", "test-key")
        .expect("store provider key");
    let registry = {
        let provider = create_provider("custom", initial).expect("create initial provider");
        Arc::new(MultiProviderRegistry::new("custom".to_string(), provider))
    };

    let request = JsonRpcRequest::with_id(
        "providers.update",
        Some(json!({
            "name": "custom",
            "config": {
                "protocol": "anthropic",
                "enabled": true,
                "model": "claude-sonnet-4-6",
                "timeout_seconds": 90,
                "api_key": "test-key"
            }
        })),
        json!(1),
    );
    let event_bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
    let response =
        handle_update_hot(request, config.clone(), event_bus, vault, registry.clone()).await;
    assert!(response.is_success(), "update failed: {:?}", response.error);

    let stored = config.read().await.providers["custom"].clone();
    assert_eq!(stored.timeout_seconds, 90, "precondition: the edit applied");
    assert!(
        stored.server_context_editing.enabled,
        "an unrelated Panel edit turned server_context_editing off"
    );
    assert!(
        registry
            .default_provider()
            .clears_tool_results_server_side(),
        "the hot-reloaded provider must still ask the server to clear"
    );

    match prev_aleph_home {
        Some(v) => std::env::set_var("ALEPH_HOME", v),
        None => std::env::remove_var("ALEPH_HOME"),
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

#[tokio::test]
async fn disabled_create_replaces_env_only_binding_even_after_rpc_disconnect() {
    use crate::thinker::MultiProviderRegistry;
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let (_scratch, vault) = test_vault();
    let mut initial = config_with_provider("backup");
    initial.providers.remove("openai");
    initial.general.default_provider = Some("openai".into());
    let config = Arc::new(RwLock::new(initial));
    let registry = Arc::new(MultiProviderRegistry::new(
        "openai".into(),
        crate::providers::create_mock_provider(),
    ));
    registry.register("backup".into(), crate::providers::create_mock_provider());
    let held = config.write().await;
    let rpc = handle_create_hot(
        JsonRpcRequest::with_id(
            "providers.create",
            Some(json!({
                "name":"openai", "config": {"enabled":false, "protocol":"openai", "model":"gpt-4o", "api_key":"test-key"}
            })),
            json!(1),
        ),
        config.clone(),
        Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
        vault,
        registry.clone(),
    );
    tokio::select! {
        biased;
        _ = rpc => panic!("config write must wait for the lock"),
        _ = std::future::ready(()) => {}
    }
    drop(held);
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !config.read().await.providers.contains_key("openai") {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("a disconnected caller must not cancel an accepted mutation");
    assert!(registry.provider_binding("openai").is_none());
    assert_eq!(registry.default_name().as_deref(), Some("backup"));
    assert_eq!(
        config.read().await.general.default_provider.as_deref(),
        Some("backup")
    );
    let saved: toml::Value =
        toml::from_str(&std::fs::read_to_string(Config::effective_path()).unwrap()).unwrap();
    assert_eq!(
        saved["providers"]["openai"]["enabled"].as_bool(),
        Some(false)
    );
}

#[tokio::test]
async fn disabling_the_default_persists_the_live_successor_and_guards_the_last_provider() {
    use crate::thinker::MultiProviderRegistry;
    let _home = crate::utils::paths::IsolatedDiscoveryHome::new();
    let (_scratch, vault) = test_vault();
    let mut config = Config::default();
    config.providers.clear();
    config.general.default_provider = Some("openai".into());
    for name in ["openai", "backup"] {
        let mut provider = ProviderConfig::test_config("gpt-4o");
        provider.protocol = Some("openai".into());
        provider.api_key = None;
        config.providers.insert(name.into(), provider);
        vault
            .store_secret(&format!("ai:{name}"), "test-key")
            .unwrap();
    }
    config.save_incremental(&["providers", "general"]).unwrap();
    let config = Arc::new(RwLock::new(config));
    let registry = Arc::new(MultiProviderRegistry::new(
        "openai".into(),
        crate::providers::create_mock_provider(),
    ));
    registry.register("backup".into(), crate::providers::create_mock_provider());
    let disable = |name: &str| {
        handle_update_hot(
            JsonRpcRequest::with_id(
                "providers.update",
                Some(json!({
                    "name": name,
                    "config": {"protocol": "openai", "model": "gpt-4o", "enabled": false}
                })),
                json!(1),
            ),
            config.clone(),
            Arc::new(crate::gateway::event_bus::GatewayEventBus::new()),
            vault.clone(),
            registry.clone(),
        )
    };
    let response = disable("openai").await;
    assert!(response.is_success(), "{:?}", response.error);
    assert_eq!(registry.default_name().as_deref(), Some("backup"));
    assert_eq!(
        config.read().await.general.default_provider.as_deref(),
        Some("backup")
    );
    assert!(!disable("backup").await.is_success());
    // Inspect the durable selection before load-time normalization can repair it.
    let saved: toml::Value =
        toml::from_str(&std::fs::read_to_string(Config::effective_path()).unwrap()).unwrap();
    assert_eq!(
        saved["general"]["default_provider"].as_str(),
        Some("backup")
    );
    assert_eq!(
        saved["providers"]["openai"]["enabled"].as_bool(),
        Some(false)
    );
    assert_eq!(
        saved["providers"]["backup"]["enabled"].as_bool(),
        Some(true)
    );
}

// Regression: providers.update must hot-reload the runtime provider instance
// so protocol/base_url/model changes take effect without a daemon restart.
#[tokio::test]
async fn test_handle_update_hot_reloads_runtime_provider_protocol() {
    use crate::providers::create_provider;
    use crate::thinker::{MultiProviderRegistry, ProviderRegistry};

    // Isolate on-disk config writes to a temp dir; ALEPH_HOME is process-global
    // and other tests may leave it pointing at a dropped temp directory.
    let _guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let prev_aleph_home = std::env::var_os("ALEPH_HOME");
    let (_home_scratch, tmp) = crate::utils::scratch::scratch_root();
    tokio::fs::create_dir_all(&tmp)
        .await
        .expect("create test aleph home");
    std::env::set_var("ALEPH_HOME", &tmp);

    let mut config = Config::default();
    let initial_cfg = ProviderConfig::test_config("gpt-4o");
    config
        .providers
        .insert("custom".to_string(), initial_cfg.clone());
    let config = Arc::new(RwLock::new(config));

    let (_vault_scratch, vault) = test_vault();
    vault
        .store_secret("ai:custom", "test-key")
        .expect("store provider key");

    // Seed the live registry with an openai-protocol instance.
    let registry = {
        let mut cfg_with_key = initial_cfg.clone();
        cfg_with_key.api_key = Some("test-key".to_string());
        cfg_with_key.protocol = Some("openai".to_string());
        let provider = create_provider("custom", cfg_with_key).expect("create initial provider");
        Arc::new(MultiProviderRegistry::new("custom".to_string(), provider))
    };

    assert_eq!(
        registry.default_provider().protocol().as_ref(),
        "openai",
        "initial runtime protocol should be openai"
    );

    let request = JsonRpcRequest::with_id(
        "providers.update",
        Some(json!({
            "name": "custom",
            "config": {
                "protocol": "anthropic",
                "enabled": true,
                "model": "claude-sonnet-4-6",
                "api_key": "test-key"
            }
        })),
        json!(1),
    );

    let event_bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
    let response = handle_update_hot(request, config, event_bus, vault, registry.clone()).await;
    assert!(response.is_success(), "update failed: {:?}", response.error);

    assert_eq!(
        registry.default_provider().protocol().as_ref(),
        "anthropic",
        "providers.update must hot-reload the runtime provider with the new protocol"
    );

    match prev_aleph_home {
        Some(v) => std::env::set_var("ALEPH_HOME", v),
        None => std::env::remove_var("ALEPH_HOME"),
    }
    let _ = std::fs::remove_dir_all(&tmp);
}

// ============================================================================
// Cross-crate contract reconciliation
// ============================================================================
//
// `aleph-cli` and `aleph-tui` cannot depend on `alephcore`, so `alephcore` is
// the only crate that sees both halves of this wire. These tests live here for
// that reason and no other.
//
// They check the direction a parse test structurally cannot: deserialising a
// real response into a contract type proves the response is a **superset** —
// serde ignores unknown keys — so an over-sending handler stays invisible. The
// expected key set is therefore *derived from the contract type itself*, never
// written out as a literal, because a literal list is the same drift moved one
// level up.

/// Every key a fully-populated contract instance can emit.
///
/// Serialising a value with every `Option` set and every `Vec` non-empty
/// defeats `skip_serializing_if`, so this is the complete vocabulary the type
/// is allowed to speak.
fn contract_keys<T: serde::Serialize>(fully_populated: &T) -> std::collections::BTreeSet<String> {
    serde_json::to_value(fully_populated)
        .expect("contract type must serialise")
        .as_object()
        .expect("contract row must be a JSON object")
        .keys()
        .cloned()
        .collect()
}

fn object_keys(v: &serde_json::Value) -> std::collections::BTreeSet<String> {
    v.as_object()
        .expect("row must be a JSON object")
        .keys()
        .cloned()
        .collect()
}

fn fully_populated_catalog_entry() -> CatalogEntry {
    CatalogEntry {
        id: "openai".into(),
        display_name: "OpenAI".into(),
        default_model: "gpt-5.6".into(),
        base_url: "https://api.openai.com/v1".into(),
        protocol: "openai".into(),
        color: "#10A37F".into(),
        homepage: Some("https://openai.com".into()),
        notes: Some("note".into()),
        signup_url: Some("https://platform.openai.com".into()),
        aliases: vec!["oai".into()],
        modalities: vec!["chat".into()],
        models: vec!["gpt-5.6".into()],
        has_api_key: true,
        verified: true,
        enabled: true,
        is_default: true,
        auth_kind: AuthKind::ApiKey,
        endpoint: "cloud".into(),
        requires_explicit_model: true,
        discoverable: true,
        roster: vec![fully_populated_roster_model()],
    }
}

/// A [`RosterModel`] with every optional field present.
///
/// The entry-level guard below only ever inspected top-level keys, which was
/// adequate while the roster row was three scalars. It now carries the two
/// fields that decide a pick, so an over-send has somewhere new to hide — and
/// "the roster is a nested array" is exactly the kind of reason a check gets
/// skipped once and then relied on forever.
fn fully_populated_roster_model() -> RosterModel {
    let rates = crate::pricing::RateCard {
        input_per_mtok: Some(1.0),
        output_per_mtok: Some(1.0),
        cache_read_per_mtok: Some(1.0),
        cache_creation_per_mtok: Some(1.0),
        reasoning_per_mtok: Some(1.0),
        basis: crate::pricing::RateBasis::Direct,
    };
    RosterModel {
        id: "gpt-5.6".into(),
        source: crate::providers::model_catalog::ModelSource::PresetDefault,
        lifecycle: crate::providers::model_catalog::ModelLifecycle::ACTIVE,
        capabilities: Some(crate::providers::ModelCapabilities {
            context_window: 1,
            max_output_tokens: 1,
            supports_vision: true,
            supports_tools: true,
            supports_reasoning: true,
        }),
        cost: Some(rates),
        cost_tiers: vec![aleph_protocol::providers::catalog::RateTier {
            min_input_tokens: 272_001,
            rates,
        }],
    }
}

#[tokio::test]
async fn the_catalog_response_speaks_only_the_contracts_vocabulary() {
    let (_vault_scratch, vault_) = test_vault();
    // Over-sending is what the `workspace.get` round found: an entire internal
    // struct reached the wire, four fields of which had no writer and no
    // reader anywhere, and the parse-shaped test could not see it.
    let config = Arc::new(RwLock::new(Config::default()));
    let response = handle_catalog(catalog_request(Some("all")), config, vault_.clone()).await;
    let items = items_array(&response);
    assert!(!items.is_empty(), "fixture must produce rows to inspect");

    let allowed = contract_keys(&fully_populated_catalog_entry());
    let allowed_roster = contract_keys(&fully_populated_roster_model());
    let mut roster_rows_seen = 0usize;
    for item in &items {
        let extra: Vec<String> = object_keys(item).difference(&allowed).cloned().collect();
        assert!(
            extra.is_empty(),
            "providers.catalog emitted {extra:?}, which `aleph_protocol::providers::CatalogEntry` \
             does not declare. Either add the field to the contract (so every client can read it) \
             or stop sending it — a key no client can name is bytes paid for on every call."
        );
        for model in item
            .get("roster")
            .and_then(serde_json::Value::as_array)
            .into_iter()
            .flatten()
        {
            roster_rows_seen += 1;
            let extra: Vec<String> = object_keys(model)
                .difference(&allowed_roster)
                .cloned()
                .collect();
            assert!(
                extra.is_empty(),
                "a roster row emitted {extra:?}, which \
                 `aleph_protocol::providers::RosterModel` does not declare."
            );
        }
    }
    // Without this the roster half passes vacuously the day the roster stops
    // being populated — which is the failure it exists to catch.
    assert!(roster_rows_seen > 0, "fixture must produce roster rows");
}

#[tokio::test]
async fn every_catalog_row_deserialises_into_the_contract_type() {
    let (_vault_scratch, vault_) = test_vault();
    // The other direction: a client holding only `aleph-protocol` must be able
    // to read what the server sends, including the rows built by the custom
    // and preset arms rather than a single arm.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("some-relay-model");
    cfg.enabled = true;
    cfg.verified = true;
    config.providers.insert("my-relay".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));

    let response = handle_catalog(catalog_request(Some("all")), config, vault_.clone()).await;
    for item in items_array(&response) {
        let parsed: Result<CatalogEntry, _> = serde_json::from_value(item.clone());
        assert!(
            parsed.is_ok(),
            "a client cannot decode this row: {}\n{item}",
            parsed.unwrap_err()
        );
    }
}

#[tokio::test]
async fn a_roster_row_carries_its_provenance_and_lifecycle() {
    let (_vault_scratch, vault_) = test_vault();
    // The roster used to be `Vec<String>`. Projecting records down to scalars
    // deletes every other field for every renderer at once, and it happens in
    // the producer, so each renderer still looks correct. This pins the shape.
    let config = Arc::new(RwLock::new(Config::default()));
    let response = handle_catalog(catalog_request(Some("all")), config, vault_.clone()).await;
    let items = items_array(&response);
    let entry = items
        .iter()
        .find(|e| e["id"] == "openai")
        .expect("openai preset must be listed");

    let first = &entry["roster"][0];
    assert!(
        first.get("id").and_then(|v| v.as_str()).is_some(),
        "roster row must carry an id: {first}"
    );
    assert!(
        first.get("source").and_then(|v| v.as_str()).is_some(),
        "roster row must say where the id came from: {first}"
    );
    assert!(
        first.get("lifecycle").is_some(),
        "roster row must carry lifecycle so a picker can mark a retired id: {first}"
    );
}

#[tokio::test]
async fn a_create_request_built_from_the_contract_type_is_accepted() {
    // The CLI used to send a flat `{name, type, api_key, base_url}` body and
    // got INVALID_PARAMS on every invocation it ever made. Building the request
    // by serialising `CreateParams` is what makes the wrong shape a compile
    // error; this checks the handler's deserialiser agrees with the encoder —
    // `alias`, `deserialize_with` and missing-default all live in that gap.
    let params = CreateParams {
        name: "my-relay".to_string(),
        config: ProviderConfigJson::new(vec!["model-a".into(), "model-b".into()]),
    };
    let wire = serde_json::to_value(&params).expect("contract type must serialise");

    let decoded: CreateParams =
        serde_json::from_value(wire).expect("the handler must accept what the contract encodes");
    assert_eq!(decoded.name, "my-relay");
    assert_eq!(decoded.config.models, vec!["model-a", "model-b"]);
}

#[tokio::test]
async fn a_models_refresh_sweep_speaks_only_the_contracts_vocabulary() {
    let (_vault_scratch, vault_) = test_vault();
    // No provider is configured, so this exercises the empty sweep and the
    // response envelope rather than the network.
    let config = Arc::new(RwLock::new(Config::default()));
    let request = JsonRpcRequest::with_id("providers.modelsRefresh", None, json!(1));
    let response = handle_models_refresh(request, config, vault_.clone()).await;

    let result = response.result.expect("sweep must answer");
    let parsed: ModelsRefreshResult =
        serde_json::from_value(result.clone()).expect("client must decode the sweep");
    assert!(parsed.providers.is_empty());
    assert_eq!(
        object_keys(&result),
        contract_keys(&ModelsRefreshResult::default()),
        "the sweep envelope must be exactly what the contract declares"
    );
}

#[tokio::test]
async fn a_provider_without_a_credential_gets_a_row_rather_than_silence() {
    let (_vault_scratch, vault_) = test_vault();
    // Skipping a bad record is usually right; doing it silently is what costs.
    // Asking to refresh one provider and getting an empty array back reads as
    // "nothing happened", which is indistinguishable from success.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("gpt-4o");
    cfg.enabled = true;
    cfg.api_key = None;
    config.providers.insert("openai".to_string(), cfg);
    let config = Arc::new(RwLock::new(config));

    let request = JsonRpcRequest::with_id(
        "providers.modelsRefresh",
        Some(json!({ "provider": "openai" })),
        json!(1),
    );
    let response = handle_models_refresh(request, config, vault_.clone()).await;
    let parsed: ModelsRefreshResult = serde_json::from_value(response.result.expect("answer"))
        .expect("client must decode the sweep");

    let row = parsed
        .providers
        .iter()
        .find(|r| r.provider == "openai")
        .expect("the provider we asked about must appear in the answer");
    assert!(!row.ok);
    assert_eq!(row.kind, Some(DiscoveryFailureKind::MissingCredential));
}

/// Ask a `models_refresh` about one provider and read its row.
async fn refresh_one(config: Config, provider: &str) -> ModelsRefreshRow {
    let (_vault_scratch, vault_) = test_vault();
    let request = JsonRpcRequest::with_id(
        "providers.modelsRefresh",
        Some(json!({ "provider": provider })),
        json!(1),
    );
    let response =
        handle_models_refresh(request, Arc::new(RwLock::new(config)), vault_.clone()).await;
    let parsed: ModelsRefreshResult = serde_json::from_value(response.result.expect("answer"))
        .expect("client must decode the sweep");
    parsed
        .providers
        .into_iter()
        .find(|r| r.provider == provider)
        .unwrap_or_else(|| panic!("the sweep must answer about {provider}"))
}

#[tokio::test]
async fn naming_a_disabled_provider_still_gets_an_answer() {
    // The `enabled` filter is the blanket sweep's rule — it exists so a sweep
    // does not dial vendors nobody uses. Applied to a named target it turned
    // "go look at this one" into an empty array, which reads as "nothing
    // happened" and is the one thing the whole per-row design is against.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("gpt-4o");
    cfg.enabled = false;
    cfg.api_key = None;
    config.providers.insert("openai".to_string(), cfg);

    let row = refresh_one(config, "openai").await;
    assert!(!row.ok);
    // No credential in this fixture, so that is the reason reported — the
    // point of the test is that a row exists at all.
    assert_eq!(row.kind, Some(DiscoveryFailureKind::MissingCredential));
}

#[tokio::test]
async fn a_disabled_provider_stays_out_of_the_blanket_sweep() {
    let (_vault_scratch, vault_) = test_vault();
    // The other half of the rule, so the fix above cannot quietly become "the
    // sweep dials everything".
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("gpt-4o");
    cfg.enabled = false;
    config.providers.insert("openai".to_string(), cfg);

    let request = JsonRpcRequest::with_id("providers.modelsRefresh", None, json!(1));
    let response =
        handle_models_refresh(request, Arc::new(RwLock::new(config)), vault_.clone()).await;
    let parsed: ModelsRefreshResult = serde_json::from_value(response.result.expect("answer"))
        .expect("client must decode the sweep");
    assert!(
        parsed.providers.is_empty(),
        "an un-narrowed sweep must skip disabled providers"
    );
}

/// Every preset that publishes no `/models` endpoint, by name, from the table.
///
/// Enumerated rather than listed: the six were `chatgpt`, `azure-openai`,
/// `amazon-bedrock`, `vertex-anthropic`, `ai-gateway` and `azure-foundry` on
/// the day this was written, and a literal here would go on passing while a
/// seventh was dialled.
fn presets_that_publish_no_listing() -> Vec<&'static str> {
    crate::providers::presets::canonical_profiles()
        .iter()
        .filter(|(_, p)| !p.supports_health_check)
        .map(|(name, _)| *name)
        .collect()
}

#[tokio::test]
async fn a_preset_with_no_listing_endpoint_is_never_dialled() {
    // A regression pin, not a fix: `refresh_models` has refused these at the
    // leaf since discovery was written, so nothing here was ever dialled. What
    // the round changed is the predicate — three files spelled
    // `!preset.supports_health_check` out by hand and now call one function —
    // and this asserts the classification that behaviour produces, so a fourth
    // hand-copy landing inverted has something to be red about.
    let names = presets_that_publish_no_listing();
    assert!(
        !names.is_empty(),
        "the fixture is only meaningful while some preset opts out"
    );

    for name in names {
        let mut config = Config::default();
        let mut cfg = ProviderConfig::test_config("some-model");
        cfg.enabled = true;
        // A credential on purpose: with one present, any classification other
        // than `Unsupported` means the listing check did not run.
        cfg.api_key = Some("sk-test".to_string());
        config.providers.insert(name.to_string(), cfg);

        let row = refresh_one(config, name).await;
        assert!(!row.ok, "{name}");
        assert_eq!(
            row.kind,
            Some(DiscoveryFailureKind::Unsupported),
            "{name} publishes no model listing, so the sweep must say so rather \
             than dial it and report whatever the 404 looked like"
        );
        assert!(row.models.is_empty(), "{name}");
    }
}

#[tokio::test]
async fn no_listing_endpoint_outranks_no_credential() {
    // The one behavioural change of the pair, and the reason the handler asks
    // the predicate at all: the credential check used to run first, so an
    // unlinked preset with no listing came back `MissingCredential` — the most
    // actionable answer available and a completely wrong one, because pasting a
    // key does not give an endpoint a `/models` route. Proven red by replacing
    // the guard with `if false`.
    let name = presets_that_publish_no_listing()
        .first()
        .copied()
        .expect("some preset must opt out");

    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("some-model");
    cfg.enabled = true;
    cfg.api_key = None;
    config.providers.insert(name.to_string(), cfg);

    assert_eq!(
        refresh_one(config, name).await.kind,
        Some(DiscoveryFailureKind::Unsupported),
        "a missing key is not the reason this one cannot be refreshed"
    );
}

#[tokio::test]
async fn the_blanket_sweep_reports_such_a_preset_instead_of_skipping_it() {
    let (_vault_scratch, vault_) = test_vault();
    // Not silence, and not a failure: the row exists (asking about a provider
    // and getting nothing back reads as "nothing happened") and it carries the
    // one kind a client renders as *not applicable* rather than red.
    let name = presets_that_publish_no_listing()
        .first()
        .copied()
        .expect("some preset must opt out");

    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("some-model");
    cfg.enabled = true;
    cfg.api_key = Some("sk-test".to_string());
    config.providers.insert(name.to_string(), cfg);

    let request = JsonRpcRequest::with_id("providers.modelsRefresh", None, json!(1));
    let response =
        handle_models_refresh(request, Arc::new(RwLock::new(config)), vault_.clone()).await;
    let parsed: ModelsRefreshResult = serde_json::from_value(response.result.expect("answer"))
        .expect("client must decode the sweep");

    let row = parsed
        .providers
        .iter()
        .find(|r| r.provider == name)
        .unwrap_or_else(|| panic!("{name} must still get a row"));
    assert_eq!(row.kind, Some(DiscoveryFailureKind::Unsupported));
    assert_eq!(
        row.outcome(),
        aleph_protocol::providers::RefreshOutcome::NotApplicable,
        "every face derives its wording from this verdict, so it is the thing \
         that must not read as a failure"
    );
}

#[test]
fn the_catalogue_bit_clients_render_is_the_one_the_server_gates_on() {
    // `CatalogEntry::discoverable` is what makes the Panel hide its fetch
    // button and the CLI print "list them by hand", and its comment has always
    // claimed to be "the same bit discovery gates on". That was true and
    // unfalsifiable: the claim spanned two files that each wrote the field out
    // by hand. It goes through one function now, so the claim is checkable —
    // which is the only form in which it is worth making.
    for (name, preset) in crate::providers::presets::canonical_profiles() {
        assert_eq!(
            crate::providers::probe::supports_model_listing(name),
            preset.supports_health_check,
            "{name}: the bit sent to clients and the bit the server gates on \
             must be one bit"
        );
    }
    // A custom relay has no preset to opt out, and absence of a statement is
    // not a statement.
    assert!(crate::providers::probe::supports_model_listing(
        "some-unknown-relay"
    ));
}

#[tokio::test]
async fn naming_an_unconfigured_provider_says_so_rather_than_nothing() {
    // An unlinked preset falls out of the iteration before any of the
    // per-target reasoning can apply. The caller cannot tell that from a sweep
    // that ran and found nothing to say.
    let row = refresh_one(Config::default(), "openai").await;
    assert!(!row.ok);
    assert_eq!(row.kind, Some(DiscoveryFailureKind::MissingCredential));
    assert!(
        row.error.is_some_and(|e| e.contains("not configured")),
        "the reason must distinguish 'not linked' from 'no key'"
    );
}

#[tokio::test]
async fn a_provider_with_no_address_is_unsupported_not_missing_credential() {
    // Two different unprobeable states, and the difference is actionable:
    // "link it first" is something the operator can do, "this has no address"
    // is not. A custom provider with no base_url and no preset behind it is
    // the second kind.
    let mut config = Config::default();
    let mut cfg = ProviderConfig::test_config("some-model");
    cfg.enabled = true;
    cfg.base_url = None;
    cfg.api_key = Some("sk-test".to_string());
    config.providers.insert("my-relay".to_string(), cfg);

    let row = refresh_one(config, "my-relay").await;
    assert!(!row.ok);
    assert_eq!(row.kind, Some(DiscoveryFailureKind::Unsupported));
}

fn provider_test_request(base_url: &str) -> JsonRpcRequest {
    JsonRpcRequest::with_id(
        "providers.test",
        Some(json!({
            "name": "task2-provider-verification",
            "config": {
                "protocol": "openai",
                "enabled": true,
                "model": "gpt-4o",
                "base_url": base_url,
                "timeout_seconds": 30
            }
        })),
        json!(1),
    )
}

async fn spawn_provider_probe() -> (
    String,
    tokio::sync::oneshot::Receiver<()>,
    tokio::sync::oneshot::Sender<()>,
    tokio::task::JoinHandle<()>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback provider probe");
    let address = listener.local_addr().unwrap();
    let (request_tx, request_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let (mut socket, _) = listener.accept().await.expect("accept provider probe");
        let mut request = vec![0_u8; 8192];
        let read = socket
            .read(&mut request)
            .await
            .expect("read provider probe");
        assert!(read > 0, "provider probe sent an empty request");
        let _ = request_tx.send(());
        let _ = release_rx.await;
        let events = concat!(
            "data: {\"id\":\"chatcmpl-task2\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"pong\"},\"finish_reason\":null}]}\n\n",
            "data: {\"id\":\"chatcmpl-task2\",\"object\":\"chat.completion.chunk\",\"created\":0,\"model\":\"gpt-4o\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\n",
            "data: [DONE]\n\n"
        );
        let response = format!(
            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            events.len(),
            events
        );
        socket
            .write_all(response.as_bytes())
            .await
            .expect("write provider probe response");
    });
    (
        format!("http://{address}/v1"),
        request_rx,
        release_tx,
        server,
    )
}

#[tokio::test]
async fn named_provider_probe_only_verifies_matching_config() {
    use crate::providers::failover::{global_health, register_global_health, FailoverHealth};
    use std::time::Duration;

    let _guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let previous_home = std::env::var_os("ALEPH_HOME");
    let (_home_scratch, home) = crate::utils::scratch::scratch_root();
    tokio::fs::create_dir_all(&home).await.unwrap();
    std::env::set_var("ALEPH_HOME", &home);

    let name = "task2-provider-verification";
    let mut initial = ProviderConfig::test_config("gpt-4o");
    initial.protocol = Some("openai".into());
    let mut stored = Config::default();
    stored.providers.insert(name.into(), initial);
    let config = Arc::new(RwLock::new(stored));
    let (_vault_scratch, vault) = test_vault();

    let (base_url, request_rx, release_tx, server) = spawn_provider_probe().await;
    let update = JsonRpcRequest::with_id(
        "providers.update",
        Some(json!({
            "name": name,
            "config": {
                "protocol": "openai",
                "enabled": true,
                "model": "gpt-4o",
                "base_url": base_url,
                "timeout_seconds": 30,
                "api_key": "initial-key"
            }
        })),
        json!(1),
    );
    let event_bus = Arc::new(crate::gateway::event_bus::GatewayEventBus::new());
    let response = handle_update(update, config.clone(), event_bus, vault.clone()).await;
    assert!(response.is_success(), "update failed: {:?}", response.error);

    let health = global_health().cloned().unwrap_or_else(|| {
        register_global_health(FailoverHealth::default());
        global_health().expect("global health registered").clone()
    });
    health.open_for_test(name, Duration::from_secs(300)).await;
    release_tx.send(()).unwrap();
    let response = handle_test(
        provider_test_request(&base_url),
        config.clone(),
        vault.clone(),
    )
    .await;
    assert!(response.is_success(), "probe failed: {:?}", response.error);
    assert!(response.result.unwrap()["success"].as_bool().unwrap());
    request_rx.await.unwrap();
    server.await.unwrap();
    assert!(config.read().await.providers[name].verified);
    assert!(health
        .snapshot()
        .await
        .iter()
        .all(|row| row.provider != name));

    // A response for an earlier edit must not verify or heal the newly saved record.
    let (base_url, request_rx, release_tx, server) = spawn_provider_probe().await;
    {
        let mut cfg = config.write().await;
        let provider = cfg.providers.get_mut(name).unwrap();
        provider.base_url = Some(base_url.clone());
        provider.verified = false;
    }
    health.open_for_test(name, Duration::from_secs(300)).await;
    let probe = tokio::spawn(handle_test(
        provider_test_request(&base_url),
        config.clone(),
        vault.clone(),
    ));
    request_rx.await.unwrap();
    config
        .write()
        .await
        .providers
        .get_mut(name)
        .unwrap()
        .timeout_seconds = 31;
    release_tx.send(()).unwrap();
    let response = probe.await.unwrap();
    assert!(response.result.unwrap()["success"].as_bool().unwrap());
    server.await.unwrap();
    assert!(!config.read().await.providers[name].verified);
    assert_eq!(
        health
            .snapshot()
            .await
            .iter()
            .find(|row| row.provider == name)
            .unwrap()
            .circuit,
        "open"
    );

    // The effective Vault credential is part of the tested identity too.
    let (base_url, request_rx, release_tx, server) = spawn_provider_probe().await;
    {
        let mut cfg = config.write().await;
        let provider = cfg.providers.get_mut(name).unwrap();
        provider.timeout_seconds = 30;
        provider.base_url = Some(base_url.clone());
    }
    health.open_for_test(name, Duration::from_secs(300)).await;
    let probe = tokio::spawn(handle_test(
        provider_test_request(&base_url),
        config.clone(),
        vault.clone(),
    ));
    request_rx.await.unwrap();
    vault
        .store_secret(&format!("ai:{name}"), "rotated-key")
        .unwrap();
    release_tx.send(()).unwrap();
    let response = probe.await.unwrap();
    assert!(response.result.unwrap()["success"].as_bool().unwrap());
    server.await.unwrap();
    assert!(!config.read().await.providers[name].verified);
    assert_eq!(
        health
            .snapshot()
            .await
            .iter()
            .find(|row| row.provider == name)
            .unwrap()
            .circuit,
        "open"
    );

    match previous_home {
        Some(value) => std::env::set_var("ALEPH_HOME", value),
        None => std::env::remove_var("ALEPH_HOME"),
    }
}

#[tokio::test]
async fn model_policy_admin_only_rejects_stale_writes_and_publishes() {
    use crate::gateway::event_bus::GatewayEventBus;
    use crate::providers::model_policy::Purpose;
    use crate::providers::session_model_handle::{
        selectable_models, with_test_selectable_models, SelectableModelsSnapshot,
    };
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let mut cfg = config_with_provider("primary");
    cfg.set_default_provider("primary").unwrap();
    cfg.providers
        .insert("other".into(), ProviderConfig::test_config("org/model"));
    let names: std::collections::BTreeSet<_> = cfg.providers.keys().cloned().collect();
    let snapshot = SelectableModelsSnapshot::from_config(&cfg, names.clone(), &names, |_| true);
    let live = Arc::new(RwLock::new(cfg));
    let events = Arc::new(GatewayEventBus::new());
    with_test_selectable_models(Some(snapshot), async {
        let get = || {
            handle_model_policy_get(
                JsonRpcRequest::with_id("providers.model_policy.get", None, json!(1)),
                live.clone(),
            )
        };
        let update = |params| {
            handle_model_policy_update(
                JsonRpcRequest::with_id("providers.model_policy.update", Some(params), json!(2)),
                live.clone(),
                events.clone(),
            )
        };
        let mut edit = get().await.result.unwrap();
        let origin = serde_json::from_value(edit["primary"].clone()).unwrap();
        let target = json!({"provider":"other", "model":"org/model"});
        edit["selection"] = json!({"ordered":[target]});
        edit["notes"] = json!([{"target":target,"note":"Translation"}]);
        let saved = update(edit.clone()).await;
        assert!(saved.error.is_none(), "{:?}", saved.error);
        let saved = saved.result.unwrap();
        assert_eq!(saved["candidates"], json!([target]));
        let target = serde_json::from_value(target).unwrap();
        let active = selectable_models().unwrap();
        assert!(active
            .eligible(&origin, &target, Purpose::ManualFallback)
            .is_ok());
        assert!(active
            .eligible(&origin, &target, Purpose::Delegation)
            .is_err());
        assert_eq!(
            active.note(&target).unwrap().note.as_deref(),
            Some("Translation")
        );
        edit["mode"] = json!("default");
        assert!(update(edit).await.error.is_some());
        assert_eq!(get().await.result.unwrap(), saved);
        let mut disable = saved.clone();
        disable["mode"] = json!("default");
        let disabled = update(disable).await.result.unwrap();
        assert_eq!(disabled["candidates"], json!([]));
        assert_eq!(disabled["selection"], saved["selection"]);
        assert!(selectable_models()
            .unwrap()
            .eligible(&origin, &target, Purpose::ManualFallback)
            .is_err());
        let disk: Config =
            toml::from_str(&std::fs::read_to_string(Config::effective_path()).unwrap()).unwrap();
        assert_eq!(disk.fallback_provider, live.read().await.fallback_provider);
    })
    .await;
}

#[test]
fn model_policy_manual_rebind_does_not_grant_automatic_or_delegation() {
    use crate::providers::session_model_handle::SelectableModelsSnapshot;
    use aleph_protocol::providers::{FallbackChoice, GrantBinding, GrantScope, ModelTarget};
    let mut cfg = config_with_provider("primary");
    cfg.set_default_provider("primary").unwrap();
    let mut backup = ProviderConfig::test_config("org/model");
    backup.base_url = Some("https://old.example.test".to_owned());
    cfg.providers.insert("other".into(), backup);
    let target = ModelTarget {
        provider: "other".into(),
        model: "org/model".into(),
    };
    let snapshot = |cfg: &Config| {
        let names: std::collections::BTreeSet<_> = cfg.providers.keys().cloned().collect();
        SelectableModelsSnapshot::from_config(cfg, names.clone(), &names, |_| true)
    };
    let original = snapshot(&cfg);
    let mut policy = policy::view(&cfg, &original).policy;
    policy.selection = Some(FallbackChoice::Ordered(vec![target.clone()]));
    policy.automatic_grants.push(target.clone());
    policy.delegation_grants.push(target.clone());
    cfg.fallback_provider = Some(policy::apply(&cfg, &original, policy).unwrap());
    let old = policy::view(&cfg, &snapshot(&cfg));
    let wire = serde_json::to_string(&old).unwrap();
    assert!(
        !wire.contains("old.example.test")
            && !wire.contains("test-key")
            && !wire.contains("\"mount\"")
    );
    cfg.providers.get_mut("other").unwrap().base_url = Some("https://new.example.test".to_owned());
    let replaced = snapshot(&cfg);
    assert!(policy::apply(&cfg, &replaced, old.policy).is_err());
    let changed = policy::view(&cfg, &replaced);
    assert!(changed.candidates.is_empty());
    assert_eq!(changed.invalid.len(), 3);
    cfg.fallback_provider = Some(policy::apply(&cfg, &replaced, changed.policy).unwrap());
    let mut edit = policy::view(&cfg, &snapshot(&cfg));
    assert_eq!(edit.invalid.len(), 3);
    edit.policy.rebind.push(GrantBinding {
        scope: GrantScope::Manual,
        target: target.clone(),
    });
    cfg.fallback_provider = Some(policy::apply(&cfg, &replaced, edit.policy).unwrap());
    let rebound = policy::view(&cfg, &snapshot(&cfg));
    assert_eq!(rebound.candidates, vec![target]);
    assert_eq!(rebound.invalid.len(), 2);
    assert!(rebound
        .invalid
        .iter()
        .all(|issue| issue.binding.scope != GrantScope::Manual));
}

#[test]
fn model_policy_legacy_rebind_requires_explicit_provider_scope_and_covers_the_ladder() {
    use crate::providers::session_model_handle::SelectableModelsSnapshot;
    let mut cfg = config_with_provider("primary");
    cfg.set_default_provider("primary").unwrap();
    let mut backup = ProviderConfig::test_config("org/first");
    backup.models.push("org/second".into());
    cfg.providers.insert("backup".into(), backup);
    cfg.fallback_provider = Some(
        toml::from_str("chain=['backup']\nmanual_grants=[{provider='backup',mount='retired'}]")
            .unwrap(),
    );
    let snapshot = |cfg: &Config| {
        let names: std::collections::BTreeSet<_> = cfg.providers.keys().cloned().collect();
        SelectableModelsSnapshot::from_config(cfg, names.clone(), &names, |_| true)
    };
    let roster = snapshot(&cfg);
    let mut view = serde_json::to_value(policy::view(&cfg, &roster)).unwrap();
    assert_eq!(
        view["legacy_invalid"],
        json!([{"provider":"backup", "models":["org/first","org/second"], "reason":"mount_changed"}])
    );
    assert_eq!(view["invalid"], json!([]));
    view["rebind"] = json!([{"scope":"manual","target":{"provider":"backup","model":"org/first"}}]);
    assert!(policy::apply(&cfg, &roster, serde_json::from_value(view.clone()).unwrap()).is_err());
    view["rebind"] = json!([]);
    view["legacy_rebind"] = json!(["backup"]);
    cfg.fallback_provider =
        Some(policy::apply(&cfg, &roster, serde_json::from_value(view).unwrap()).unwrap());
    let rebound = serde_json::to_value(policy::view(&cfg, &snapshot(&cfg))).unwrap();
    assert_eq!(rebound["legacy_invalid"], json!([]));
    assert_eq!(
        rebound["candidates"],
        json!([{"provider":"backup","model":"org/first"},{"provider":"backup","model":"org/second"}])
    );
    assert_eq!(rebound["automatic_grants"], json!([]));
    assert_eq!(rebound["delegation_grants"], json!([]));
}

fn granted_legacy_backup(
    models: &[&str],
) -> (
    Config,
    crate::providers::session_model_handle::SelectableModelsSnapshot,
) {
    use crate::config::types::ManualGrant;
    use crate::providers::session_model_handle::SelectableModelsSnapshot;

    let mut cfg = config_with_provider("primary");
    cfg.set_default_provider("primary").unwrap();
    let mut backup = ProviderConfig::test_config(models[0]);
    backup
        .models
        .extend(models[1..].iter().map(|model| (*model).to_owned()));
    cfg.providers.insert("backup".into(), backup);
    let snapshot = |cfg: &Config| {
        let names: std::collections::BTreeSet<_> = cfg.providers.keys().cloned().collect();
        SelectableModelsSnapshot::from_config(cfg, names.clone(), &names, |_| true)
    };
    let mount = snapshot(&cfg).mount("backup").unwrap().to_owned();
    cfg.fallback_provider = Some(crate::config::FallbackProviderToml {
        chain: vec!["backup".into()],
        manual_grants: Some(vec![ManualGrant {
            provider: "backup".into(),
            model: None,
            mount,
        }]),
        ..Default::default()
    });
    let roster = snapshot(&cfg);
    (cfg, roster)
}

#[tokio::test]
async fn model_policy_legacy_single_cooling_model_explains_empty_candidates() {
    use crate::providers::failover::{health::SelectionHealth, ModelCooldown};
    let (cfg, mut roster) = granted_legacy_backup(&["org/only"]);
    let cooldown = ModelCooldown::default();
    roster.health = Some(SelectionHealth {
        breaker: Default::default(),
        providers: None,
        models: Some(cooldown.clone()),
    });
    let before = policy::view(&cfg, &roster);
    assert_eq!(before.candidates.len(), 1);
    assert!(before.invalid.is_empty());
    cooldown
        .cool("backup", "org/only", std::time::Duration::from_secs(60))
        .await;
    let view = policy::view(&cfg, &roster);
    assert!(view.candidates.is_empty());
    assert!(view.legacy_invalid.is_empty());
    assert_eq!(
        json!(view.invalid),
        json!([{"scope":"manual", "target":{"provider":"backup", "model":"org/only"}, "reason":"cooling"}])
    );
}

#[test]
fn model_policy_legacy_reports_retired_rung_after_healthy_model() {
    let (cfg, roster) = granted_legacy_backup(&["org/first", "deepseek-chat"]);
    let view = policy::view(&cfg, &roster);
    assert!(view.legacy_invalid.is_empty());
    assert_eq!(
        json!(view.candidates),
        json!([{"provider":"backup", "model":"org/first"}])
    );
    assert_eq!(
        json!(view.invalid),
        json!([{"scope":"manual", "target":{"provider":"backup", "model":"deepseek-chat"}, "reason":"deprecated"}])
    );
}
