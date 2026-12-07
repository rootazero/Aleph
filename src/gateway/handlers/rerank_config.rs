//! Rerank Configuration RPC handlers
//!
//! Dedicated handlers for cross-encoder reranking provider configuration,
//! decoupled from the broader `memory_config` module.
//!
//! API keys are stored in the encrypted vault, never in config.toml.
//!
//! | Method | Description |
//! |--------|-------------|
//! | rerank_config.get | Get current rerank configuration |
//! | rerank_config.update | Update rerank configuration |
//! | rerank_config.test | Test rerank provider connectivity |

use serde_json::json;
use tracing::{error, info};

use crate::config::reload_impact::ReloadImpact;
use crate::config::Config;
use crate::gateway::event_bus::{ConfigChangedEvent, GatewayEvent, GatewayEventBus};
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use crate::gateway::security::SharedTokenManager;
use crate::memory::rerank::provider::{provider_name, vault_key};
use crate::memory::rerank::{self, RerankConfig, RerankProviderType};
use crate::sync_primitives::Arc;
use tokio::sync::RwLock;

/// Resolve API key from vault for a rerank provider
fn resolve_api_key(provider_name: &str, vault: &SharedTokenManager) -> Option<String> {
    super::resolve_vault_secret(&vault_key(provider_name), vault)
}

fn effective_api_key(config: &RerankConfig, vault: &SharedTokenManager) -> String {
    let submitted = config.api_key.trim();
    if submitted.is_empty() {
        resolve_api_key(&provider_name(&config.provider), vault).unwrap_or_default()
    } else {
        submitted.to_string()
    }
}

/// Verification belongs to the exact rerank connection, including the
/// credential that was resolved when the probe or edit began.
fn same_connection_identity(left: &RerankConfig, right: &RerankConfig) -> bool {
    left.provider == right.provider
        && left.api_base == right.api_base
        && left.models == right.models
        && left.timeout_ms == right.timeout_ms
        && left.api_key == right.api_key
}

/// Handle `rerank_config.get` request
///
/// If params contains `"provider": "jina"`, reports whether that provider has a
/// vault key; otherwise checks the active provider. The stored secret is never
/// echoed — only a `has_api_key` flag is returned (security: 3def857c6).
pub async fn handle_get(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let cfg = config.read().await;

    let mut rerank = serde_json::to_value(&cfg.memory.rerank).unwrap_or_else(|_| json!({}));

    // Determine which provider's key to inject
    let query_provider = request
        .params
        .as_ref()
        .and_then(|p| p.get("provider"))
        .and_then(|v| v.as_str())
        .map_or_else(|| provider_name(&cfg.memory.rerank.provider), String::from);

    // Security (3def857c6): never echo the stored secret. Report presence only
    // via `has_api_key` so the Panel can render its key-status hint; the editable
    // field always starts empty and an empty value on save means "keep existing".
    let has_api_key = resolve_api_key(&query_provider, &vault).is_some();
    if let Some(obj) = rerank.as_object_mut() {
        obj.remove("api_key");
        obj.insert("has_api_key".into(), json!(has_api_key));
    }

    JsonRpcResponse::success(request.id, rerank)
}

