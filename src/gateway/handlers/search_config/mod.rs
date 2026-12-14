//! Search configuration RPC handlers
//!
//! Provides RPC methods for managing search settings.

mod delete;
// `pub(crate)` so `search::handle`'s live rebuild resolves backend keys by
// the one definition of the vault-key format (`dto::vault_key`) rather than
// a second spelling of "search:<name>".
pub(crate) mod dto;
mod get;
mod test;
mod update;

pub use delete::handle_delete_backend;
pub use dto::{SearchBackendDto, SearchConfigDto};
pub use get::handle_get;
pub use test::{handle_test, SearchTestResult};
pub use update::handle_update;

// Publish before releasing the config write guard. A queued writer must not
// introduce a cancellation point between persistence and registry replacement.
fn publish_search(cfg: &crate::config::Config) -> crate::config::ReloadImpact {
    let landed = crate::config::live_apply::apply_live_sections_without_terminal(cfg, &["search"]);
    crate::config::classify_verified("search", &landed)
}

#[cfg(test)]
mod tests {
    use super::dto::vault_key;
    use super::*;
    use crate::config::Config;
    use crate::gateway::event_bus::GatewayEventBus;
    use crate::gateway::protocol::JsonRpcRequest;
    use crate::gateway::security::{SecurityStore, SharedTokenManager};
    use crate::sync_primitives::Arc;
    use tokio::sync::RwLock;

    fn update_dto_params(backends: serde_json::Value) -> serde_json::Value {
        serde_json::json!({
            "enabled": true,
            "default_provider": "tavily",
            "max_results": 5,
            "timeout_seconds": 10,
            "pii_enabled": false,
            "pii_scrub_email": false,
            "pii_scrub_phone": false,
            "pii_scrub_ssn": false,
            "pii_scrub_credit_card": false,
            "backends": backends,
        })
    }

