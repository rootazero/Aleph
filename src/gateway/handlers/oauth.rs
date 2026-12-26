//! OAuth RPC Handlers
//!
//! Handles browser-based OAuth login/logout/status for providers that
//! require OAuth authentication (currently Codex/ChatGPT subscription).
//!
//! Provider credentials are kept in the vault, not the shared configuration.

use crate::providers::model_catalog::discovery_authority;
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::future::Future;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::RwLock;
use tracing::{debug, error, info, warn};

use crate::config::{Config, ProviderConfig};
use crate::gateway::security::SharedTokenManager;
use crate::providers::codex::auth::CodexAuth;
use crate::providers::presets::get_preset;
use crate::sync_primitives::Arc;

use super::super::protocol::{JsonRpcRequest, JsonRpcResponse, INTERNAL_ERROR, INVALID_PARAMS};
use super::parse_params;

// ─── Types ───────────────────────────────────────────────────────────────────

/// In-memory OAuth token cache with expiry metadata.
///
/// The access token and the refresh metadata are persisted in the vault.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OAuthTokenCache {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at_unix: u64,
    pub session_id: String,
}

impl OAuthTokenCache {
    /// Build from a completed `CodexAuth`.
    #[must_use]
    pub fn from_auth(auth: &CodexAuth) -> Self {
        let expires_at_unix = auth
            .expires_at
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs();
        Self {
            access_token: auth.access_token.clone(),
            refresh_token: auth.refresh_token.clone(),
            expires_at_unix,
            session_id: auth.session_id.clone(),
        }
    }

    /// Reconstruct a `CodexAuth` from this cache.
    #[must_use]
    pub fn to_auth(&self) -> CodexAuth {
        CodexAuth {
            access_token: self.access_token.clone(),
            refresh_token: self.refresh_token.clone(),
            expires_at: UNIX_EPOCH + Duration::from_secs(self.expires_at_unix),
            session_id: self.session_id.clone(),
        }
    }

    /// Whether the cached token has expired.
    #[must_use]
    pub fn is_expired(&self) -> bool {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs();
        now >= self.expires_at_unix
    }

    /// Seconds remaining until expiry, or None if already expired.
    #[must_use]
    pub fn expires_in_seconds(&self) -> Option<u64> {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs();
        self.expires_at_unix.checked_sub(now)
    }
}

/// In-memory shared OAuth state (expiry + refresh token metadata).
pub type SharedOAuthState = Arc<RwLock<Option<OAuthTokenCache>>>;

// ─── RPC Param types ─────────────────────────────────────────────────────────

#[derive(Debug, Deserialize)]
struct OAuthParams {
    provider: String,
}

/// Supported OAuth provider aliases.
///
/// Also read by `providers.catalog` to stamp each row's `auth_kind`, so a
/// client never has to keep its own list of which providers log in versus paste
/// a key. The Panel kept one, and it drifted.
pub(crate) fn is_supported_oauth_provider(name: &str) -> bool {
    matches!(name.to_lowercase().as_str(), "codex" | "chatgpt")
}

/// Canonical provider name used in config.providers.
fn canonical_provider_name(name: &str) -> &'static str {
    match name.to_lowercase().as_str() {
        "codex" | "chatgpt" => "chatgpt",
        _ => "chatgpt",
    }
}

// ─── Helpers ─────────────────────────────────────────────────────────────────

/// Build a `ProviderConfig` from preset defaults (used when the provider
/// entry doesn't exist yet in config).
pub(super) fn new_provider_from_preset(provider_name: &str) -> ProviderConfig {
    let preset = get_preset(provider_name);
    ProviderConfig {
        protocol: preset.map(|p| p.protocol.to_string()),
        api_key: None,
        models: vec![preset.map_or_else(
            || "gpt-5.3-codex".to_string(),
            |p| p.default_model.to_string(),
        )],
        base_url: preset.map(|p| p.base_url.to_string()),
        color: preset.map_or_else(|| "#808080".to_string(), |p| p.color.to_string()),
        timeout_seconds: 300,
        enabled: true,
        max_tokens: None,
        context_window: None,
        temperature: None,
        top_p: None,
        top_k: None,
        frequency_penalty: None,
        presence_penalty: None,
        stop_sequences: None,
        thinking_level: None,
        media_resolution: None,
        repeat_penalty: None,
        system_prompt_mode: None,
        model_behavior: None,
        verified: false,
        service_tier: None,
        stream_idle_timeout_secs: None,
        cache_retention: None,
        response_format: None,
        parallel_tool_calls: None,
        seed: None,
        logprobs: None,
        top_logprobs: None,
        metadata_user_id: None,
        effort: None,
        server_context_editing: Default::default(),
        model_defs: vec![],
    }
}