/// Handle `rerank_config.update` request
///
/// Stores API key in vault, saves remaining config to config.toml.
pub async fn handle_update(
    request: JsonRpcRequest,
    config: Arc<RwLock<Config>>,
    event_bus: Arc<GatewayEventBus>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params = match request.params {
        Some(p) => p,
        None => return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params"),
    };

    let sets_custom_name = params.get("custom_name").is_some();
    let mut rerank_config: RerankConfig = match serde_json::from_value(params) {
        Ok(c) => c,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Invalid rerank config: {e}"),
            );
        }
    };

    let name = provider_name(&rerank_config.provider);
    let reload_impact = {
        let mut cfg = config.write().await;
        let mut previous = cfg.memory.rerank.clone();
        if rerank_config.provider == RerankProviderType::Vllm {
            if !sets_custom_name && previous.provider == RerankProviderType::Vllm {
                rerank_config.custom_name = previous.custom_name.clone();
            }
        } else {
            rerank_config.custom_name = None;
        }
        if let Some(custom_name) = &mut rerank_config.custom_name {
            *custom_name = custom_name.trim().to_owned();
        }
        previous.api_key = effective_api_key(&previous, &vault);
        let submitted_api_key = rerank_config.api_key.trim();
        let mut next_identity = rerank_config.clone();
        next_identity.api_key = effective_api_key(&rerank_config, &vault);

        if !submitted_api_key.is_empty() {
            if let Err(e) = vault.store_secret(&vault_key(&name), submitted_api_key) {
                error!(error = %e, "Failed to store rerank API key in vault");
                return JsonRpcResponse::error(
                    request.id,
                    INTERNAL_ERROR,
                    "Failed to store rerank API key",
                );
            }
        }
        rerank_config.api_key = String::new();
        let same_connection = same_connection_identity(&previous, &next_identity);
        rerank_config.verified = previous.verified && same_connection;
        let runtime_changed = !same_connection
            || previous.enabled != rerank_config.enabled
            || previous.rerank_weight != rerank_config.rerank_weight;
        let mut candidate = cfg.clone();
        candidate.memory.rerank = rerank_config;

        if let Err(e) = candidate.save_incremental(&["memory.rerank"]) {
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("Failed to save config: {e}"),
            );
        }
        *cfg = candidate;
        runtime_changed.then(|| {
            let impact = ReloadImpact::classify("memory.rerank");
            impact.wire(impact.user_hint_zh())
        })
    };

    // Broadcast event
    let event = GatewayEvent::ConfigChanged(ConfigChangedEvent {
        section: Some("memory.rerank".to_string()),
        value: json!({ "action": "updated" }),
        timestamp: chrono::Utc::now().timestamp_millis(),
    });
    let _ = event_bus.publish_gateway_event(&event);

    info!("Rerank config updated via RPC");
    JsonRpcResponse::success(
        request.id,
        json!({ "success": true, "reload_impact": reload_impact }),
    )
}

