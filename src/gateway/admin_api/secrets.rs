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
    let shared_token = state.shared_token.clone();
    let value = body.value.clone();
    let key_clone = key.clone();
    tokio::task::spawn_blocking(move || shared_token.store_secret(&key_clone, &value))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    crate::gateway::handlers::secrets::reconcile_secret(&state.shared_token, &key)
        .await
        .map_err(|message| (StatusCode::INTERNAL_SERVER_ERROR, message.into()))?;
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
    let shared_token = state.shared_token.clone();
    let delete_key = key.clone();
    let removed = tokio::task::spawn_blocking(move || shared_token.delete_secret(&delete_key))
        .await
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?
        .map_err(|e| (StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
    if removed {
        crate::gateway::handlers::secrets::reconcile_secret(&state.shared_token, &key)
            .await
            .map_err(|message| (StatusCode::INTERNAL_SERVER_ERROR, message.into()))?;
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

    fn test_app() -> (Router, TempDir, String) {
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
        let app = crate::gateway::admin_api::router(state);
        (app, dir, token)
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