/// Vault key for the full OAuth token blob (access + refresh + expiry).
///
/// The legacy `ai:<provider>` key keeps holding *only* the access token so
/// providers (which read `api_key`) work unchanged. This blob key stores the
/// complete [`OAuthTokenCache`] so a daemon restart can recover the
/// `refresh_token` and real expiry — without it, `restore_from_vault` loses the
/// refresh token and every later refresh fails with "No refresh token
/// available. Please re-login."
fn oauth_blob_key(provider_name: &str) -> String {
    format!("ai:{provider_name}:oauth")
}

/// Persist the full OAuth cache (refresh token + real expiry) as a vault blob.
/// Best-effort: a failure only degrades restart recovery, not the live session.
fn persist_oauth_blob(
    vault: &Arc<SharedTokenManager>,
    provider_name: &str,
    cache: &OAuthTokenCache,
) {
    match serde_json::to_string(cache) {
        Ok(json) => {
            if let Err(e) = vault.store_secret(&oauth_blob_key(provider_name), &json) {
                warn!(error = %e, "Failed to store OAuth token blob in vault");
            }
        }
        Err(e) => warn!(error = %e, "Failed to serialize OAuth token blob"),
    }
}

/// Update config and store OAuth token in vault.
/// Token is stored in vault under "ai:<`provider_name`>" (same key format as other providers).
async fn update_config_api_key(
    config: &Arc<RwLock<Config>>,
    vault: &Arc<SharedTokenManager>,
    provider_name: &str,
    token: Option<&str>,
    registry: Option<&crate::MultiProviderRegistry>,
) -> Result<(), &'static str> {
    let mut cfg = config.write().await;
    let vault_key = format!("ai:{provider_name}");
    if let Some(token) = token {
        // Login supplies a credential. Only the verified wizard may publish a provider.
        if Config::first_ai_required() {
            return vault
                .store_secret(&vault_key, token)
                .map_err(|_| "Failed to store OAuth token");
        }
        let mut provider = cfg
            .providers
            .get(provider_name)
            .cloned()
            .unwrap_or_else(|| new_provider_from_preset(provider_name));
        provider.enabled = true;
        provider.verified = true;
        provider.api_key = Some(token.into());
        let prepared = registry
            .map(|_| crate::providers::create_provider(provider_name, provider.clone()))
            .transpose()
            .map_err(|_| "Failed to prepare OAuth provider")?;
        vault
            .store_secret(&vault_key, token)
            .map_err(|_| "Failed to store OAuth token")?;
        provider.api_key = None;
        cfg.providers.insert(provider_name.into(), provider);
        if let (Some(registry), Some(transport)) = (registry, prepared) {
            if registry
                .install_committed(provider_name, transport, false)
                .is_err()
            {
                return Err("Failed to publish OAuth provider");
            }
        }
    } else {
        if let Some(registry) = registry {
            registry.withdraw(provider_name);
        }
        let access = vault.delete_secret(&vault_key);
        let refresh = vault.delete_secret(&oauth_blob_key(provider_name));
        if let Some(provider) = cfg.providers.get_mut(provider_name) {
            provider.api_key = None;
        }
        if access.is_err() || refresh.is_err() {
            return Err("Failed to clear OAuth credentials");
        }
    }

    discovery_authority::mutation_fence().provider_changed(provider_name);
    // Only the verified first-AI transaction can create the desktop configuration.
    if Config::first_ai_required() {
        return Ok(());
    }
    cfg.save_incremental(&["providers"])
        .map_err(|_| "Failed to persist OAuth provider")?;
    Ok(())
}

/// Attempt to refresh an expired token. Returns true on success.
///
/// `pub(crate)` so the runtime self-heal path (`codex_token_refresher`) can
/// reuse the exact persistence logic the Panel status-poll uses, instead of
/// duplicating refresh + vault writes.
pub(crate) async fn try_refresh(
    oauth_state: &SharedOAuthState,
    config: &Arc<RwLock<Config>>,
    vault: &Arc<SharedTokenManager>,
    provider_name: &str,
    live: &crate::gateway::codex_token_refresher::CodexTokenRefresher,
    due_within: Option<u64>,
) -> bool {
    refresh_with(
        oauth_state,
        config,
        vault,
        provider_name,
        live,
        due_within,
        |cache| async move {
            let mut auth = cache.to_auth();
            match auth.refresh().await {
                Ok(()) => Some(OAuthTokenCache::from_auth(&auth)),
                Err(error) => {
                    warn!(%error, "OAuth token refresh failed");
                    None
                }
            }
        },
    )
    .await
}

