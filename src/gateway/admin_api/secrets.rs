//! `/v1/admin/secrets/*` — vault CRUD via IPC.
//!
//! Backed by `SharedTokenManager` (the production vault). All writes
//! go through `store_secret`/`delete_secret`, which in turn hit
//! `VaultIo` (Spec C Task 8) for atomic temp+rename.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::gateway::admin_api::AdminApiState;
use crate::secrets::validate_secret_name;

pub fn router() -> Router<AdminApiState> {
    Router::new()
        .route("/", post(create_or_update_secret).get(list_secrets))
        .route("/{key}", get(get_secret).delete(delete_secret))
}

#[derive(Debug, Deserialize)]
pub struct CreateOrUpdateSecretRequest {
    pub key: String,
    pub value: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct SecretSummary {
    pub key: String,
}

async fn create_or_update_secret(
    State(state): State<AdminApiState>,
    Json(body): Json<CreateOrUpdateSecretRequest>,
) -> Result<Json<SecretSummary>, (StatusCode, String)> {
    let key = validate_secret_name(&body.key).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    crate::gateway::handlers::secrets::change_secret(&state.shared_token, &key, Some(body.value))
        .await
        .map_err(|message| (StatusCode::INTERNAL_SERVER_ERROR, message))?;
    Ok(Json(SecretSummary { key }))
}

async fn list_secrets(
    State(state): State<AdminApiState>,
) -> Result<Json<Vec<SecretSummary>>, (StatusCode, String)> {
    let names = state
        .shared_token
        .list_secret_names()
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    Ok(Json(
        names
            .into_iter()
            .map(|k| SecretSummary { key: k })
            .collect(),
    ))
}

async fn get_secret(
    State(state): State<AdminApiState>,
    Path(key): Path<String>,
) -> Result<Json<serde_json::Value>, (StatusCode, String)> {
    let key = validate_secret_name(&key).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    match state.shared_token.get_secret(&key) {
        Ok(Some(secret)) => Ok(Json(serde_json::json!({
            "key": key,
            "value": secret.expose(),
        }))),
        Ok(None) => Err((StatusCode::NOT_FOUND, format!("no secret: {key}"))),
        Err(e) => Err((StatusCode::INTERNAL_SERVER_ERROR, e.to_string())),
    }
}

async fn delete_secret(
    State(state): State<AdminApiState>,
    Path(key): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    let key = validate_secret_name(&key).map_err(|e| (StatusCode::BAD_REQUEST, e))?;
    let removed = crate::gateway::handlers::secrets::change_secret(&state.shared_token, &key, None)
        .await
        .map_err(|message| (StatusCode::INTERNAL_SERVER_ERROR, message))?;
    if removed {
        Ok(StatusCode::NO_CONTENT)
    } else {
        Err((StatusCode::NOT_FOUND, format!("no secret: {key}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sync_primitives::Arc;
    use axum::body::{to_bytes, Body};
    use axum::http::Request;
    use tempfile::TempDir;
    use tower::ServiceExt;

    fn test_state() -> (AdminApiState, TempDir, String) {
        use crate::config::agent_manager::AgentManager;
        use crate::gateway::security::store::SecurityStore;
        use crate::gateway::security::SharedTokenManager;

        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(SecurityStore::in_memory().expect("in-memory store"));
        let mgr = Arc::new(SharedTokenManager::new(store, dir.path().join("vault")));
        // Vault encryption requires a token; generate one before any store_secret.
        let token = mgr.generate_token().expect("seed token");

        let cfg = dir.path().join("config.toml");
        std::fs::write(&cfg, "[agents]\n").unwrap();
        let agent_manager = Arc::new(AgentManager::new(
            cfg,
            dir.path().join("workspaces"),
            dir.path().join("agents"),
            dir.path().join("trash"),
        ));

        let state = AdminApiState {
            authorization: crate::gateway::security::GatewayAuthorization::for_shared_token(
                mgr.clone(),
            ),
            shared_token: mgr,
            agent_manager,
            session_store: crate::gateway::admin_api::test_session_store(dir.path()),
            memory_runtime: None,
        };
        (state, dir, token)
    }

    fn test_app() -> (Router, TempDir, String) {
        let (state, dir, token) = test_state();
        (crate::gateway::admin_api::router(state), dir, token)
    }

    fn rpc_context(
        vault: &Arc<crate::gateway::security::SharedTokenManager>,
    ) -> Arc<crate::gateway::handlers::auth::AuthContext> {
        Arc::new(crate::gateway::handlers::auth::AuthContext {
            shared_token_mgr: vault.clone(),
            security_store: Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap()),
            node_registry: Arc::new(crate::cluster::NodeRegistry::new()),
            event_bus: None,
        })
    }

    async fn change_via(
        app: &Router,
        token: &str,
        ctx: &Arc<crate::gateway::handlers::auth::AuthContext>,
        http: bool,
        key: &str,
        value: Option<&str>,
    ) {
        use crate::gateway::handlers::secrets;
        use crate::gateway::protocol::JsonRpcRequest;
        let params = serde_json::json!({"key": key, "value": value});
        if http {
            let request = Request::builder()
                .method(if value.is_some() { "POST" } else { "DELETE" })
                .uri(if value.is_some() {
                    "/secrets".to_owned()
                } else {
                    format!("/secrets/{key}")
                })
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"))
                .body(Body::from(params.to_string()))
                .unwrap();
            assert!(app
                .clone()
                .oneshot(request)
                .await
                .unwrap()
                .status()
                .is_success());
        } else {
            let method = if value.is_some() {
                "secrets.set"
            } else {
                "secrets.delete"
            };
            let request = JsonRpcRequest::with_id(method, Some(params), serde_json::json!(1));
            let response = if value.is_some() {
                secrets::handle_secrets_set(request, ctx.clone()).await
            } else {
                secrets::handle_secrets_delete(request, ctx.clone()).await
            };
            assert!(response.error.is_none());
        }
    }

    #[tokio::test]
    async fn llm_vault_changes_fence_cached_clients_on_both_transports() {
        use crate::capability::{ownership::OwnershipTree, zahir_facade::ZahirFacade};
        use crate::gateway::handlers::fetch_config::FetchContext;
        use crate::providers::{adapter::RequestPayload, create_provider, DefaultProviderHandle};
        use crate::thinker::MultiProviderRegistry;
        let (state, _dir, token) = test_state();
        let vault = state.shared_token.clone();
        let ctx = rpc_context(&vault);
        let app = crate::gateway::admin_api::router(state);
        let mut cfg = crate::Config::default();
        let mut provider = crate::ProviderConfig::test_config("gpt-4o");
        provider.protocol = Some("openai".into());
        provider.base_url = Some("http://127.0.0.1:1/v1".into());
        provider.api_key = Some("initial".into());
        vault.store_secret("ai:fixture", "initial").unwrap();
        let registry = Arc::new(MultiProviderRegistry::new(
            "fixture".into(),
            create_provider("fixture", provider.clone()).unwrap(),
        ));
        registry.register("other".into(), crate::providers::create_mock_provider());
        let other = registry.provider_binding("other").unwrap().revision;
        cfg.general.default_provider = Some("fixture".into());
        cfg.providers.insert("fixture".into(), provider);
        let facade = ZahirFacade::new(Default::default(), Arc::new(OwnershipTree::new()));
        let fetch = FetchContext::mount(&mut cfg, vault.clone(), facade).unwrap();
        let config = Arc::new(tokio::sync::RwLock::new(cfg));
        fetch
            .bind_config_with_llm(&config, Some(&registry))
            .unwrap();
        for (http, value) in [
            (true, Some("rotated")),
            (false, Some("rotated-again")),
            (false, None),
            (true, Some("restored")),
            (true, None),
        ] {
            let old = registry.provider_binding("fixture");
            change_via(&app, &token, &ctx, http, "ai:fixture", value).await;
            if let Some(old) = old {
                assert!(matches!(
                    old.provider.process(RequestPayload::new(&[])).await,
                    Err(crate::error::AlephError::PermissionDenied { .. })
                ));
            }
            let mut input = config.read().await.providers["fixture"].clone();
            assert!(input.api_key.is_none());
            assert_eq!(registry.provider_binding("other").unwrap().revision, other);
            assert_eq!(
                registry.provider_binding("fixture").is_some(),
                value.is_some()
            );
            if let Some(value) = value {
                input.api_key = Some(value.into());
                let expected = create_provider("fixture", input).unwrap();
                assert!(registry.bind_transport("fixture", expected).is_some());
                let current = registry.provider_binding("fixture").unwrap();
                assert!(Arc::ptr_eq(&registry.current(), &current.provider));
                change_via(&app, &token, &ctx, !http, "ai:fixture", Some(value)).await;
                assert_eq!(
                    registry.provider_binding("fixture").unwrap().revision,
                    current.revision
                );
            }
        }
        drop(config);
        let result = crate::gateway::handlers::secrets::change_secret(
            &vault,
            "ai:fixture",
            Some("late".into()),
        )
        .await;
        assert!(result.is_err());
        assert!(vault.get_secret("ai:fixture").unwrap().is_none());
        assert!(registry.provider_binding("fixture").is_none());
    }

    #[tokio::test]
    async fn generation_vault_rotation_and_deletion_fence_cached_aliases_on_both_transports() {
        use crate::config::types::generation::GenerationProviderConfig;
        use crate::gateway::handlers::secret_migration;
        use crate::generation::{GenerationError, GenerationProviderRegistry};
        let (state, _dir, token) = test_state();
        let vault = state.shared_token.clone();
        let app = crate::gateway::admin_api::router(state);
        let ctx = rpc_context(&vault);
        let mut cfg = crate::Config::default();
        cfg.generation
            .image_providers
            .insert("fixture".into(), GenerationProviderConfig::new("openai"));
        cfg.voice_local.local.enabled = true;
        cfg.voice_local.local.api_key = Some("local-endpoint-key".into());
        crate::config::types::voice_local::normalize_voice_local(&mut cfg);
        vault.store_secret("gen:fixture", "initial").unwrap();
        assert_eq!(
            secret_migration::migrate_all_secrets_to_vault(&mut cfg, &vault),
            0
        );
        assert!(cfg.generation.image_providers["fixture"].api_key.is_none());
        assert_eq!(
            cfg.generation.speech_providers["local"].api_key.as_deref(),
            Some("local-endpoint-key")
        );
        assert!(vault.get_secret("gen:local").unwrap().is_none());
        let config = Arc::new(tokio::sync::RwLock::new(cfg));
        let facade = crate::capability::zahir_facade::ZahirFacade::new(
            Default::default(),
            Arc::new(crate::capability::ownership::OwnershipTree::new()),
        );
        let registry = GenerationProviderRegistry::mount(
            &config,
            &config.read().await.generation,
            &vault,
            facade,
        )
        .unwrap();
        let alias = || registry.read().unwrap().get("openai-image");
        assert!(alias().is_some());
        let local = registry.read().unwrap().get("local").unwrap();
        for (http, value) in [
            (true, Some("rotated")),
            (false, Some("rotated-again")),
            (false, None),
            (false, Some("restored")),
            (true, None),
        ] {
            let old = alias();
            change_via(&app, &token, &ctx, http, "gen:fixture", value).await;
            if let Some(old) = old {
                assert!(matches!(
                    old.cancel("stale").await,
                    Err(GenerationError::ProviderError {
                        status_code: Some(403),
                        ..
                    })
                ));
            }
            assert_eq!(alias().is_some(), value.is_some());
            assert!(Arc::ptr_eq(
                &local,
                &registry.read().unwrap().get("local").unwrap()
            ));
            assert!(config.read().await.generation.image_providers["fixture"]
                .api_key
                .is_none());
        }
    }

    #[tokio::test]
    async fn round_trip_create_get_list_delete() {
        let (app, _dir, token) = test_app();
        let body = serde_json::to_vec(&serde_json::json!({
            "key": "OPENAI_API_KEY",
            "value": "sk-test"
        }))
        .unwrap();

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/secrets")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/secrets/OPENAI_API_KEY")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 65536).await.unwrap();
        let payload: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(payload["key"], "OPENAI_API_KEY");
        assert_eq!(payload["value"], "sk-test");

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/secrets")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let bytes = to_bytes(resp.into_body(), 65536).await.unwrap();
        let names: Vec<SecretSummary> = serde_json::from_slice(&bytes).unwrap();
        assert!(names.iter().any(|s| s.key == "OPENAI_API_KEY"));

        let resp = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/secrets/OPENAI_API_KEY")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NO_CONTENT);

        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/secrets/OPENAI_API_KEY")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn deleting_a_missing_secret_returns_404() {
        let (app, _dir, token) = test_app();
        let response = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/secrets/NOT_THERE")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn missing_secret_returns_404() {
        let (app, _dir, _token) = test_app();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/secrets/NOT_THERE")
                    .header("authorization", format!("Bearer {_token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn admin_secrets_post_requires_bearer() {
        let (app, _dir, _token) = test_app();
        let body = serde_json::to_vec(&serde_json::json!({
            "key": "OPENAI_API_KEY",
            "value": "sk-test"
        }))
        .unwrap();

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/secrets")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    }

    #[tokio::test]
    async fn admin_secrets_post_rejects_invalid_name() {
        let (app, _dir, token) = test_app();
        let body = serde_json::to_vec(&serde_json::json!({
            "key": "bad name",
            "value": "sk-test"
        }))
        .unwrap();

        let resp = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/secrets")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn admin_secrets_get_path_rejects_invalid_name() {
        let (app, _dir, token) = test_app();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/secrets/bad%20name")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn admin_secrets_delete_path_rejects_invalid_name() {
        let (app, _dir, token) = test_app();
        let resp = app
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri("/secrets/bad%20name")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::BAD_REQUEST);
    }
}
