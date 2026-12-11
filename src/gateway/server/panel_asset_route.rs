//! Authenticated Panel module delivery. Core owns declarations and bytes;
//! this ingress owns HTTP credential validation and request policy.

use std::net::{IpAddr, SocketAddr};

use axum::body::Body;
use axum::extract::{ConnectInfo, OriginalUri, State};
use axum::http::{header, HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::extension::panel_publication::{PanelAssetIdentity, PublishedPanelAsset};
use crate::extension::visibility::VisibilityCtx;
use crate::extension::ExtensionManager;
use crate::gateway::origin_policy::OriginPolicy;
use crate::gateway::panel_project_context::{PanelCallerContext, PanelProjectSelector};
use crate::gateway::rate_limiter::{
    RateLimitConfig, RateLimitKey, RateLimitScope, RateLimiter, WindowConfig,
};
use crate::gateway::trusted_proxy::resolve_client;
use crate::sync_primitives::Arc;

use crate::gateway::openai_api::auth::extract_bearer_token;
use crate::gateway::security::authorization::{
    GatewayAuthorization, PanelHttpAuthError, PanelHttpIdentity,
};

/// Require a live credential on every HTTP request, including loopback.
fn bearer_credential(headers: &HeaderMap) -> Result<&str, PanelHttpAuthError> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let value = values.next().ok_or(PanelHttpAuthError::MissingCredential)?;
    if values.next().is_some() {
        return Err(PanelHttpAuthError::InvalidCredential);
    }
    value
        .to_str()
        .ok()
        .and_then(extract_bearer_token)
        .filter(|token| !token.chars().any(char::is_whitespace))
        .ok_or(PanelHttpAuthError::InvalidCredential)
}

#[cfg(test)]
pub(super) fn authenticate(
    headers: &HeaderMap,
    client: crate::gateway::trusted_proxy::ResolvedClient,
    devices: &crate::gateway::security::DeviceTokenManager,
    store: &crate::gateway::security::SecurityStore,
    accepts_shared: &dyn Fn(&str) -> bool,
) -> Result<PanelHttpIdentity, PanelHttpAuthError> {
    GatewayAuthorization::resolve_panel_http_identity(
        bearer_credential(headers)?,
        client.local,
        devices,
        store,
        accepts_shared,
    )
}

// These handles are ingress dependencies, never a second publication registry.
type ManagerReader = dyn Fn() -> Option<Arc<ExtensionManager>> + Send + Sync;
pub(super) type CredentialResolver =
    dyn Fn(&str, bool) -> Result<PanelHttpIdentity, PanelHttpAuthError> + Send + Sync;

pub(super) struct PanelAssetRouteState {
    resolve_credential: Arc<CredentialResolver>,
    origin_policy: Arc<OriginPolicy>,
    trusted_proxy_enabled: bool,
    trusted_proxy_ips: Vec<IpAddr>,
    allow_insecure_remote: bool,
    tls_enabled: bool,
    manager: Arc<ManagerReader>,
    rate_limiter: RateLimiter,
    panel_projects: Option<Arc<PanelProjectSelector>>,
}

impl PanelAssetRouteState {
    pub(super) fn new(
        resolve_credential: Arc<CredentialResolver>,
        origin_policy: Arc<OriginPolicy>,
        trusted_proxy_enabled: bool,
        trusted_proxy_ips: Vec<IpAddr>,
        allow_insecure_remote: bool,
        tls_enabled: bool,
        manager: Arc<ManagerReader>,
    ) -> Self {
        Self {
            resolve_credential,
            origin_policy,
            trusted_proxy_enabled,
            trusted_proxy_ips,
            allow_insecure_remote,
            tls_enabled,
            manager,
            panel_projects: None,
            rate_limiter: RateLimiter::new(RateLimitConfig {
                // Authentication and byte reads cannot consume RPC budgets.
                exempt_loopback: false,
                rpc_heavy: WindowConfig {
                    max_requests: 120,
                    window_secs: 60,
                    lockout_secs: None,
                },
                ..RateLimitConfig::default()
            }),
        }
    }

