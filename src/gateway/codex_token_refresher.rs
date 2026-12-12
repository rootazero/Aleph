//! Runtime self-heal for the Codex/ChatGPT OAuth access token.
//!
//! ## Why this exists
//!
//! The OAuth access token is captured into the live provider at build time
//! (`HttpProvider` owns a frozen `ProviderConfig.api_key`). OAuth access tokens
//! expire after ~1 hour, so a long-running task that crosses that boundary
//! starts getting `401 token_expired`. Nothing on the request path refreshed
//! the token — the only refresh caller was the Panel's `providers.oauthStatus`
//! poll, which updates config/vault but never reaches the already-built
//! provider. The 401 was then classified transient and retried against the
//! *same* stale token until the whole task hard-failed.
//!
//! The Gateway refreshes proactively before expiry and on OAuth status polls.
//! Both paths renew the already-mounted route. Dispatch retries do not rotate a
//! grant from error text: a failure does not identify the credential it used.

use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::config::Config;
use crate::gateway::handlers::oauth::{try_refresh, SharedOAuthState};
use crate::gateway::security::SharedTokenManager;
use crate::sync_primitives::Arc;
use crate::thinker::MultiProviderRegistry;
use std::time::Duration;
use tokio::sync::RwLock;
use tracing::{debug, info, warn};

/// Status polling can discover the live host without extending its lifetime.
/// The slot records the boot decision and the worker owns the strong handle.
type RefresherHandle = std::sync::RwLock<std::sync::Weak<CodexTokenRefresher>>;
static GLOBAL: CapabilitySlot<RefresherHandle> = CapabilitySlot::new(
    "gateway/codex-token-refresher",
    MissingSemantics::FailsClosed,
);

/// A subsequent host may replace a stopped host in the same process.
pub fn set_global(refresher: Arc<CodexTokenRefresher>) {
    let weak = Arc::downgrade(&refresher);
    let installed = GLOBAL.install(RefresherHandle::new(weak.clone()));
    if !installed {
        let handle = GLOBAL.get().expect("already installed");
        let mut current = handle.write().unwrap_or_else(|e| e.into_inner());
        if current
            .upgrade()
            .is_none_or(|live| live.registry.is_closed())
        {
            *current = weak;
        }
    }
}

/// Record that boot reached this slot and had nothing to install.
///
/// `FailsClosed` absence is mute by construction (see the static above), so an
/// operator whose long task died on a stale token has no other way to learn
/// that the refresher was never wired. `because` is quoted verbatim.
pub fn decline_global(because: &'static str) {
    GLOBAL.decline(because);
}

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn global_slot() -> &'static dyn SlotStatus {
    &GLOBAL
}

/// The process-wide refresher, if one was installed at boot.
pub fn global() -> Option<Arc<CodexTokenRefresher>> {
    GLOBAL
        .get()?
        .read()
        .unwrap_or_else(|e| e.into_inner())
        .upgrade()
        .filter(|live| !live.registry.is_closed())
}

/// Canonical provider name for the Codex/ChatGPT OAuth backend.
const PROVIDER_NAME: &str = "chatgpt";

/// Refresh this many seconds before the token actually expires, so a request
/// never races a just-expired token (covers normal clock skew).
const REFRESH_MARGIN_SECS: u64 = 300;

/// Background poll interval.
const BACKGROUND_TICK: Duration = Duration::from_secs(60);

/// Whether a provider error message indicates an expired OAuth access token.
///
/// Intentionally narrow: a generic 401 from a mistyped API key must NOT trigger
/// a refresh (it would burn the refresh grant for nothing). We match the
/// distinctive expiry wording the `OpenAI` Responses API returns
/// ("`token_expired`" / "authentication token is expired"). Case-insensitive.
#[must_use]
pub fn is_oauth_token_expired_error(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("token_expired")
        || lower.contains("token is expired")
        || lower.contains("token has expired")
        || lower.contains("authentication token is expired")
}

/// Self-heal coordinator for the Codex/ChatGPT OAuth token.
pub struct CodexTokenRefresher {
    oauth_state: SharedOAuthState,
    config: Arc<RwLock<Config>>,
    vault: Arc<SharedTokenManager>,
    registry: Arc<MultiProviderRegistry>,
    named_route: Option<CodexRefreshRoute>,
}