async fn refresh_with<Fut: Future<Output = Option<OAuthTokenCache>>>(
    oauth_state: &SharedOAuthState,
    config: &Arc<RwLock<Config>>,
    vault: &Arc<SharedTokenManager>,
    provider_name: &str,
    live: &crate::gateway::codex_token_refresher::CodexTokenRefresher,
    due_within: Option<u64>,
    fetch: impl FnOnce(OAuthTokenCache) -> Fut,
) -> bool {
    // There is one supported OAuth account: both public aliases map to ChatGPT.
    // Keep its rotating grant single-flight across status and background renewal.
    static REFRESH: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let Some(observed) = oauth_state.read().await.clone() else {
        return false;
    };
    let _refresh = REFRESH.lock().await;
    let key = format!("ai:{provider_name}");
    let blob_key = oauth_blob_key(provider_name);
    let (cache, previous_blob, epoch, revision) = {
        let state = oauth_state.read().await;
        let Some(cache) = state.as_ref() else {
            return false;
        };
        if cache != &observed {
            return cache.session_id == observed.session_id && !cache.is_expired();
        }
        if due_within.is_some_and(|seconds| {
            cache
                .expires_in_seconds()
                .is_some_and(|remaining| remaining > seconds)
        }) {
            return true;
        }
        let cfg = config.read().await;
        let Some(provider_config) = cfg
            .providers
            .get(provider_name)
            .filter(|p| vault_oauth_route(p))
        else {
            return false;
        };
        let Some((revision, _)) =
            live.prepare_refreshed_transport(provider_config.clone(), &cache.access_token)
        else {
            return false;
        };
        let Ok(Some((bearer, previous_blob, epoch))) =
            vault.oauth_refresh_snapshot(&cfg, provider_name, &key, &blob_key)
        else {
            return false;
        };
        if bearer.expose() != cache.access_token {
            return false;
        }
        if serde_json::from_str::<OAuthTokenCache>(previous_blob.expose())
            .ok()
            .as_ref()
            != Some(cache)
        {
            return false;
        }
        (cache.clone(), previous_blob, epoch, revision)
    };

    if let Some(new_cache) = fetch(cache.clone()).await {
        let mut state = oauth_state.write().await;
        if state.as_ref() != Some(&cache) {
            return false;
        }
        let cfg = config.read().await;
        let Some(provider_config) = cfg
            .providers
            .get(provider_name)
            .filter(|provider| vault_oauth_route(provider))
        else {
            return false;
        };
        let Ok(blob) = serde_json::to_string(&new_cache) else {
            return false;
        };
        let was_available = crate::providers::session_model_handle::selectable_models()
            .is_some_and(|snapshot| snapshot.provider_is_available(provider_name));
        let Some(transport) =
            live.prepare_refreshed_transport(provider_config.clone(), &new_cache.access_token)
        else {
            return false;
        };
        if transport.0 != revision {
            return false;
        }
        let result = vault.refresh_secrets_if_current(
            provider_name,
            epoch,
            [
                (key.as_str(), cache.access_token.as_str()),
                (blob_key.as_str(), previous_blob.expose()),
            ],
            [
                (key.as_str(), new_cache.access_token.as_str()),
                (blob_key.as_str(), blob.as_str()),
            ],
            || {
                let installed = live.install_refreshed_transport(transport);
                if installed && was_available {
                    crate::providers::session_model_handle::restore_refreshed_credential(
                        provider_name,
                    );
                }
                installed
            },
        );
        match result {
            Ok(Some(installed)) => {
                *state = Some(new_cache);
                if !installed {
                    warn!("OAuth credential saved but provider installation failed");
                    return false;
                }
                info!("OAuth token refreshed successfully");
                true
            }
            Ok(None) => false,
            Err(e) => {
                warn!(error = %e, "Failed to persist refreshed OAuth token");
                false
            }
        }
    } else {
        false
    }
}

fn vault_oauth_route(provider: &ProviderConfig) -> bool {
    provider.enabled && provider.api_key.as_ref().is_none_or(String::is_empty)
}