    // Security (3def857c6): get reports per-backend `has_api_key` from the vault
    // but never echoes the secret back to the Panel.
    #[tokio::test]
    async fn test_handle_get_reports_has_api_key_without_echoing_secret() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = crate::utils::paths::AlephHomeEnvGuard::acquire_and_set(home.path());
        let base = Config {
            search: Some(crate::config::types::SearchConfigInternal {
                enabled: true,
                default_provider: "company-search".to_string(),
                fallback_providers: None,
                max_results: 5,
                timeout_seconds: 10,
                backends: std::collections::HashMap::from([(
                    "company-search".to_string(),
                    crate::config::types::SearchBackendConfig {
                        provider_type: "brave".to_string(),
                        api_key: None,
                        base_url: None,
                        engine_id: None,
                        engines: None,
                        min_request_interval_ms: None,
                        verified: true,
                        allow_private_upstream: false,
                    },
                )]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let config = Arc::new(RwLock::new(base));
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        // The vault lives in its OWN directory: `SecretVault::prepare_parent`
        // tightens the parent to 0700, which a shared `/tmp` does not allow
        // for a non-root user (EPERM).
        let vault_dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            store,
            vault_dir.path().join("test_search_haskey.vault"),
        ));
        let _ = vault.generate_token();
        vault
            .store_secret(&vault_key("company-search"), "super-secret-key")
            .unwrap();

        let request = JsonRpcRequest::with_id("search_config.get", None, serde_json::json!(1));
        let response = handle_get(request, config, vault).await;
        assert!(response.is_success());

        let result = response.result.unwrap();
        assert_eq!(result["supports_patch_v1"], true);
        let backend = &result["backends"][0];
        assert_eq!(backend["name"].as_str(), Some("company-search"));
        assert_eq!(backend["provider_type"].as_str(), Some("brave"));
        assert_eq!(backend["has_api_key"].as_bool(), Some(true));
        assert!(
            backend.get("api_key").is_none(),
            "stored secret must never be echoed back"
        );
        assert!(!result.to_string().contains("super-secret-key"));
    }

    #[tokio::test]
    async fn draft_does_not_verify_and_saved_probe_rechecks_the_tested_connection() {
        use super::test::{test_connection, SearchTestResult};
        use crate::config::types::SearchBackendConfig;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let directory = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            directory.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        let base = Config {
            search: Some(
                serde_json::from_value(serde_json::json!({
                    "backends": { "office": {
                        "provider_type": "searxng", "base_url": "https://office.example.org"
                    }}
                }))
                .unwrap(),
            ),
            ..Default::default()
        };
        let config = Arc::new(RwLock::new(base));
        let probe = |mode, edit_while_testing| {
            let config_for_probe = config.clone();
            test_connection(
                JsonRpcRequest::with_id(
                    "search_config.test",
                    Some(serde_json::json!({"name": "office", "mode": mode})),
                    serde_json::json!(1),
                ),
                config.clone(),
                vault.clone(),
                async move |backend: &SearchBackendConfig, _, _| {
                    assert_eq!(
                        backend.base_url.as_deref(),
                        Some("https://office.example.org")
                    );
                    if edit_while_testing {
                        config_for_probe
                            .write()
                            .await
                            .search
                            .as_mut()
                            .unwrap()
                            .backends
                            .get_mut("office")
                            .unwrap()
                            .engines = Some("bing".into());
                    }
                    SearchTestResult {
                        success: true,
                        message: String::new(),
                        verified: false,
                    }
                },
            )
        };
        let read_verified = |response: crate::gateway::protocol::JsonRpcResponse| {
            let body = response.result.expect("test result");
            assert_eq!(body["success"], true, "{body}");
            body["verified"].as_bool().unwrap()
        };
        assert!(!read_verified(probe("draft", false).await));
        assert!(!read_verified(probe("saved", true).await));
        assert!(read_verified(probe("saved", false).await));
        assert!(config.read().await.search.as_ref().unwrap().backends["office"].verified);
    }

    #[tokio::test]
    async fn late_probe_cannot_verify_recreated_backend() {
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        let config = Arc::new(RwLock::new(Config::default()));
        let events = Arc::new(GatewayEventBus::new());
        let save = async || {
            let patch = json!({"patch": {"backends": [
                {"name": "office", "provider_type": "duckduckgo"}
            ]}});
            let response = handle_update(
                JsonRpcRequest::with_id("search_config.update", Some(patch), json!(1)),
                config.clone(),
                events.clone(),
                vault.clone(),
            )
            .await;
            assert!(response.is_success(), "{response:?}");
        };
        save().await;
        let response = test::test_connection(
            JsonRpcRequest::with_id(
                "search_config.test",
                Some(json!({"name": "office", "mode": "saved"})),
                json!(2),
            ),
            config.clone(),
            vault.clone(),
            async |_, _, _| {
                // Complete both writes before the original probe returns.
                let deleted = handle_delete_backend(
                    JsonRpcRequest::with_id(
                        "search_config.deleteBackend",
                        Some(json!({"name": "office"})),
                        json!(3),
                    ),
                    config.clone(),
                    events.clone(),
                    vault.clone(),
                )
                .await;
                assert!(deleted.is_success(), "{deleted:?}");
                {
                    let cfg = config.read().await;
                    assert!(!cfg.search.as_ref().unwrap().backends.contains_key("office"));
                }
                save().await;
                SearchTestResult {
                    success: true,
                    message: String::new(),
                    verified: false,
                }
            },
        )
        .await
        .result
        .expect("saved probe result");
        assert_eq!(response["success"], true);
        let cfg = config.read().await;
        let recreated = &cfg.search.as_ref().unwrap().backends["office"];
        assert!(!recreated.verified);
        assert_eq!(response["verified"], false);
    }

    #[tokio::test]
    async fn saved_probe_survives_replay_but_not_a_reverted_connection_change() {
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        let config = Arc::new(RwLock::new(Config::default()));
        let events = Arc::new(GatewayEventBus::new());
        let save = async |private: bool| {
            let patch = json!({"patch": {"backends": [{
                "name": "office", "provider_type": "duckduckgo", "allow_private_upstream": private
            }]}});
            let response = handle_update(
                JsonRpcRequest::with_id("search_config.update", Some(patch), json!(1)),
                config.clone(),
                events.clone(),
                vault.clone(),
            )
            .await;
            assert!(response.is_success(), "{response:?}");
        };
        save(false).await;
        let key = vault_key("office");
        vault.store_secret(&key, "original").unwrap();
        for (changed, rotate) in [(true, false), (true, true), (false, false)] {
            let response = test::test_connection(
                JsonRpcRequest::with_id(
                    "search_config.test",
                    Some(json!({"name": "office", "mode": "saved"})),
                    json!(2),
                ),
                config.clone(),
                vault.clone(),
                async |_, _, _| {
                    if rotate {
                        vault.store_secret(&key, "temporary").unwrap();
                        vault.store_secret(&key, "original").unwrap();
                    } else if changed {
                        save(true).await;
                    }
                    save(false).await;
                    SearchTestResult {
                        success: true,
                        message: String::new(),
                        verified: false,
                    }
                },
            )
            .await
            .result
            .expect("saved probe result");
            assert_eq!(response["success"], true);
            assert_eq!(response["verified"], !changed);
            let cfg = config.read().await;
            assert_eq!(
                cfg.search.as_ref().unwrap().backends["office"].verified,
                !changed
            );
        }
    }

    fn probe_fixture(dir: &tempfile::TempDir) -> (Arc<RwLock<Config>>, Arc<SharedTokenManager>) {
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        let cfg = Config {
            search: Some(
                serde_json::from_value(serde_json::json!({
                    "backends": {"office": {"provider_type": "duckduckgo"}}
                }))
                .unwrap(),
            ),
            ..Default::default()
        };
        (Arc::new(RwLock::new(cfg)), vault)
    }

    #[tokio::test]
    async fn saved_probe_survives_unrelated_config_patch() {
        use crate::config::{
            backup::ConfigBackup,
            patcher::{ConfigPatcher, PatchRequest},
        };
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, vault) = probe_fixture(&dir);
        let file = dir.path().join("config.toml");
        let patcher = ConfigPatcher::new(
            config.clone(),
            file,
            ConfigBackup::new(dir.path().join("backups"), 3),
        );
        let enabled = !config.read().await.acp.enabled;
        let response = test::test_connection(
            JsonRpcRequest::with_id(
                "search_config.test",
                Some(json!({"name":"office", "mode":"saved"})),
                json!(1),
            ),
            config.clone(),
            vault,
            async |_, _, _| {
                patcher
                    .apply(PatchRequest {
                        path: "acp.enabled".into(),
                        patch: json!(enabled),
                        dry_run: false,
                        health_check: false,
                    })
                    .await
                    .unwrap();
                assert_eq!(config.read().await.acp.enabled, enabled);
                SearchTestResult {
                    success: true,
                    message: String::new(),
                    verified: false,
                }
            },
        )
        .await
        .result
        .unwrap();
        assert_eq!(response["success"], true);
        assert_eq!(response["verified"], true);
        assert!(config.read().await.search.as_ref().unwrap().backends["office"].verified);
    }