/// The assembled route and, for a secondary provider, its owned credential mount.
pub struct CodexRefreshRoute {
    route: Arc<dyn crate::providers::AiProvider>,
    mount: Option<Arc<crate::providers::CredentialMount>>,
}

impl CodexRefreshRoute {
    pub fn new(
        route: Arc<dyn crate::providers::AiProvider>,
        mount: Option<Arc<crate::providers::CredentialMount>>,
    ) -> Self {
        Self { route, mount }
    }
}

impl CodexTokenRefresher {
    pub fn new(
        oauth_state: SharedOAuthState,
        config: Arc<RwLock<Config>>,
        vault: Arc<SharedTokenManager>,
        registry: Arc<MultiProviderRegistry>,
        named_route: Option<CodexRefreshRoute>,
    ) -> Self {
        if let Some(mount) = named_route.as_ref().and_then(|route| route.mount.as_ref()) {
            registry.attach_credential_mount(PROVIDER_NAME, mount);
        }
        Self {
            oauth_state,
            config,
            vault,
            registry,
            named_route,
        }
    }

    pub(crate) fn owns(
        &self,
        state: &SharedOAuthState,
        config: &Arc<RwLock<Config>>,
        vault: &Arc<SharedTokenManager>,
    ) -> bool {
        Arc::ptr_eq(&self.oauth_state, state)
            && Arc::ptr_eq(&self.config, config)
            && Arc::ptr_eq(&self.vault, vault)
    }

    /// Seconds until the cached token expires. `None` when there is no token,
    /// `Some(0)` when already expired.
    pub async fn seconds_until_expiry(&self) -> Option<u64> {
        let guard = self.oauth_state.read().await;
        let cache = guard.as_ref()?;
        Some(cache.expires_in_seconds().unwrap_or(0))
    }

    pub(crate) async fn refresh_if_due(&self, seconds: u64) -> bool {
        tokio::select! {
            biased;
            () = self.registry.closed() => false,
            refreshed = self.refresh(Some(seconds)) => refreshed,
        }
    }

    async fn refresh(&self, due_within: Option<u64>) -> bool {
        let refreshed = try_refresh(
            &self.oauth_state,
            &self.config,
            &self.vault,
            PROVIDER_NAME,
            self,
            due_within,
        )
        .await;
        if refreshed {
            // A refresh should not leave the previous token's breaker open.
            if let Some(health) = crate::providers::failover::global_health() {
                health.reset(PROVIDER_NAME).await;
            }
        }
        refreshed
    }

    pub(crate) fn prepare_refreshed_transport(
        &self,
        mut config: crate::config::ProviderConfig,
        access_token: &str,
    ) -> Option<(uuid::Uuid, Arc<dyn crate::providers::AiProvider>)> {
        let binding = self.registry.provider_binding(PROVIDER_NAME)?;
        let mounted = self
            .named_route
            .as_ref()?
            .route
            .as_failover_provider()?
            .exact_transport(PROVIDER_NAME)?;
        config.api_key = Some(access_token.to_owned());
        let candidate = crate::providers::create_provider(PROVIDER_NAME, config).ok()?;
        let http = mounted.as_http_provider()?;
        (http.shares_admission(binding.provider.as_http_provider()?)
            && http.same_configured_route(candidate.as_http_provider()?))
        .then_some((binding.revision, candidate))
    }

    /// Return true only if the run builder's actual named chain now resolves
    /// to the new handle, not a boot-pinned transport of the same provider name.
    pub(crate) fn install_refreshed_transport(
        &self,
        (revision, transport): (uuid::Uuid, Arc<dyn crate::providers::AiProvider>),
    ) -> bool {
        let Some(named_route) = &self.named_route else {
            return false;
        };
        let Ok(installed) =
            self.registry
                .install(PROVIDER_NAME.into(), transport, false, Some(revision))
        else {
            // The vault committed. Never leave the superseded bearer usable.
            self.registry.revoke(PROVIDER_NAME, revision);
            return false;
        };
        named_route
            .route
            .as_failover_provider()
            .and_then(|chain| chain.exact_transport(PROVIDER_NAME))
            .is_some_and(|mounted| {
                Arc::ptr_eq(&mounted, &installed)
                    || mounted
                        .as_http_provider()
                        .zip(installed.as_http_provider())
                        .is_some_and(|(a, b)| a.shares_admission(b))
            })
    }