/// Restore OAuth state from vault at startup.
///
/// If vault has an access token for "ai:chatgpt", we know the user
/// previously logged in via OAuth. We build an `OAuthTokenCache` with
/// a conservative 1-hour expiry window so that `oauthStatus` will
/// trigger a refresh if the token is actually stale.
pub fn restore_from_vault(config: &Config, vault: &SharedTokenManager) -> Option<OAuthTokenCache> {
    // Check that chatgpt provider exists and is verified
    let _provider = config.providers.get("chatgpt")?;

    // Prefer the full blob: it carries the real refresh_token + expiry, so the
    // runtime/background refresh can actually renew the token after a restart.
    if let Ok(Some(secret)) = vault.get_secret(&oauth_blob_key("chatgpt")) {
        if let Ok(cache) = serde_json::from_str::<OAuthTokenCache>(secret.expose()) {
            if !cache.access_token.is_empty() {
                debug!("Restored OAuth blob from vault (chatgpt provider)");
                return Some(cache);
            }
        }
    }

    // Legacy fallback: only the access token survived (logged in before the
    // blob existed). Refresh token is unrecoverable; assume a 1h window so
    // `oauthStatus` surfaces a re-login prompt once it lapses.
    let api_key = match vault.get_secret("ai:chatgpt") {
        Ok(Some(secret)) => secret.expose().to_string(),
        _ => return None,
    };

    if api_key.is_empty() {
        return None;
    }

    let cache = OAuthTokenCache {
        access_token: api_key,
        refresh_token: None,
        expires_at_unix: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or(Duration::ZERO)
            .as_secs()
            + 3600,
        session_id: String::new(),
    };

    debug!("Restored OAuth state from vault (chatgpt provider, legacy access-only)");
    Some(cache)
}

// ─── RPC Handlers ────────────────────────────────────────────────────────────

/// `providers.oauthLogin` — Start browser OAuth flow, store token.
pub async fn handle_oauth_login(
    request: JsonRpcRequest,
    oauth_state: SharedOAuthState,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    handle_oauth_login_live(request, oauth_state, config, vault, Arc::new(None)).await
}

pub async fn handle_oauth_login_live(
    request: JsonRpcRequest,
    oauth_state: SharedOAuthState,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
    registry: Arc<Option<Arc<crate::MultiProviderRegistry>>>,
) -> JsonRpcResponse {
    let params: OAuthParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if !is_supported_oauth_provider(&params.provider) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "Provider '{}' does not support OAuth login. Supported: codex, chatgpt",
                params.provider
            ),
        );
    }

    let provider_name = canonical_provider_name(&params.provider);

    info!(provider = provider_name, "Starting OAuth browser login");

    let auth = match CodexAuth::authorize_via_browser().await {
        Ok(auth) => auth,
        Err(e) => {
            error!(error = %e, "OAuth browser login failed");
            return JsonRpcResponse::error(
                request.id,
                INTERNAL_ERROR,
                format!("OAuth login failed: {e}"),
            );
        }
    };

    let cache = OAuthTokenCache::from_auth(&auth);
    let expires_in = cache.expires_in_seconds();

    // Serialize login persistence with refresh and logout.
    let mut state = oauth_state.write().await;
    if let Err(message) = update_config_api_key(
        &config,
        &vault,
        provider_name,
        Some(&cache.access_token),
        registry.as_deref(),
    )
    .await
    {
        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message);
    }
    persist_oauth_blob(&vault, provider_name, &cache);
    *state = Some(cache);
    drop(state);

    info!(provider = provider_name, "OAuth login successful");

    JsonRpcResponse::success(
        request.id,
        oauth_status_value(true, provider_name, expires_in, None),
    )
}

/// Build a `providers.oauth{Login,Status}` response from the shared contract
/// type.
///
/// Four call sites used to hand-write the same JSON object, which is four
/// chances for a key to drift from the one the Panel reads. Serialising the
/// contract type makes the key set the contract's rather than each site's.
fn oauth_status_value(
    connected: bool,
    provider: &str,
    expires_in_seconds: Option<u64>,
    error: Option<&str>,
) -> serde_json::Value {
    serde_json::to_value(crate::gateway::handlers::providers::OAuthStatus {
        connected,
        provider: Some(provider.to_string()),
        expires_in_seconds,
        error: error.map(str::to_string),
    })
    .unwrap_or_else(|_| json!({ "connected": connected }))
}