    fn asset(&self, caller: PanelHttpIdentity, uri: &Uri) -> Option<(PublishedPanelAsset, u64)> {
        // Match the raw URI, not a percent-decoded client path or filesystem path.
        if uri.query().is_some() || uri.path().contains('%') {
            return None;
        }
        let manager = (self.manager)()?;
        let (context, generation) = match &self.panel_projects {
            Some(selector) => {
                let resolved = selector
                    .resolve(&PanelCallerContext::authenticated(
                        caller.verified_user,
                        caller.device_id,
                    ))
                    .ok()?;
                (resolved.visibility, resolved.selection.generation)
            }
            None => (VisibilityCtx::default(), 0),
        };
        let snapshot = manager.panel_ui_capability_snapshot_for(&context);
        let mut declarations = snapshot.declarations.iter().filter(|declaration| {
            declaration.public_base == "./tabs/"
                && declaration.descriptor.entry.strip_prefix('.') == Some(uri.path())
        });
        let declaration = declarations.next()?;
        if declarations.next().is_some() {
            return None;
        }
        // Identity, version, entry and revision all come from the admitted record.
        // A concurrent replacement between these reads fails in the Core store.
        manager
            .panel_ui_asset(
                &PanelAssetIdentity::from_declaration(declaration),
                &declaration.descriptor.entry,
                &context,
            )
            .ok()
            .map(|asset| (asset, generation))
    }
}

pub(super) fn production_state(
    authorization: GatewayAuthorization,
    origin_policy: Arc<OriginPolicy>,
    trusted_proxy_enabled: bool,
    trusted_proxy_ips: Vec<IpAddr>,
    allow_insecure_remote: bool,
    tls_enabled: bool,
    panel_projects: Option<Arc<PanelProjectSelector>>,
) -> Arc<PanelAssetRouteState> {
    let mut state = PanelAssetRouteState::new(
        Arc::new(move |token, local| authorization.panel_http_identity(token, local)),
        origin_policy,
        trusted_proxy_enabled,
        trusted_proxy_ips,
        allow_insecure_remote,
        tls_enabled,
        Arc::new(|| crate::extension::try_extension_manager().cloned()),
    );
    state.panel_projects = panel_projects;
    Arc::new(state)
}

pub(super) fn panel_asset_routes(state: impl Into<Option<Arc<PanelAssetRouteState>>>) -> Router {
    Router::new()
        .route("/tabs", get(serve_asset))
        .route("/tabs/", get(serve_asset))
        .route("/tabs/{*entry}", get(serve_asset))
        .with_state(state.into())
}

fn denied() -> Response {
    (
        StatusCode::NOT_FOUND,
        [(header::CACHE_CONTROL, "private, no-store")],
        "Panel asset unavailable",
    )
        .into_response()
}

async fn serve_asset(
    State(state): State<Option<Arc<PanelAssetRouteState>>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Response {
    let Some(state) = state else {
        return denied();
    };
    let client = resolve_client(
        peer.ip(),
        &headers,
        state.trusted_proxy_enabled,
        &state.trusted_proxy_ips,
    );
    if super::handler::refuse_insecure_remote(
        client.local,
        state.tls_enabled || client.secure,
        state.allow_insecure_remote,
    ) {
        return denied();
    }
    // Malformed or duplicate Origin/Host values must not become an absent header.
    if [header::ORIGIN, header::HOST].iter().any(|name| {
        headers.get_all(name).iter().count() > 1
            || headers
                .get(name)
                .is_some_and(|value| value.to_str().is_err())
    }) {
        return denied();
    }
    if !state.origin_policy.is_allowed(
        headers
            .get(header::ORIGIN)
            .and_then(|value| value.to_str().ok()),
        headers
            .get(header::HOST)
            .and_then(|value| value.to_str().ok()),
    ) || headers.contains_key("x-aleph-project")
        || headers.contains_key("x-project-id")
    {
        return denied();
    }
    if state
        .rate_limiter
        .check_and_record(&RateLimitKey::for_caller(
            &client.ip.to_string(),
            RateLimitScope::RpcHeavy,
            client.local,
        ))
        .is_err()
    {
        return denied();
    }
    let caller = match bearer_credential(&headers)
        .and_then(|token| (state.resolve_credential)(token, client.local))
    {
        Ok(caller) => caller,
        Err(_) => return denied(),
    };
    let Some((asset, generation)) = state.asset(caller, &uri) else {
        return denied();
    };
    let mut response = (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "private, no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::VARY, "Authorization, Origin"),
        ],
        Body::from(asset.bytes.as_ref().to_vec()),
    )
        .into_response();
    response.headers_mut().insert(
        aleph_protocol::panel::PANEL_PROJECT_GENERATION_HEADER,
        generation.to_string().parse().expect("integer header"),
    );
    response
}