    /// Spawn the proactive background refresh loop. Ticks every minute and
    /// refreshes once the token is within `REFRESH_MARGIN_SECS` of expiry.
    pub fn spawn_background(self: Arc<Self>) -> tokio::task::JoinHandle<()> {
        tokio::spawn(async move {
            tokio::select! {
                biased;
                () = self.registry.closed() => {},
                () = self.run_background() => {},
            }
        })
    }

    async fn run_background(&self) {
        loop {
            tokio::time::sleep(BACKGROUND_TICK).await;

            let due = match self.seconds_until_expiry().await {
                // No token configured — nothing to refresh.
                None => continue,
                Some(secs) => secs <= REFRESH_MARGIN_SECS,
            };

            if due {
                debug!("codex refresh: token near expiry, refreshing proactively");
                if self.refresh(Some(REFRESH_MARGIN_SECS)).await {
                    info!("codex refresh: proactive token refresh succeeded");
                } else {
                    // Refresh failed (e.g. refresh token revoked). Back off
                    // a tick; oauthStatus will surface a re-login prompt.
                    warn!("codex refresh: proactive refresh failed; will retry next tick");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// See `session::service::tests::the_accessor_exposes_this_handle_to_the_roster`
    /// for why this asserts through the accessor rather than the static.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = global_slot();
        assert_eq!(slot.id(), "gateway/codex-token-refresher");
        assert!(matches!(slot.missing(), MissingSemantics::FailsClosed));
    }

    #[tokio::test(start_paused = true)]
    async fn closing_registry_stops_refresh_even_while_a_tick_is_blocked() {
        use crate::gateway::handlers::oauth::OAuthTokenCache;
        use crate::gateway::security::SecurityStore;
        let tmp = tempfile::tempdir().unwrap();
        let vault = Arc::new(SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            tmp.path().join("fixture.vault"),
        ));
        let state = Arc::new(RwLock::new(Some(OAuthTokenCache {
            access_token: "expired".into(),
            refresh_token: Some("fixture".into()),
            expires_at_unix: 0,
            session_id: "fixture".into(),
        })));
        let registry = Arc::new(MultiProviderRegistry::new(
            PROVIDER_NAME.into(),
            crate::providers::create_mock_provider(),
        ));
        let live = Arc::new(CodexTokenRefresher::new(
            state.clone(),
            Arc::new(RwLock::new(Config::default())),
            vault,
            registry.clone(),
            None,
        ));
        let weak = Arc::downgrade(&live);
        let blocked = state.write().await;
        let worker = live.clone().spawn_background();
        tokio::task::yield_now().await;
        tokio::time::advance(BACKGROUND_TICK).await;
        tokio::task::yield_now().await;
        assert!(!worker.is_finished());
        registry.close();
        tokio::time::timeout(Duration::from_secs(1), worker)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !tokio::time::timeout(Duration::from_secs(1), live.refresh_if_due(0))
                .await
                .unwrap()
        );
        drop(blocked);
        drop(live);
        tokio::time::advance(BACKGROUND_TICK).await;
        assert!(weak.upgrade().is_none());
        assert!(registry.list_providers().is_empty());
    }

    #[test]
    fn detects_token_expired_errors() {
        assert!(is_oauth_token_expired_error(
            "OpenAI Responses API error (401 Unauthorized): { \"error\": { \"code\": \"token_expired\" } }"
        ));
        assert!(is_oauth_token_expired_error(
            "Provided authentication token is expired. Please try signing in again."
        ));
        assert!(is_oauth_token_expired_error("TOKEN HAS EXPIRED"));
    }

    #[test]
    fn ignores_unrelated_auth_errors() {
        // A mistyped API key 401 must not trigger a refresh.
        assert!(!is_oauth_token_expired_error(
            "OpenAI API error (401 Unauthorized): incorrect api key provided"
        ));
        assert!(!is_oauth_token_expired_error(
            "403 Forbidden: insufficient quota"
        ));
        assert!(!is_oauth_token_expired_error("rate limited (429)"));
    }
}