/// `providers.oauthLogout` — Clear stored OAuth token.
pub async fn handle_oauth_logout(
    request: JsonRpcRequest,
    oauth_state: SharedOAuthState,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    handle_oauth_logout_live(request, oauth_state, config, vault, Arc::new(None)).await
}

pub async fn handle_oauth_logout_live(
    request: JsonRpcRequest,
    oauth_state: SharedOAuthState,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
    registry: Arc<Option<Arc<crate::MultiProviderRegistry>>>,
) -> JsonRpcResponse {
    let params: OAuthParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if !is_supported_oauth_provider(&params.provider) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "Provider '{}' does not support OAuth. Supported: codex, chatgpt",
                params.provider
            ),
        );
    }

    let provider_name = canonical_provider_name(&params.provider);

    // Clear memory
    let mut state = oauth_state.write().await;
    *state = None;

    // Clear vault token + config before a concurrent login may publish.
    if let Err(message) =
        update_config_api_key(&config, &vault, provider_name, None, registry.as_deref()).await
    {
        return JsonRpcResponse::error(request.id, INTERNAL_ERROR, message);
    }
    drop(state);

    info!(provider = provider_name, "OAuth logout completed");

    JsonRpcResponse::success(request.id, json!({ "ok": true }))
}

/// `providers.oauthStatus` — Check OAuth connection status, auto-refresh if expired.
pub async fn handle_oauth_status(
    request: JsonRpcRequest,
    oauth_state: Arc<RwLock<Option<OAuthTokenCache>>>,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
) -> JsonRpcResponse {
    let params: OAuthParams = match parse_params(&request) {
        Ok(p) => p,
        Err(e) => return e,
    };

    if !is_supported_oauth_provider(&params.provider) {
        return JsonRpcResponse::error(
            request.id,
            INVALID_PARAMS,
            format!(
                "Provider '{}' does not support OAuth. Supported: codex, chatgpt",
                params.provider
            ),
        );
    }

    let provider_name = canonical_provider_name(&params.provider);

    let has_token = oauth_state.read().await.is_some();
    if !has_token {
        return JsonRpcResponse::success(
            request.id,
            oauth_status_value(false, provider_name, None, None),
        );
    }

    // Check expiry and try refresh if needed
    let is_expired = oauth_state
        .read()
        .await
        .as_ref()
        .is_none_or(|c| c.is_expired());

    if is_expired {
        debug!("OAuth token expired, attempting refresh");
        let live = crate::gateway::codex_token_refresher::global()
            .filter(|live| live.owns(&oauth_state, &config, &vault));
        let Some(live) = live else {
            return JsonRpcResponse::success(
                request.id,
                oauth_status_value(
                    false,
                    provider_name,
                    None,
                    Some("Token expired and no OAuth transport is mounted. Restart to mount the provider, or re-login."),
                ),
            );
        };
        let refreshed = live.refresh_if_due(0).await;
        if !refreshed
            && oauth_state
                .read()
                .await
                .as_ref()
                .is_none_or(OAuthTokenCache::is_expired)
        {
            return JsonRpcResponse::success(
                request.id,
                oauth_status_value(
                    false,
                    provider_name,
                    None,
                    Some("Token expired and refresh failed. Please re-login."),
                ),
            );
        }
    }

    let expires_in = oauth_state
        .read()
        .await
        .as_ref()
        .and_then(|c| c.expires_in_seconds());

    JsonRpcResponse::success(
        request.id,
        oauth_status_value(true, provider_name, expires_in, None),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn status_with_an_expired_cache_without_a_matching_mount_refuses_renewal() {
        use crate::gateway::security::store::SecurityStore;

        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        let cache = OAuthTokenCache {
            access_token: "expired-fixture".into(),
            refresh_token: None,
            expires_at_unix: 0,
            session_id: "fixture".into(),
        };
        let blob = serde_json::to_string(&cache).unwrap();
        vault
            .store_secret_batch([
                ("ai:chatgpt", cache.access_token.as_str()),
                ("ai:chatgpt:oauth", &blob),
            ])
            .unwrap();
        let state = Arc::new(RwLock::new(Some(cache.clone())));
        let mut config = Config::default();
        let mut provider = ProviderConfig::test_config("org/model");
        provider.api_key = None;
        config.providers.insert("chatgpt".into(), provider);
        let request = JsonRpcRequest::new(
            "providers.oauthStatus",
            Some(json!({"provider": "chatgpt"})),
            Some(json!(1)),
        );
        let response = handle_oauth_status(
            request,
            state.clone(),
            Arc::new(RwLock::new(config)),
            vault.clone(),
        )
        .await;
        let result = response.result.unwrap();
        assert_eq!(result["connected"], false);
        assert!(result["error"]
            .as_str()
            .unwrap()
            .contains("no OAuth transport is mounted"));
        assert_eq!(*state.read().await, Some(cache));
        assert_eq!(
            vault
                .get_secret("ai:chatgpt:oauth")
                .unwrap()
                .unwrap()
                .expose(),
            blob
        );
    }

    #[tokio::test]
    async fn renewed_vault_token_keeps_live_exact_binding_retryable_but_cannot_revive_logout() {
        // The chatgpt route epoch is shared even by otherwise independent vaults.
        if !crate::utils::test_process::in_fresh_test_process().await {
            return;
        }
        use crate::gateway::codex_token_refresher::{CodexRefreshRoute, CodexTokenRefresher};
        use crate::gateway::handlers::agent::build_run_request;
        use crate::gateway::security::store::SecurityStore;
        use crate::orchestrator::build_failover_chain;
        use crate::providers::session_model_handle::{
            with_test_selectable_models, SelectableModelsSnapshot,
        };
        use crate::providers::{adapter::RequestPayload, message::UnifiedMessage, AiProvider};
        use crate::thinker::MultiProviderRegistry;
        use std::collections::BTreeSet;
        use wiremock::matchers::{header, method, path};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        const PROVIDER: &str = "chatgpt";
        let key = "ai:chatgpt";
        let dir = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        ));
        vault.generate_token().unwrap();
        vault.store_secret(key, "old-fixture").unwrap();
        // Failover needs a known context window to admit even a text-only request.
        let mut provider = ProviderConfig::test_config("gpt-4o-mini");
        let server = MockServer::start().await;
        let endpoint = format!("{}/v1", server.uri());
        Mock::given(method("POST"))
            .and(path("/v1/chat/completions"))
            .and(header("authorization", "Bearer new-fixture"))
            .respond_with(ResponseTemplate::new(200).set_body_raw(
                concat!(
                    "data: {\"choices\":[{\"index\":0,\"delta\":{\"content\":\"ok\"},\"finish_reason\":\"stop\"}]}\n\n",
                    "data: [DONE]\n\n",
                ),
                "text/event-stream",
            ))
            .expect(1)
            .mount(&server).await;
        provider.protocol = Some("openai".into());
        provider.base_url = Some(endpoint.clone());
        provider.api_key = Some("old-fixture".into());
        let mut config = Config::default();
        config.providers.clear();
        config.providers.insert(PROVIDER.into(), provider.clone());
        config.fallback_provider = Some(crate::config::FallbackProviderToml {
            chain: vec![PROVIDER.into()],
            max_retries: Some(0),
            ..Default::default()
        });
        provider.base_url = Some("http://127.0.0.1:1/v1".into());
        config
            .providers
            .insert("fixture-primary".into(), provider.clone());
        let primary = crate::providers::create_provider("fixture-primary", provider).unwrap();
        let registry = Arc::new(MultiProviderRegistry::new(
            "fixture-primary".into(),
            primary,
        ));
        registry.register(
            PROVIDER.into(),
            crate::providers::create_provider(PROVIDER, config.providers[PROVIDER].clone())
                .unwrap(),
        );
        let chain = build_failover_chain(&config, "fixture-primary", registry.clone());
        let route = chain.agent_overrides[PROVIDER].clone();
        let exact_transport = || {
            route
                .as_failover_provider()
                .unwrap()
                .exact_transport(PROVIDER)
                .unwrap()
        };
        let original = exact_transport();
        config.providers.get_mut(PROVIDER).unwrap().api_key = None;
        // Publish both live routes and authorize only the fixture's fallback mount.
        let available = BTreeSet::from([PROVIDER.to_string(), "fixture-primary".to_string()]);
        let publish = |cfg: &Config| {
            SelectableModelsSnapshot::from_config(cfg, available.clone(), &available, |_| true)
                .with_mounted_routes(&chain.chain, |name| {
                    registry
                        .provider_binding(name)
                        .map(|binding| binding.provider.clone())
                })
        };
        let authorize_fallback = |cfg: &mut Config| {
            let mount = publish(cfg).mount(PROVIDER).unwrap().to_owned();
            cfg.fallback_provider.as_mut().unwrap().manual_grants =
                Some(vec![crate::config::types::ManualGrant {
                    provider: PROVIDER.into(),
                    model: None,
                    mount,
                }]);
            publish(cfg)
        };
        let snapshot = authorize_fallback(&mut config);
        let config = Arc::new(RwLock::new(config));
        let state = Arc::new(RwLock::new(Some(OAuthTokenCache {
            access_token: "old-fixture".into(),
            refresh_token: Some("refresh-fixture".into()),
            expires_at_unix: 0,
            session_id: "fixture".into(),
        })));
        let initial_blob = serde_json::to_string(state.read().await.as_ref().unwrap()).unwrap();
        vault
            .store_secret(&oauth_blob_key(PROVIDER), &initial_blob)
            .unwrap();
        let refresher = CodexTokenRefresher::new(
            state.clone(),
            config.clone(),
            vault.clone(),
            registry.clone(),
            Some(CodexRefreshRoute::new(route.clone(), chain.codex_mount)),
        );
        // A normal provider edit must also move the explicit chain to the
        // committed lease before either refresh caller attempts renewal.
        {
            let mut cfg = config.write().await;
            let current = cfg.providers.get_mut(PROVIDER).unwrap();
            current.timeout_seconds += 1;
            let mut input = current.clone();
            input.api_key = Some("old-fixture".into());
            let edited = crate::providers::create_provider(PROVIDER, input).unwrap();
            registry.install_committed(PROVIDER, edited, false).unwrap();
        }
        let edited = exact_transport();
        assert!(!Arc::ptr_eq(&original, &edited));
        assert!(Arc::ptr_eq(
            &edited,
            &registry.provider_binding(PROVIDER).unwrap().provider
        ));
        with_test_selectable_models(Some(snapshot), async {
            {
                let mut config = config.write().await;
                config.providers.get_mut(PROVIDER).unwrap().base_url = Some("https://different.invalid/v1".into());
            }
            assert!(!refresh_with(&state, &config, &vault, PROVIDER, &refresher, None, |_| async {
                panic!("an edited endpoint must not request a new grant")
            }).await);
            {
                let mut config = config.write().await;
                let provider = config.providers.get_mut(PROVIDER).unwrap();
                provider.base_url = Some(endpoint);
                provider.protocol = Some("anthropic".into());
            }
            assert!(!refresh_with(&state, &config, &vault, PROVIDER, &refresher, None, |_| async {
                panic!("an edited protocol must not request a new grant")
            }).await);
            config.write().await.providers.get_mut(PROVIDER).unwrap().protocol = Some("openai".into());
            let session = crate::gateway::router::AgentRouter::new().route(None, None, None, None).await;
            let queued = build_run_request("retry-fixture".into(), &session, serde_json::from_value(json!({"input": "hi", "model_override": {"kind": "qualified", "provider": PROVIDER, "model": "gpt-4o-mini"}})).unwrap(), Some(&config), None, &crate::gateway::agent_instance::AgentInstanceConfig::default()).await.unwrap();
            let (fetch_started, fetching) = tokio::sync::oneshot::channel();
            let (waiter_ready, wait_for_waiter) = tokio::sync::oneshot::channel();
            let fetch = refresh_with(&state, &config, &vault, PROVIDER, &refresher, None, |mut token| {
                let vault = &vault;
                async move {
                    fetch_started.send(()).unwrap();
                    wait_for_waiter.await.unwrap();
                    // An unrelated credential update must not discard a rotated grant.
                    vault.store_secret("ai:unrelated-refresh-fixture", "changed").unwrap();
                    token.access_token = "new-fixture".into();
                    token.refresh_token = Some("new-fixture-grant".into());
                    token.expires_at_unix = u64::MAX;
                    Some(token)
                }
            });
            let wait = async {
                fetching.await.unwrap();
                waiter_ready.send(()).unwrap();
                refresh_with(&state, &config, &vault, PROVIDER, &refresher, Some(0), |_| async {
                    panic!("the waiter must not send a second refresh request")
                }).await
            };
            assert_eq!(tokio::join!(fetch, wait), (true, true));
            let renewed = exact_transport();
            assert!(!Arc::ptr_eq(&edited, &renewed));
            assert_eq!(vault.get_secret(key).unwrap().unwrap().expose(), "new-fixture");
            queued.validate_dispatch_model().unwrap();
            let messages = [UnifiedMessage::user("hi")];
            // Rotation changes the mount. The previous fallback grant must not transfer.
            assert!(chain.chain.process(RequestPayload::new(&messages)).await.is_err());
            let renewed_snapshot = authorize_fallback(&mut *config.write().await);
            with_test_selectable_models(Some(renewed_snapshot), async {
                chain.chain.process(RequestPayload::new(&messages)).await.unwrap();
            }).await;

            let blob_key = oauth_blob_key(PROVIDER);
            let renewed_blob = vault.get_secret(&blob_key).unwrap().unwrap();
            assert!(!refresh_with(&state, &config, &vault, PROVIDER, &refresher, None, |mut token| {
                let vault = &vault;
                let blob_key = &blob_key;
                async move {
                    vault.delete_secret(blob_key).unwrap();
                    token.access_token = "discarded".into();
                    Some(token)
                }
            }).await);
            assert!(vault.get_secret(&blob_key).unwrap().is_none());
            assert_eq!(vault.get_secret(key).unwrap().unwrap().expose(), "new-fixture");
            assert!(queued.validate_dispatch_model().is_err());
            assert!(Arc::ptr_eq(&renewed, &exact_transport()));
            vault.store_secret_batch([(key, "other-fixture"), (blob_key.as_str(), renewed_blob.expose())]).unwrap();
            assert!(!refresh_with(&state, &config, &vault, PROVIDER, &refresher, None, |_| async {
                panic!("the stored grant must not be sent with a mismatched bearer")
            }).await);
            vault.store_secret(key, "new-fixture").unwrap();

            assert!(!refresh_with(&state, &config, &vault, PROVIDER, &refresher, None, |mut token| async {
                *state.write().await = None;
                vault.delete_secret(key).unwrap();
                token.access_token = "obsolete-fixture".into();
                Some(token)
            }).await);
            assert!(vault.get_secret(key).unwrap().is_none());
            assert!(queued.validate_dispatch_model().is_err());
            assert!(Arc::ptr_eq(&renewed, &exact_transport()));
        }).await;
    }

    #[test]
    fn test_oauth_token_cache_roundtrip() {
        let auth = CodexAuth {
            access_token: "test_token".to_string(),
            refresh_token: Some("refresh_tok".to_string()),
            expires_at: SystemTime::now() + Duration::from_secs(3600),
            session_id: "session_123".to_string(),
        };

        let cache = OAuthTokenCache::from_auth(&auth);
        assert!(!cache.is_expired());
        assert!(cache.expires_in_seconds().unwrap() > 3500);

        let roundtripped = cache.to_auth();
        assert_eq!(roundtripped.access_token, "test_token");
        assert_eq!(roundtripped.refresh_token, Some("refresh_tok".to_string()));
        assert_eq!(roundtripped.session_id, "session_123");
        assert!(!roundtripped.is_expired());
    }

    #[test]
    fn test_oauth_token_cache_expired() {
        let cache = OAuthTokenCache {
            access_token: "old".to_string(),
            refresh_token: None,
            expires_at_unix: 0,
            session_id: "s".to_string(),
        };
        assert!(cache.is_expired());
        assert_eq!(cache.expires_in_seconds(), None);
    }

    #[test]
    fn test_supported_providers() {
        assert!(is_supported_oauth_provider("codex"));
        assert!(is_supported_oauth_provider("chatgpt"));
        assert!(is_supported_oauth_provider("Codex"));
        assert!(is_supported_oauth_provider("ChatGPT"));
        assert!(!is_supported_oauth_provider("openai"));
        assert!(!is_supported_oauth_provider("claude"));
    }

    #[test]
    fn test_canonical_name() {
        assert_eq!(canonical_provider_name("codex"), "chatgpt");
        assert_eq!(canonical_provider_name("chatgpt"), "chatgpt");
        assert_eq!(canonical_provider_name("Codex"), "chatgpt");
    }

    #[test]
    fn test_serialization() {
        let cache = OAuthTokenCache {
            access_token: "tok".to_string(),
            refresh_token: Some("ref".to_string()),
            expires_at_unix: 1700000000,
            session_id: "sid".to_string(),
        };
        let json = serde_json::to_string(&cache).unwrap();
        let deserialized: OAuthTokenCache = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.access_token, "tok");
        assert_eq!(deserialized.expires_at_unix, 1700000000);
    }

    // Tests for restore_from_vault are omitted here because the function
    // requires a full SharedTokenManager with SQLite + vault infrastructure.
    // Integration tests cover this path.
}