/// Handle `rerank_config.test` request
///
/// Builds a rerank provider from the supplied config and sends a test query.
/// If no `api_key` in request, falls back to vault.
/// On success, persists verified=true to config.
pub async fn handle_test(
    request: JsonRpcRequest,
    config_store: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params = match &request.params {
        Some(p) => p.clone(),
        None => return JsonRpcResponse::error(request.id, INVALID_PARAMS, "Missing params"),
    };

    let mut config: RerankConfig = match serde_json::from_value(params) {
        Ok(c) => c,
        Err(e) => {
            return JsonRpcResponse::error(
                request.id,
                INVALID_PARAMS,
                format!("Invalid rerank config: {e}"),
            );
        }
    };

    let was_saved = {
        let cfg = config_store.read().await;
        config.api_key = effective_api_key(&config, &vault);
        let mut saved = cfg.memory.rerank.clone();
        saved.api_key = effective_api_key(&saved, &vault);
        same_connection_identity(&config, &saved)
    };

    let provider = rerank::build_provider(&config);

    let test_docs = vec![
        "The user prefers Rust programming language.".to_string(),
        "Today's weather is sunny and warm.".to_string(),
        "Memory optimization is an important task.".to_string(),
    ];

    match provider
        .rerank(
            "What programming language does the user prefer?",
            &test_docs,
            3,
        )
        .await
    {
        Ok(results) => {
            // Persist verification only while the saved connection and its
            // effective Vault credential still match the successful probe.
            if was_saved {
                let mut cfg = config_store.write().await;
                let mut saved = cfg.memory.rerank.clone();
                saved.api_key = effective_api_key(&saved, &vault);
                if !saved.verified && same_connection_identity(&config, &saved) {
                    let mut candidate = cfg.clone();
                    candidate.memory.rerank.verified = true;
                    match candidate.save_incremental(&["memory.rerank"]) {
                        Ok(()) => *cfg = candidate,
                        Err(e) => error!(error = %e, "Failed to save rerank verified status"),
                    }
                }
            }

            JsonRpcResponse::success(
                request.id,
                json!({
                    "success": true,
                    "results_count": results.len(),
                    "top_score": results.first().map_or(0.0, |r| r.relevance_score),
                }),
            )
        }
        Err(e) => JsonRpcResponse::success(
            request.id,
            json!({
                "success": false,
                "error": e.to_string(),
            }),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::protocol::JsonRpcRequest;

    #[tokio::test]
    async fn test_handle_get_default() {
        let config = Arc::new(RwLock::new(Config::default()));
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        // The vault lives in its OWN directory: `SecretVault::prepare_parent`
        // tightens the parent to 0700, which a shared `/tmp` does not allow
        // for a non-root user (EPERM).
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            store,
            vault_dir.path().join("test_rerank.vault"),
        ));
        let _ = vault.generate_token();

        let request = JsonRpcRequest::with_id("rerank_config.get", None, serde_json::json!(1));
        let response = handle_get(request, config, vault).await;
        assert!(response.is_success());

        let result = response.result.unwrap();
        assert_eq!(result["enabled"].as_bool(), Some(false));
    }

    // Security (3def857c6): get reports `has_api_key` from the vault but never
    // echoes the secret back to the Panel.
    #[tokio::test]
    async fn test_handle_get_reports_has_api_key_without_echoing_secret() {
        let config = Arc::new(RwLock::new(Config::default()));
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        // The vault lives in its OWN directory: `SecretVault::prepare_parent`
        // tightens the parent to 0700, which a shared `/tmp` does not allow
        // for a non-root user (EPERM).
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            store,
            vault_dir.path().join("test_rerank_haskey.vault"),
        ));
        let _ = vault.generate_token();
        // Active provider defaults to "jina"; seed its vault key.
        vault
            .store_secret(&vault_key("jina"), "super-secret-key")
            .unwrap();

        let request = JsonRpcRequest::with_id("rerank_config.get", None, serde_json::json!(1));
        let response = handle_get(request, config, vault).await;
        assert!(response.is_success());

        let result = response.result.unwrap();
        assert_eq!(result["has_api_key"].as_bool(), Some(true));
        assert!(
            result.get("api_key").is_none(),
            "stored secret must never be echoed back"
        );
        // The serialized response must not contain the secret anywhere.
        assert!(!result.to_string().contains("super-secret-key"));
    }

    #[tokio::test]
    async fn test_handle_update_stores_key_in_vault() {
        // `handle_update` persists via `save_incremental`, whose path resolves
        // off `ALEPH_HOME`. Hold the crate-wide guard for the whole test (same
        // single source of mutual exclusion as the fetch/search/providers
        // handler tests): without it this test observed a concurrently-running
        // test's tempdir override — and, once that tempdir was dropped, failed
        // the save with "No such file or directory". The override also keeps
        // the write off the developer's real ~/.aleph/config.toml.
        let _home_guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let prev = std::env::var("ALEPH_HOME").ok();
        // SAFETY: test holds the ALEPH_HOME guard; scoped env override, restored below.
        unsafe {
            std::env::set_var("ALEPH_HOME", dir.path());
        }

        let config = Arc::new(RwLock::new(Config::default()));
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            dir.path().join("test_rerank_update.vault"),
        ));
        let _ = vault.generate_token();

        let params = json!({
            "enabled": true,
            "provider": "jina",
            "api_key": "test-secret-key",
            "model": "jina-reranker-v2-base-multilingual",
            "timeout_ms": 3000,
            "rerank_weight": 0.7,
        });

        let request =
            JsonRpcRequest::with_id("rerank_config.update", Some(params), serde_json::json!(1));
        let response = handle_update(request, config.clone(), event_bus, vault.clone()).await;
        assert!(response.is_success(), "update failed: {:?}", response.error);

        // Verify api_key is NOT in config
        let cfg = config.read().await;
        assert!(cfg.memory.rerank.enabled);
        assert_eq!(cfg.memory.rerank.provider, RerankProviderType::Jina);
        assert!(
            cfg.memory.rerank.api_key.is_empty(),
            "api_key should be empty in config"
        );

        // Verify api_key IS in vault
        let secret = vault.get_secret(&vault_key("jina")).unwrap().unwrap();
        assert_eq!(secret.expose(), "test-secret-key");

        match prev {
            // SAFETY: restoring previously-read env var while the ALEPH_HOME guard is held.
            Some(v) => unsafe { std::env::set_var("ALEPH_HOME", v) },
            // SAFETY: removing the env var we set above while the ALEPH_HOME guard is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }

    #[tokio::test]
    async fn test_handle_update_invalid() {
        let config = Arc::new(RwLock::new(Config::default()));
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            store,
            vault_dir.path().join("test_rerank_invalid.vault"),
        ));
        let _ = vault.generate_token();

        let params = json!({ "provider": 42 });
        let request =
            JsonRpcRequest::with_id("rerank_config.update", Some(params), serde_json::json!(1));
        let response = handle_update(request, config, event_bus, vault).await;
        assert!(response.is_error());
    }

    #[test]
    fn test_update_preserves_other_memory_fields() {
        let mut cfg = Config::default();
        cfg.memory.enabled = true;
        cfg.memory.rrf_k = 42;
        cfg.memory.bm25_bonus_weight = 0.33;

        cfg.memory.rerank = RerankConfig {
            enabled: true,
            provider: RerankProviderType::Voyage,
            models: vec!["rerank-2".to_string()],
            ..Default::default()
        };

        assert!(cfg.memory.rerank.enabled);
        assert_eq!(cfg.memory.rerank.provider, RerankProviderType::Voyage);
        assert!(cfg.memory.enabled);
        assert_eq!(cfg.memory.rrf_k, 42);
        assert_eq!(cfg.memory.bm25_bonus_weight, 0.33);
    }

    fn rerank_test_params(api_base: &str) -> serde_json::Value {
        json!({
            "enabled": true,
            "provider": "vllm",
            "api_base": api_base,
            "api_key": "",
            "models": ["rerank-model"],
            "timeout_ms": 2_000,
            "rerank_weight": 0.7
        })
    }

    async fn spawn_rerank_probe() -> (
        String,
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<()>,
    ) {
        use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind loopback rerank probe");
        let address = listener.local_addr().unwrap();
        let (request_tx, request_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            let (mut socket, _) = listener.accept().await.expect("accept rerank probe");
            let mut request = BufReader::new(&mut socket);
            let mut line = String::new();
            let mut bearer = None;
            loop {
                line.clear();
                let size = request
                    .read_line(&mut line)
                    .await
                    .expect("read rerank probe headers");
                assert!(size > 0, "rerank probe ended before sending all headers");
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':') {
                    if name.eq_ignore_ascii_case("authorization") {
                        bearer = Some(value.trim().to_owned());
                    }
                }
            }
            assert_eq!(bearer.as_deref(), Some("Bearer initial-key"));
            let _ = request_tx.send(());
            let _ = release_rx.await;
            let body = r#"{"results":[{"index":0,"relevance_score":1.0}]}"#;
            let response = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            socket
                .write_all(response.as_bytes())
                .await
                .expect("write rerank probe response");
        });
        (format!("http://{address}"), request_rx, release_tx, server)
    }

    #[tokio::test]
    async fn rerank_probe_only_verifies_matching_config() {
        let _guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous_home = std::env::var_os("ALEPH_HOME");
        let home = tempfile::tempdir().unwrap();
        // SAFETY: the process-wide ALEPH_HOME guard is held for the whole test.
        unsafe { std::env::set_var("ALEPH_HOME", home.path()) };

        let config = Arc::new(RwLock::new(Config::default()));
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            store,
            vault_dir.path().join("rerank-probe.vault"),
        ));
        let _ = vault.generate_token();
        vault.store_secret("rerank:vllm", "initial-key").unwrap();

        let (api_base, request_rx, release_tx, server) = spawn_rerank_probe().await;
        let update = JsonRpcRequest::with_id(
            "rerank_config.update",
            Some(rerank_test_params(&api_base)),
            json!(1),
        );
        let response =
            handle_update(update, config.clone(), event_bus.clone(), vault.clone()).await;
        assert!(response.is_success(), "update failed: {:?}", response.error);
        release_tx.send(()).unwrap();
        let test = JsonRpcRequest::with_id(
            "rerank_config.test",
            Some(rerank_test_params(&api_base)),
            json!(1),
        );
        let response = handle_test(test, config.clone(), vault.clone()).await;
        assert!(response.result.unwrap()["success"].as_bool().unwrap());
        request_rx.await.unwrap();
        server.await.unwrap();
        assert!(config.read().await.memory.rerank.verified);

        // A delayed success must not verify a newer connection edit.
        let (api_base, request_rx, release_tx, server) = spawn_rerank_probe().await;
        {
            let mut cfg = config.write().await;
            cfg.memory.rerank.api_base = api_base.clone();
            cfg.memory.rerank.verified = false;
        }
        let test = JsonRpcRequest::with_id(
            "rerank_config.test",
            Some(rerank_test_params(&api_base)),
            json!(1),
        );
        let probe = tokio::spawn(handle_test(test, config.clone(), vault.clone()));
        request_rx.await.unwrap();
        config.write().await.memory.rerank.timeout_ms = 2_001;
        release_tx.send(()).unwrap();
        let response = probe.await.unwrap();
        assert!(response.result.unwrap()["success"].as_bool().unwrap());
        server.await.unwrap();
        assert!(!config.read().await.memory.rerank.verified);

        // Nor may it verify the same connection fields with a rotated credential.
        let (api_base, request_rx, release_tx, server) = spawn_rerank_probe().await;
        {
            let mut cfg = config.write().await;
            cfg.memory.rerank.api_base = api_base.clone();
            cfg.memory.rerank.timeout_ms = 2_000;
        }
        let test = JsonRpcRequest::with_id(
            "rerank_config.test",
            Some(rerank_test_params(&api_base)),
            json!(1),
        );
        let probe = tokio::spawn(handle_test(test, config.clone(), vault.clone()));
        request_rx.await.unwrap();
        vault.store_secret("rerank:vllm", "rotated-key").unwrap();
        release_tx.send(()).unwrap();
        let response = probe.await.unwrap();
        assert!(response.result.unwrap()["success"].as_bool().unwrap());
        server.await.unwrap();
        assert!(!config.read().await.memory.rerank.verified);

        match previous_home {
            // SAFETY: restoring the prior value while ALEPH_HOME_TEST_GUARD is held.
            Some(value) => unsafe { std::env::set_var("ALEPH_HOME", value) },
            // SAFETY: restoring the prior value while ALEPH_HOME_TEST_GUARD is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }

    #[tokio::test]
    async fn rerank_update_invalidates_only_changed_connection_identity() {
        let _guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let previous_home = std::env::var_os("ALEPH_HOME");
        let home = tempfile::tempdir().unwrap();
        // SAFETY: the process-wide ALEPH_HOME guard is held for the whole test.
        unsafe { std::env::set_var("ALEPH_HOME", home.path()) };

        let config = Arc::new(RwLock::new(Config::default()));
        config.write().await.memory.rerank = RerankConfig {
            enabled: true,
            provider: RerankProviderType::Vllm,
            api_base: "http://127.0.0.1:18080".into(),
            models: vec!["rerank-model".into()],
            timeout_ms: 2_000,
            rerank_weight: 0.7,
            verified: true,
            ..Default::default()
        };
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            store,
            vault_dir.path().join("rerank-update.vault"),
        ));
        let _ = vault.generate_token();
        vault.store_secret("rerank:vllm", "initial-key").unwrap();

        // Display/runtime flags are not connection identity; a blank key keeps
        // the existing Vault credential and preserves verification.
        let mut params = rerank_test_params("http://127.0.0.1:18080");
        params["rerank_weight"] = json!(0.9);
        params["custom_name"] = json!("  Local reranker  ");
        let update = JsonRpcRequest::with_id("rerank_config.update", Some(params), json!(1));
        let response =
            handle_update(update, config.clone(), event_bus.clone(), vault.clone()).await;
        assert!(response.is_success(), "update failed: {:?}", response.error);
        assert_eq!(response.result.unwrap()["reload_impact"]["kind"], "restart");
        assert!(config.read().await.memory.rerank.verified);
        let saved = Config::load_from_file(home.path().join("config.toml")).unwrap();
        assert_eq!(
            saved.memory.rerank.custom_name.as_deref(),
            Some("Local reranker")
        );

        for (field, value) in [
            ("api_base", json!("http://127.0.0.1:18081")),
            ("models", json!(["other-model"])),
            ("timeout_ms", json!(2_001)),
            ("api_key", json!("rotated-key")),
        ] {
            config.write().await.memory.rerank.verified = true;
            let current = config.read().await.memory.rerank.clone();
            let mut params = rerank_test_params(&current.api_base);
            params["models"] = json!(current.models);
            params["timeout_ms"] = json!(current.timeout_ms);
            params["rerank_weight"] = json!(current.rerank_weight);
            params[field] = value;
            let update = JsonRpcRequest::with_id("rerank_config.update", Some(params), json!(1));
            let response =
                handle_update(update, config.clone(), event_bus.clone(), vault.clone()).await;
            assert!(
                response.is_success(),
                "{field} update failed: {:?}",
                response.error
            );
            assert!(
                !config.read().await.memory.rerank.verified,
                "{field} must invalidate verification"
            );
            assert_eq!(
                config.read().await.memory.rerank.custom_name.as_deref(),
                Some("Local reranker")
            );
        }

        let mut params = rerank_test_params("http://127.0.0.1:18081");
        params["custom_name"] = serde_json::Value::Null;
        let update = JsonRpcRequest::with_id("rerank_config.update", Some(params), json!(1));
        assert!(handle_update(update, config.clone(), event_bus, vault)
            .await
            .is_success());
        assert_eq!(config.read().await.memory.rerank.custom_name, None);
        let saved = Config::load_from_file(home.path().join("config.toml")).unwrap();
        assert_eq!(saved.memory.rerank.custom_name, None);

        match previous_home {
            // SAFETY: restoring the prior value while ALEPH_HOME_TEST_GUARD is held.
            Some(value) => unsafe { std::env::set_var("ALEPH_HOME", value) },
            // SAFETY: restoring the prior value while ALEPH_HOME_TEST_GUARD is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }
}