    #[tokio::test]
    async fn saved_probe_rejects_temporary_key_only_for_the_tested_backend() {
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, vault) = probe_fixture(&dir);
        for (name, verified) in [("office", false), ("other", true)] {
            let response = test::test_connection(
                JsonRpcRequest::with_id(
                    "search_config.test",
                    Some(json!({"name":"office","mode":"saved"})),
                    json!(1),
                ),
                config.clone(),
                vault.clone(),
                async |row: &crate::config::types::SearchBackendConfig, _, _| {
                    assert!(row.api_key.is_none());
                    let key = vault_key(name);
                    vault.store_secret(&key, "temporary").unwrap();
                    assert!(vault.delete_secret(&key).unwrap());
                    SearchTestResult {
                        success: true,
                        message: String::new(),
                        verified: false,
                    }
                },
            )
            .await
            .result
            .unwrap();
            assert_eq!(response["success"], true);
            assert_eq!(response["verified"], verified);
            assert_eq!(
                config.read().await.search.as_ref().unwrap().backends["office"].verified,
                verified
            );
        }
    }

    #[tokio::test]
    async fn unreadable_saved_credential_is_not_a_missing_backend() {
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, vault) = probe_fixture(&dir);
        vault
            .store_secret(&vault_key("office"), "original")
            .unwrap();
        let late = test::test_connection(
            JsonRpcRequest::with_id(
                "search_config.test",
                Some(json!({"name":"office","mode":"saved"})),
                json!(1),
            ),
            config.clone(),
            vault.clone(),
            async |_, _, _| {
                // Switch the token after the initial read so the receipt fails to decrypt.
                vault.generate_token().unwrap();
                SearchTestResult {
                    success: true,
                    message: String::new(),
                    verified: false,
                }
            },
        )
        .await;
        assert_eq!(
            late.error.unwrap().code,
            crate::gateway::protocol::INTERNAL_ERROR
        );
        for mode in ["saved", "legacy", "draft"] {
            let response = test::test_connection(
                JsonRpcRequest::with_id(
                    "search_config.test",
                    Some(json!({"name":"office", "mode": mode})),
                    json!(1),
                ),
                config.clone(),
                vault.clone(),
                async |_, _, _| panic!("cannot probe with an unreadable credential"),
            )
            .await;
            assert_eq!(
                response.error.unwrap().code,
                crate::gateway::protocol::INTERNAL_ERROR
            );
        }
        assert!(!config.read().await.search.as_ref().unwrap().backends["office"].verified);
    }

    #[tokio::test]
    async fn queued_writer_cannot_interrupt_search_update_or_delete_after_save() {
        use serde_json::json;

        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let (config, vault) = probe_fixture(&dir);
        let events = Arc::new(GatewayEventBus::new());
        for delete in [false, true] {
            let guard = config.write().await;
            let mut operation = std::pin::pin!(async {
                if delete {
                    handle_delete_backend(
                        JsonRpcRequest::with_id(
                            "search_config.deleteBackend",
                            Some(json!({"name":"office"})),
                            json!(1),
                        ),
                        config.clone(),
                        events.clone(),
                        vault.clone(),
                    )
                    .await
                } else {
                    handle_update(
                        JsonRpcRequest::with_id(
                            "search_config.update",
                            Some(json!({"patch":{"max_results":7}})),
                            json!(1),
                        ),
                        config.clone(),
                        events.clone(),
                        vault.clone(),
                    )
                    .await
                }
            });
            let mut queued = std::pin::pin!(config.write());
            assert!(futures::poll!(&mut operation).is_pending());
            assert!(futures::poll!(&mut queued).is_pending());
            drop(guard);
            let std::task::Poll::Ready(response) = futures::poll!(&mut operation) else {
                panic!("Search write suspended behind the next writer");
            };
            assert!(response.is_success(), "{response:?}");
            let next = queued.await;
            let search = next.search.as_ref().unwrap();
            assert_eq!(search.max_results, 7);
            assert_eq!(search.backends.contains_key("office"), !delete);
        }
    }

    #[tokio::test]
    async fn search_delta_rejects_invalid_companion_before_rotating_credentials() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        vault
            .store_secret(&vault_key("office"), "original")
            .unwrap();
        let mut cfg = Config::default();
        let search = cfg.search.get_or_insert_default();
        search.enabled = true;
        search.default_provider = "office".into();
        search.backends.insert(
            "office".into(),
            serde_json::from_value(serde_json::json!({
                "provider_type": "tavily", "verified": true
            }))
            .unwrap(),
        );
        let config = Arc::new(RwLock::new(cfg));
        let body = serde_json::json!({"patch": {"backends": [
            {"name": "office", "api_key": "replacement"},
            {"name": "invalid", "provider_type": "searxng", "base_url": "invalid"}
        ]}});
        let response = handle_update(
            JsonRpcRequest::with_id("search_config.update", Some(body), serde_json::json!(1)),
            config.clone(),
            Arc::new(GatewayEventBus::new()),
            vault.clone(),
        )
        .await;
        assert_eq!(
            response.error.unwrap().code,
            crate::gateway::protocol::INVALID_PARAMS
        );
        assert_eq!(
            dto::resolve_api_key("office", &vault).as_deref(),
            Some("original")
        );
        let current = config.read().await;
        let rows = &current.search.as_ref().unwrap().backends;
        assert!(rows["office"].verified);
        assert!(!rows.contains_key("invalid"));
    }

    #[tokio::test]
    async fn patch_preserves_unrelated_search_and_privacy() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        vault
            .store_secret(&vault_key("office"), "stored-key")
            .unwrap();
        let config = Arc::new(RwLock::new(Config::default()));
        let events = Arc::new(GatewayEventBus::new());
        let update = |body| {
            handle_update(
                JsonRpcRequest::with_id("search_config.update", Some(body), serde_json::json!(1)),
                config.clone(),
                events.clone(),
                vault.clone(),
            )
        };
        let initial = update(serde_json::json!({"patch": {
            "pii_scrub_phone": true, "max_results": 100,
            "backends": [{"name": "office", "provider_type": "searxng", "base_url": "https://search.example.org", "engines": "bing", "allow_private_upstream": true},
                {"name": "brave"}]
        }})).await;
        assert!(initial.is_success(), "{initial:?}");
        let invalid = update(serde_json::json!({"patch": {"max_results": 1, "backends": [
            {"name": "office", "engines": "google"}, {"name": "invalid", "provider_type": "unknown"}
        ]}}))
        .await;
        assert!(!invalid.is_success());
        {
            let cfg = config.read().await;
            assert_eq!(
                cfg.search.as_ref().unwrap().backends["office"]
                    .engines
                    .as_deref(),
                Some("bing")
            );
        }
        assert!(update(
            serde_json::json!({"patch": {"backends": [{"name": "office", "engines": null}]}})
        )
        .await
        .is_success());
        let response = handle_get(
            JsonRpcRequest::with_id("search_config.get", None, serde_json::json!(1)),
            config,
            vault,
        )
        .await;
        let result = response.result.unwrap();
        let backends = result["backends"].as_array().unwrap();
        let office = backends.iter().find(|b| b["name"] == "office").unwrap();
        assert_eq!(office["provider_type"], "searxng");
        assert_eq!(office["base_url"], "https://search.example.org");
        assert_eq!(office["allow_private_upstream"], true);
        assert!(office.get("engines").is_none());
        assert_eq!(office["has_api_key"], true);
        assert_eq!(backends.len(), 2);
        assert_eq!(result["max_results"], 100);
        assert_eq!(result["pii_scrub_phone"], true);
        assert_eq!(result["supports_patch_v1"], true);
        assert!(!result.to_string().contains("stored-key"));
    }

    #[tokio::test]
    async fn patch_preserves_verification_on_noop_or_default_change() {
        let _home = crate::utils::paths::IsolatedAlephHome::new();
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("search.vault"),
        ));
        vault.generate_token().unwrap();
        vault
            .store_secret(&vault_key("brave"), "fixture-key")
            .unwrap();
        let mut base = Config::default();
        base.search
            .get_or_insert_with(Default::default)
            .backends
            .insert(
                "brave".into(),
                crate::config::types::SearchBackendConfig {
                    provider_type: "brave".into(),
                    api_key: None,
                    base_url: None,
                    engine_id: None,
                    engines: None,
                    min_request_interval_ms: None,
                    verified: true,
                    allow_private_upstream: false,
                },
            );
        let config = Arc::new(RwLock::new(base));
        let bus = Arc::new(GatewayEventBus::new());
        let update = |patch| {
            handle_update(
                JsonRpcRequest::with_id(
                    "search_config.update",
                    Some(serde_json::json!({"patch": patch})),
                    serde_json::json!(1),
                ),
                config.clone(),
                bus.clone(),
                vault.clone(),
            )
        };
        let rejected = update(serde_json::json!({"enabled": true})).await;
        assert_eq!(
            rejected.error.unwrap().code,
            aleph_protocol::jsonrpc::INVALID_PARAMS
        );
        assert!(!config.read().await.search.as_ref().unwrap().enabled);
        let response = update(serde_json::json!({
            "default_provider": "brave", "enabled": true, "backends": [{"name": "brave", "base_url": null}]
        })).await;
        assert!(response.is_success(), "{response:?}");
        let cfg = config.read().await;
        let search = cfg.search.as_ref().unwrap();
        assert!(search.enabled);
        assert_eq!(search.default_provider, "brave");
        assert!(search.backends["brave"].verified);
    }

    // The SearXNG `engines` pin must survive the RPC boundary in both
    // directions (panel update -> gateway, gateway get -> panel).
    #[test]
    fn search_backend_dto_round_trips_engines() {
        let dto = SearchBackendDto {
            name: "searxng".to_string(),
            provider_type: None,
            api_key: None,
            base_url: Some("http://searxng:8080".to_string()),
            engine_id: None,
            engines: Some("bing".to_string()),
            has_api_key: false,
            verified: false,
            allow_private_upstream: true,
        };
        let json = serde_json::to_value(&dto).unwrap();
        assert_eq!(json["engines"], "bing");
        let back: SearchBackendDto = serde_json::from_value(json).unwrap();
        assert_eq!(back.engines.as_deref(), Some("bing"));
        assert!(
            back.allow_private_upstream,
            "the opt-in must survive the wire, or the Panel cannot set it"
        );
    }

    #[tokio::test]
    async fn search_save_preserves_newer_custom_privacy_rules() {
        let home = tempfile::tempdir().unwrap();
        let _home_guard = crate::utils::paths::AlephHomeEnvGuard::acquire_and_set(home.path());
        let path = Config::effective_path();
        let mut original = Config::default();
        original.privacy.email = crate::config::types::PiiAction::Block;
        original.privacy.phone = crate::config::types::PiiAction::Warn;
        original.save().unwrap();
        let stale = Arc::new(RwLock::new(original));

        // Simulate a Security save after this process loaded its Search state.
        let mut document: toml::Value =
            toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        document["privacy"] = toml::from_str(
            r#"
                email = "warn"
                phone = "off"
                ip_address = "warn"
                external_marker = "keep"

                [[custom_rules]]
                name = "local-reference"
                pattern = "REF-[0-9]+"
                severity = "medium"
                action = "block"
            "#,
        )
        .unwrap();
        std::fs::write(&path, toml::to_string(&document).unwrap()).unwrap();

        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            home.path().join("test_search.vault"),
        ));
        let readback = handle_get(
            JsonRpcRequest::new("search_config.get", None, None),
            stale.clone(),
            vault.clone(),
        )
        .await;
        assert!(readback.is_success(), "{readback:?}");
        assert_eq!(readback.result.unwrap()["pii_scrub_phone"], false);

        let mut params = update_dto_params(serde_json::json!([]));
        params["pii_enabled"] = true.into();
        params["pii_scrub_email"] = true.into();
        params["pii_scrub_phone"] = true.into();
        let response = handle_update(
            JsonRpcRequest::new("search_config.update", Some(params), None),
            stale.clone(),
            Arc::new(GatewayEventBus::new()),
            vault,
        )
        .await;
        assert!(response.is_success(), "{response:?}");

        let saved: toml::Value = toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let privacy = &saved["privacy"];
        assert_eq!(
            privacy.get("external_marker").and_then(toml::Value::as_str),
            Some("keep")
        );
        assert_eq!(
            privacy["custom_rules"][0]["name"].as_str(),
            Some("local-reference")
        );
        assert_eq!(privacy["ip_address"].as_str(), Some("warn"));
        assert_eq!(privacy["email"].as_str(), Some("warn"));
        assert_eq!(privacy["phone"].as_str(), Some("block"));
        let config = stale.read().await;
        assert_eq!(config.privacy.custom_rules[0].name, "local-reference");
        assert_eq!(config.privacy.email, crate::config::types::PiiAction::Warn);
    }

    // Regression (2026-07-02 incident): saving a searxng backend with the
    // base_url cleared must be rejected, not persisted. The config loader
    // hard-fails on a searxng backend without base_url (validate.rs), so
    // accepting the write bricks every subsequent config load.
    #[tokio::test]
    async fn handle_update_rejects_searxng_without_base_url_and_preserves_entry() {
        // Hold the crate-wide ALEPH_HOME guard for the whole test (replaces the
        // former `aleph_home_env` serial group, which raced the mutex-guarded
        // tests). Single source of ALEPH_HOME mutual exclusion across the crate.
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
            search: Some(crate::config::types::SearchConfigInternal {
                enabled: true,
                default_provider: "tavily".to_string(),
                fallback_providers: None,
                max_results: 5,
                timeout_seconds: 10,
                backends: std::collections::HashMap::from([
                    (
                        "searxng".to_string(),
                        crate::config::types::SearchBackendConfig {
                            provider_type: "searxng".to_string(),
                            api_key: None,
                            base_url: Some("http://10.0.0.1:8008".to_string()),
                            engine_id: None,
                            engines: Some("bing".to_string()),
                            min_request_interval_ms: Some(2000),
                            verified: true,
                            allow_private_upstream: false,
                        },
                    ),
                    (
                        "tavily".to_string(),
                        crate::config::types::SearchBackendConfig {
                            provider_type: "tavily".to_string(),
                            api_key: None,
                            base_url: Some("https://api.tavily.com".to_string()),
                            engine_id: None,
                            engines: None,
                            min_request_interval_ms: None,
                            verified: true,
                            allow_private_upstream: false,
                        },
                    ),
                ]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let config = Arc::new(RwLock::new(base));
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            dir.path().join("test.vault").to_string_lossy().to_string(),
        ));
        let _ = vault.generate_token();

        // The incident payload: the Panel echoes searxng with its fields
        // cleared (user emptied the form, or a stale card upserts blindly).
        let params = update_dto_params(serde_json::json!([
            { "name": "tavily", "base_url": "https://api.tavily.com" },
            { "name": "searxng" }
        ]));
        let request =
            JsonRpcRequest::with_id("search_config.update", Some(params), serde_json::json!(1));
        let response = handle_update(request, config.clone(), event_bus, vault).await;
        assert!(
            !response.is_success(),
            "clearing searxng base_url must be rejected: {response:?}"
        );
        let msg = &response.error.as_ref().unwrap().message;
        assert!(
            msg.contains("base_url"),
            "error names the missing field: {msg}"
        );

        // The in-memory entry is untouched — nothing was clobbered before the
        // rejection, so a follow-up get still shows the working config.
        {
            let cfg = config.read().await;
            let search = cfg.search.as_ref().unwrap();
            let sx = &search.backends["searxng"];
            assert_eq!(sx.base_url.as_deref(), Some("http://10.0.0.1:8008"));
            assert_eq!(sx.engines.as_deref(), Some("bing"));
            assert!(sx.verified);
        }

        match prev {
            // SAFETY: restoring previously-read env var while the ALEPH_HOME guard is held.
            Some(v) => unsafe { std::env::set_var("ALEPH_HOME", v) },
            // SAFETY: removing the env var we set above while the ALEPH_HOME guard is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }

    // Sibling structural prerequisite: a google backend without engine_id is
    // equally unloadable — reject its creation instead of persisting it.
    #[tokio::test]
    async fn handle_update_rejects_google_without_engine_id() {
        // Same crate-wide ALEPH_HOME guard as the sibling test above.
        let _home_guard = crate::utils::paths::ALEPH_HOME_TEST_GUARD
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        let prev = std::env::var("ALEPH_HOME").ok();
        // SAFETY: see above: scoped ALEPH_HOME override under guard, restored below.
        unsafe {
            std::env::set_var("ALEPH_HOME", dir.path());
        }

        let config = Arc::new(RwLock::new(Config::default()));
        let event_bus = Arc::new(GatewayEventBus::new());
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        let vault = Arc::new(SharedTokenManager::new(
            store,
            dir.path().join("test.vault").to_string_lossy().to_string(),
        ));
        let _ = vault.generate_token();

        let params = update_dto_params(serde_json::json!([
            { "name": "google", "base_url": "https://www.googleapis.com/customsearch/v1" }
        ]));
        let request =
            JsonRpcRequest::with_id("search_config.update", Some(params), serde_json::json!(1));
        let response = handle_update(request, config.clone(), event_bus, vault).await;
        assert!(
            !response.is_success(),
            "google without engine_id must be rejected: {response:?}"
        );
        let msg = &response.error.as_ref().unwrap().message;
        assert!(
            msg.contains("engine_id"),
            "error names the missing field: {msg}"
        );

        // Rejection happened before any mutation — no search section was
        // created as a side effect.
        assert!(config.read().await.search.is_none());

        match prev {
            // SAFETY: restoring previously-read env var while the ALEPH_HOME guard is held.
            Some(v) => unsafe { std::env::set_var("ALEPH_HOME", v) },
            // SAFETY: removing the env var we set above while the ALEPH_HOME guard is held.
            None => unsafe { std::env::remove_var("ALEPH_HOME") },
        }
    }
}
