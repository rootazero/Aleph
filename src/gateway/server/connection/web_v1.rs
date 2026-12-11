//! Same-origin browser ingress for paired HTTPS sessions and private literal loopback.

use std::{
    collections::HashMap,
    future::Future,
    net::{IpAddr, SocketAddr},
    path::Path,
    sync::Mutex,
    time::Duration,
};

use aleph_client::local_ipc::{parse_payload, parse_request_payload, parse_voice_response_payload};
use aleph_protocol::{
    framing::{encode_header, split_frame, HEADER_BYTES},
    panel_voice::{
        VOICE_TURN_CANCEL_METHOD, VOICE_TURN_SYNTHESIZE_METHOD, VOICE_TURN_TRANSCRIBE_METHOD,
    },
    system_hello::{Feature, HelloLimits},
};
use axum::{
    extract::{
        ws::{Message, WebSocket, WebSocketUpgrade},
        ConnectInfo, DefaultBodyLimit, FromRequest, OriginalUri, Request, State,
    },
    http::{header, HeaderMap, HeaderValue, StatusCode, Uri},
    middleware::{self, Next},
    response::{Html, IntoResponse, Redirect, Response},
    routing::{get, post},
    Extension, Json, Router,
};
use futures_util::{Stream, StreamExt};
use serde::Deserialize;
use tokio::{
    sync::{oneshot, Semaphore},
    time::{timeout, timeout_at, Instant},
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use super::{
    cleanup,
    dispatch::{active_local_owner, CallerSnapshot, DispatchPeer},
    event_admission::{next_received, V1Event, V1EventFeed},
    reply_writer::Writes,
    rpc, ConnectionContext,
};
use crate::{
    cluster::PendingInvokes,
    gateway::{
        handlers::system_hello,
        lane::ChannelClass,
        origin_policy::{one_header, request_authority},
        protocol::{
            JsonRpcRequest, JsonRpcResponse, AUTH_REQUIRED, INTERNAL_ERROR, METHOD_NOT_FOUND,
        },
        rate_limiter::{RateLimitKey, RateLimitScope},
        security::{
            store::{SecurityStore, OWNER_USER_ID},
            DeviceTokenManager,
        },
        server::{ConnectionState, GatewaySharedState},
        trusted_proxy::resolve_client,
    },
    sync_primitives::Arc,
};

const COOKIE: &str = "__Host-aleph-v1";
const SUBPROTOCOL: &str = "aleph.protocol.v1";
const TTL: Duration = Duration::from_secs(300);
const IO_TIMEOUT: Duration = Duration::from_secs(5);
pub(super) const MAX_MESSAGE: u32 = 1024 * 1024;
const MAX_SESSIONS: usize = 256;
const MAX_SOCKETS: usize = 8;
const MAX_ARTIFACT_DOWNLOADS: usize = 2;
const MAX_PENDING_VOICE_CONTROLS: usize = 2;

struct WebIngress {
    gateway: Arc<GatewaySharedState>,
    sessions: Mutex<HashMap<Uuid, WebBinding>>,
    sockets: std::sync::Arc<Semaphore>,
    artifact_downloads: std::sync::Arc<Semaphore>,
    artifacts: Option<crate::artifacts::ArtifactStore>,
    stop: CancellationToken,
}

#[derive(Clone)]
pub(super) struct WebBinding {
    store: Arc<SecurityStore>,
    origin: String,
    token_id: String,
    device_id: String,
    user: String,
    expires: Instant,
}

impl WebBinding {
    pub(super) fn current_role(&self) -> Option<&'static str> {
        if self.expires <= Instant::now() {
            return None;
        }
        let (user, role) = self
            .store
            .active_device_principal(&self.token_id, &self.device_id)
            .ok()??;
        (self.user == user).then_some(role.wire_role())
    }

    fn snapshot(&self, role: &'static str) -> CallerSnapshot {
        CallerSnapshot {
            role: Some(role.to_owned()),
            user: Some(self.user.clone()),
            verified_user: Some(self.user.clone()),
            device_id: Some(self.device_id.clone()),
        }
    }
}

#[derive(Clone)]
pub(super) enum WebAuthority {
    Device(WebBinding),
    Loopback(Arc<SecurityStore>),
}

impl WebAuthority {
    pub(super) fn current_role(&self) -> Option<&'static str> {
        match self {
            Self::Device(binding) => binding.current_role(),
            Self::Loopback(store) => active_local_owner(store),
        }
    }

    fn user(&self) -> &str {
        match self {
            Self::Device(binding) => &binding.user,
            Self::Loopback(_) => OWNER_USER_ID,
        }
    }

    fn snapshot(&self, role: &'static str) -> CallerSnapshot {
        match self {
            Self::Device(binding) => binding.snapshot(role),
            Self::Loopback(_) => CallerSnapshot {
                role: Some(role.to_owned()),
                user: Some(OWNER_USER_ID.to_owned()),
                verified_user: Some(OWNER_USER_ID.to_owned()),
                device_id: None,
            },
        }
    }

    fn expires(&self) -> Option<Instant> {
        match self {
            Self::Device(binding) => Some(binding.expires),
            Self::Loopback(_) => None,
        }
    }
}

#[derive(Clone)]
struct WebRequest {
    ip: IpAddr,
    loopback_origin: Option<String>,
}

impl WebRequest {
    fn origin<'a>(&'a self, headers: &'a HeaderMap, uri: &Uri) -> Result<&'a str, StatusCode> {
        let origin = match self.loopback_origin.as_deref() {
            Some(expected) => one_header(headers, header::ORIGIN)
                .filter(|origin| *origin == expected && uri.query().is_none()),
            None => same_origin(headers, uri),
        };
        origin.ok_or(StatusCode::FORBIDDEN)
    }

    fn authority(
        &self,
        state: &WebIngress,
        headers: &HeaderMap,
        origin: &str,
    ) -> Result<WebAuthority, StatusCode> {
        if self.loopback_origin.is_some() {
            return state
                .gateway
                .security_store
                .clone()
                .map(WebAuthority::Loopback)
                .ok_or(StatusCode::SERVICE_UNAVAILABLE);
        }
        bound_session(state, headers, origin)
            .map(WebAuthority::Device)
            .ok_or(StatusCode::UNAUTHORIZED)
    }
}

pub(in crate::gateway::server) fn routes(
    gateway: Arc<GatewaySharedState>,
    stop: CancellationToken,
    native_tls: bool,
    plaintext_loopback: Option<SocketAddr>,
    panel_web_dir: Option<&Path>,
    preview_bookmarks: bool,
    panel_web_root: bool,
) -> Router {
    let panel_available = panel_assets_available(panel_web_dir);
    let artifacts = if panel_available {
        crate::artifacts::ArtifactStore::default_root()
            .ok()
            .map(crate::artifacts::ArtifactStore::new)
    } else {
        None
    };
    let router = Router::new()
        .route(
            "/v1/session",
            post(exchange).layer(DefaultBodyLimit::max(4096)),
        )
        .route("/v1/ws", get(upgrade));
    let router = if artifacts.is_some() {
        router.route(
            "/v1/artifacts/download",
            post(download_artifact).layer(DefaultBodyLimit::max(4096)),
        )
    } else {
        router
    };
    let router = router.with_state(Arc::new(WebIngress {
        gateway: gateway.clone(),
        sessions: Mutex::new(HashMap::new()),
        sockets: std::sync::Arc::new(Semaphore::new(MAX_SOCKETS)),
        artifact_downloads: std::sync::Arc::new(Semaphore::new(MAX_ARTIFACT_DOWNLOADS)),
        artifacts,
        stop,
    }));
    let router = router.merge(panel_routes(panel_web_dir));
    let router = if panel_available {
        router.route("/v1/canvas-frame", get(canvas_frame))
    } else {
        router
    };
    let router = if panel_available && (panel_web_root || preview_bookmarks) {
        router.route("/v1/panel-entry.js", get(panel_entry_script))
    } else {
        router
    };
    let router = if panel_web_root && panel_available {
        router.merge(
            Router::new()
                .route("/", get(|query| redirect_panel_entry(query, "/v1/panel/")))
                .route_layer(crate::gateway::middleware::RedactQueryLayer::new()),
        )
    } else {
        router
    };
    let router = if panel_available && preview_bookmarks {
        let mut bookmarks = Router::new();
        for (path, destination) in [
            ("/chat", "/v1/panel/#/chat"),
            ("/chat/", "/v1/panel/#/chat"),
            ("/dashboard", "/v1/panel/#/dashboard"),
            ("/dashboard/", "/v1/panel/#/dashboard"),
            ("/dashboard/overview", "/v1/panel/#/dashboard/overview"),
            ("/dashboard/subagents", "/v1/panel/#/dashboard/subagents"),
            ("/dashboard/cron", "/v1/panel/#/dashboard/cron"),
            ("/dashboard/tasks", "/v1/panel/#/dashboard/tasks"),
            ("/chat/history", "/v1/panel/#/chat/history"),
            ("/terminal", "/v1/panel/#/terminal"),
            ("/terminal/", "/v1/panel/#/terminal"),
            ("/memory", "/v1/panel/#/memory"),
            ("/memory/", "/v1/panel/#/memory"),
            ("/extensions", "/v1/panel/#/extensions"),
            ("/extensions/", "/v1/panel/#/extensions"),
            ("/more", "/v1/panel/#/more"),
            ("/more/", "/v1/panel/#/more"),
            ("/more/alerts", "/v1/panel/#/more/alerts"),
            ("/more/alerts/", "/v1/panel/#/more/alerts"),
            ("/dashboard/logs", "/v1/panel/#/dashboard/logs"),
            ("/dashboard/runtimes", "/v1/panel/#/dashboard/runtimes"),
            ("/dashboard/trace", "/v1/panel/#/dashboard/trace"),
            ("/dashboard/usage", "/v1/panel/#/dashboard/usage"),
            ("/dashboard/memory", "/v1/panel/#/memory?view=table"),
            ("/agents", "/v1/panel/#/agents"),
            ("/agents/", "/v1/panel/#/agents"),
            ("/teams", "/v1/panel/#/teams"),
            ("/teams/", "/v1/panel/#/teams"),
            ("/projects", "/v1/panel/#/projects"),
            ("/projects/", "/v1/panel/#/projects"),
            ("/settings", "/v1/panel/#/settings"),
            ("/settings/", "/v1/panel/#/settings"),
            ("/settings/general", "/v1/panel/#/settings/general"),
            ("/settings/general/", "/v1/panel/#/settings/general"),
            ("/settings/browser", "/v1/panel/#/settings/browser"),
            ("/settings/browser/", "/v1/panel/#/settings/browser"),
            ("/settings/network", "/v1/panel/#/settings/network"),
            ("/settings/network/", "/v1/panel/#/settings/network"),
            ("/settings/workspaces", "/v1/panel/#/settings/workspaces"),
            ("/settings/workspaces/", "/v1/panel/#/settings/workspaces"),
            ("/settings/mcp", "/v1/panel/#/settings/mcp"),
            ("/settings/mcp/", "/v1/panel/#/settings/mcp"),
            ("/settings/acp", "/v1/panel/#/settings/acp"),
            ("/settings/acp/", "/v1/panel/#/settings/acp"),
            ("/settings/security", "/v1/panel/#/settings/security"),
            ("/settings/security/", "/v1/panel/#/settings/security"),
            ("/settings/channels", "/v1/panel/#/settings/channels"),
            ("/settings/channels/", "/v1/panel/#/settings/channels"),
            ("/settings/policies", "/v1/panel/#/settings/policies"),
            ("/settings/policies/", "/v1/panel/#/settings/policies"),
            (
                "/settings/generation-providers",
                "/v1/panel/#/settings/generation-providers",
            ),
            (
                "/settings/generation-providers/",
                "/v1/panel/#/settings/generation-providers",
            ),
            (
                "/settings/reranking-providers",
                "/v1/panel/#/settings/reranking-providers",
            ),
            (
                "/settings/reranking-providers/",
                "/v1/panel/#/settings/reranking-providers",
            ),
            ("/settings/search", "/v1/panel/#/settings/search"),
            ("/settings/search/", "/v1/panel/#/settings/search"),
            ("/settings/appearance", "/v1/panel/#/settings/appearance"),
            ("/settings/behavior", "/v1/panel/#/settings/behavior"),
            ("/settings/providers", "/v1/panel/#/settings/providers"),
            (
                "/settings/embedding-providers",
                "/v1/panel/#/settings/embedding-providers",
            ),
            ("/settings/execution", "/v1/panel/#/settings/execution"),
            ("/settings/sessions", "/v1/panel/#/settings/sessions"),
            ("/settings/skills", "/v1/panel/#/settings/skills"),
            ("/settings/memory", "/v1/panel/#/settings/memory"),
            ("/settings/plugins", "/v1/panel/#/settings/plugins"),
            ("/settings/plugins/", "/v1/panel/#/settings/plugins"),
        ] {
            bookmarks = bookmarks.route(
                path,
                get(move |query| redirect_panel_entry(query, destination)),
            );
        }
        router.merge(
            bookmarks
                .route("/agents/{agent}", get(redirect_agent_entry))
                .route("/agents/{agent}/", get(redirect_agent_entry))
                .route("/agents/{agent}/{tab}", get(redirect_agent_entry))
                .route("/agents/{agent}/{tab}/", get(redirect_agent_entry))
                .route("/panel/{plugin}/{tab}", get(redirect_community_entry))
                .route("/settings/channels/{platform}", get(redirect_channel_entry))
                .route(
                    "/settings/channels/{platform}/",
                    get(redirect_channel_entry),
                )
                .route_layer(crate::gateway::middleware::RedactQueryLayer::new()),
        )
    } else {
        router
    };
    router.route_layer(middleware::from_fn_with_state(
        (gateway, native_tls, plaintext_loopback),
        require_web_transport,
    ))
}

async fn redirect_agent_entry(
    axum::extract::Path(params): axum::extract::Path<HashMap<String, String>>,
    query: Option<Extension<crate::gateway::middleware::redact_query::RedactedQuery>>,
) -> Response {
    let Some(agent) = params.get("agent").filter(|agent| {
        !agent.is_empty()
            && agent.encode_utf16().count() <= 256
            && !agent.chars().any(|ch| ch.is_ascii_control())
    }) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let tab = match params.get("tab").map(String::as_str) {
        Some(tab @ ("files" | "skills" | "channels" | "teams")) => tab,
        _ => "overview",
    };
    let agent = url::form_urlencoded::byte_serialize(agent.as_bytes())
        .collect::<String>()
        .replace('+', "%20");
    redirect_panel_entry(query, &format!("/v1/panel/#/agents/{agent}/{tab}")).await
}

async fn redirect_channel_entry(
    axum::extract::Path(platform): axum::extract::Path<String>,
    query: Option<Extension<crate::gateway::middleware::redact_query::RedactedQuery>>,
) -> Response {
    if shared_ui_logic::channels::ChannelDefinition::find(&platform).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    redirect_panel_entry(query, &format!("/v1/panel/#/settings/channels/{platform}")).await
}

async fn redirect_community_entry(
    query: Option<Extension<crate::gateway::middleware::redact_query::RedactedQuery>>,
    uri: Uri,
) -> Response {
    let path = uri.path();
    if aleph_protocol::panel::PanelTabKey::from_community_path(path).is_none() {
        return StatusCode::NOT_FOUND.into_response();
    }
    redirect_panel_entry(query, &format!("/v1/panel/#{path}")).await
}

async fn redirect_panel_entry(
    query: Option<Extension<crate::gateway::middleware::redact_query::RedactedQuery>>,
    destination: &str,
) -> Response {
    if query.is_some() {
        // The middleware keeps query contents out of this handler. Only the
        // browser sees its original URL and submits a ticket to the session API.
        let handoff = format!(
            r#"<!doctype html><html lang="en"><head><meta charset="utf-8"><title>Aleph Panel</title><script src="/v1/panel-entry.js" defer></script></head><body><a id="panel-entry" href="{destination}">Open Aleph Panel</a></body></html>"#,
        );
        return (
            [
                (header::CACHE_CONTROL, "no-store"),
                (header::REFERRER_POLICY, "no-referrer"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; script-src 'self'; connect-src 'self'; base-uri 'none'; frame-ancestors 'none'",
                ),
            ],
            Html(handoff),
        )
            .into_response();
    }
    (
        [(header::CACHE_CONTROL, "no-store")],
        Redirect::temporary(destination),
    )
        .into_response()
}

async fn canvas_frame() -> impl IntoResponse {
    let document = include_str!("canvas_frame.html").replace(
        "MAX_CANVAS_FRAME_CHARS",
        &aleph_protocol::canvas::MAX_HTML_ASSET_BYTES.to_string(),
    );
    (
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::REFERRER_POLICY, "no-referrer"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox allow-scripts; frame-ancestors 'self'; default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src data: blob:; media-src data: blob:; font-src data:; frame-src about:; base-uri 'none'; form-action 'none'",
            ),
        ],
        Html(document),
    )
}

async fn panel_entry_script() -> impl IntoResponse {
    (
        [
            (header::CONTENT_TYPE, "text/javascript; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        ],
        include_str!("panel_entry.js"),
    )
}

async fn require_web_transport(
    State((gateway, native_tls, plaintext_loopback)): State<(
        Arc<GatewaySharedState>,
        bool,
        Option<SocketAddr>,
    )>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    mut request: Request,
    next: Next,
) -> Result<Response, StatusCode> {
    let mut loopback_origin = None;
    let ip = if native_tls {
        peer.ip()
    } else if let Some(listener) = plaintext_loopback {
        loopback_origin =
            Some(literal_loopback_origin(listener, peer, &request).ok_or(StatusCode::FORBIDDEN)?);
        peer.ip()
    } else {
        let headers = request.headers();
        let client = resolve_client(
            peer.ip(),
            headers,
            gateway.trusted_proxy_enabled,
            &gateway.trusted_proxy_ips,
        );
        if !client.secure || headers.get_all("x-forwarded-proto").iter().count() != 1 {
            return Err(StatusCode::FORBIDDEN);
        }
        client.ip
    };
    request.extensions_mut().insert(WebRequest {
        ip,
        loopback_origin,
    });
    Ok(next.run(request).await)
}

fn literal_loopback_origin(
    listener: SocketAddr,
    peer: SocketAddr,
    request: &Request,
) -> Option<String> {
    let headers = request.headers();
    if !listener.ip().is_loopback()
        || !peer.ip().is_loopback()
        || request
            .uri()
            .scheme_str()
            .is_some_and(|scheme| scheme != "http")
        || headers.keys().any(|key| {
            let name = key.as_str();
            name.starts_with("x-forwarded-")
                || matches!(
                    name,
                    "forwarded" | "via" | "x-real-ip" | "authorization" | "proxy-authorization"
                )
        })
    {
        return None;
    }
    for value in headers.get_all(header::COOKIE).iter() {
        if value.to_str().ok()?.split(';').any(|cookie| {
            cookie
                .trim()
                .split('=')
                .next()
                .is_some_and(|name| name.trim() == COOKIE)
        }) {
            return None;
        }
    }
    let authority = request_authority(headers, request.uri())?;
    let socket_authority = listener.to_string();
    let browser_authority = if listener.port() == 80 {
        socket_authority.strip_suffix(":80")?
    } else {
        &socket_authority
    };
    if authority != socket_authority && authority != browser_authority {
        return None;
    }
    let origin = format!("http://{browser_authority}");
    if headers.contains_key(header::ORIGIN)
        && one_header(headers, header::ORIGIN) != Some(origin.as_str())
    {
        return None;
    }
    Some(origin)
}

/// NSH's browser WebView inherits this policy into its opaque srcdoc.
/// Allow the checked-in bridge script by hash and the generated import map by nonce.
fn panel_content_security_policy(nonce: Option<&str>) -> HeaderValue {
    use base64::{engine::general_purpose::STANDARD, Engine};
    use sha2::{Digest, Sha256};
    use std::sync::OnceLock;

    static BRIDGE_DIGEST: OnceLock<String> = OnceLock::new();
    let digest = BRIDGE_DIGEST.get_or_init(|| {
        let document = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/interfaces/panel/modules/communityDocument.ts"
        ));
        let script = document
            .split_once("<script>")
            .and_then(|(_, html)| html.split_once("</script>"))
            .expect("community Panel document has a bridge script")
            .0
            .replace("\r\n", "\n");
        STANDARD.encode(Sha256::digest(script.as_bytes()))
    });
    let nonce = nonce.map_or_else(String::new, |value| format!(" 'nonce-{value}'"));
    HeaderValue::from_str(&format!(
        "script-src 'self' 'wasm-unsafe-eval' 'sha256-{digest}' blob:{nonce}; img-src 'self' blob: data:; connect-src 'self'"
    ))
    .expect("Panel content policy is an ASCII HTTP header")
}

#[cfg(feature = "bundled-web-panel")]
#[derive(rust_embed::RustEmbed)]
#[folder = "target/nsh-web-panel/"]
struct BundledWebPanel;

#[cfg(feature = "bundled-web-panel")]
const _: &[u8] = include_bytes!(concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/target/nsh-web-panel/index.html"
));

pub(in crate::gateway::server) fn panel_assets_available(dir: Option<&Path>) -> bool {
    match dir {
        Some(dir) => dir.join("index.html").is_file(),
        None => cfg!(feature = "bundled-web-panel"),
    }
}

#[cfg(feature = "bundled-web-panel")]
async fn bundled_panel_file(path: &str) -> Response {
    let Some(asset) = BundledWebPanel::get(path) else {
        return StatusCode::NOT_FOUND.into_response();
    };
    let content_type = mime_guess::from_path(path).first_or_octet_stream();
    ([(header::CONTENT_TYPE, content_type.as_ref())], asset.data).into_response()
}

const NSH_BOOT_TAG: &str = "<script type=\"module\" data-aleph-nsh-boot src=\"nsh-start.";

fn panel_index_response(mut html: String) -> Response {
    use base64::{engine::general_purpose::STANDARD, Engine};

    let nonce = (html.matches(NSH_BOOT_TAG).count() == 1)
        .then(|| STANDARD.encode(rand::random::<[u8; 24]>()));
    if let Some(nonce) = &nonce {
        let tag = format!(
            "<script type=\"module\" nonce=\"{nonce}\" data-aleph-nsh-boot src=\"nsh-start."
        );
        html = html.replacen(NSH_BOOT_TAG, &tag, 1);
    }
    (
        [
            (
                header::CONTENT_SECURITY_POLICY,
                panel_content_security_policy(nonce.as_deref()),
            ),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
        Html(html),
    )
        .into_response()
}

async fn panel_index(dir: Option<std::path::PathBuf>) -> Response {
    let html = match dir {
        Some(dir) => tokio::fs::read_to_string(dir.join("index.html")).await.ok(),
        None => {
            #[cfg(feature = "bundled-web-panel")]
            {
                BundledWebPanel::get("index.html")
                    .and_then(|asset| String::from_utf8(asset.data.into_owned()).ok())
            }
            #[cfg(not(feature = "bundled-web-panel"))]
            {
                None
            }
        }
    };
    html.map_or_else(
        || StatusCode::NOT_FOUND.into_response(),
        panel_index_response,
    )
}

/// Static TSX Panel package at the same HTTPS origin as Web v1.
fn panel_routes(dir: Option<&Path>) -> Router {
    let router = Router::new()
        .route("/viewer/browser", get(viewer_panel_entry))
        .route_layer(crate::gateway::middleware::RedactQueryLayer::new());
    let router = if let Some(dir) = dir {
        router
            .route_service(
                "/v1/panel/viewer.html",
                tower_http::services::ServeFile::new(dir.join("index.html")),
            )
            .nest_service("/v1/panel", tower_http::services::ServeDir::new(dir))
    } else {
        #[cfg(feature = "bundled-web-panel")]
        let router = router
            .route(
                "/v1/panel",
                get(|| async { Redirect::temporary("/v1/panel/") }),
            )
            .route("/v1/panel/", get(|| panel_index(None)))
            .route("/v1/panel/index.html", get(|| panel_index(None)))
            .route("/v1/panel/viewer.html", get(|| panel_index(None)))
            .route(
                "/v1/panel/{*path}",
                get(
                    |axum::extract::Path(path): axum::extract::Path<String>| async move {
                        bundled_panel_file(&path).await
                    },
                ),
            );
        router
    };
    let directory = dir.map(Path::to_path_buf);
    let router = router.layer(middleware::from_fn(
        move |OriginalUri(uri): OriginalUri, request: Request, next: Next| {
            // Serve mutable nonce-bearing documents without static file validators.
            let index = directory
                .as_ref()
                .filter(|_| {
                    request.method() == axum::http::Method::GET
                        && matches!(
                            uri.path(),
                            "/v1/panel/" | "/v1/panel/index.html" | "/v1/panel/viewer.html"
                        )
                })
                .cloned();
            async move {
                if index.is_some() {
                    return panel_index(index).await;
                }
                next.run(request).await
            }
        },
    ));
    router.layer(axum::middleware::map_response(
        |mut response: Response| async move {
            let headers = response.headers_mut();
            headers
                .entry(header::CONTENT_SECURITY_POLICY)
                .or_insert_with(|| panel_content_security_policy(None));
            headers.insert(
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            );
            response
        },
    ))
}

async fn viewer_panel_entry(
    query: Option<Extension<crate::gateway::middleware::redact_query::RedactedQuery>>,
) -> Response {
    if query.is_some() {
        return StatusCode::BAD_REQUEST.into_response();
    }
    (
        [
            (header::REFERRER_POLICY, "no-referrer"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        Redirect::temporary("/v1/panel/viewer.html"),
    )
        .into_response()
}

fn same_origin<'a>(headers: &'a HeaderMap, uri: &Uri) -> Option<&'a str> {
    if uri.query().is_some() {
        return None;
    }
    let origin = one_header(headers, header::ORIGIN)?;
    let authority = request_authority(headers, uri)?;
    let expected = url::Url::parse(&format!("https://{authority}/")).ok()?;
    (expected.origin().ascii_serialization() == origin).then_some(origin)
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Credentials {
    DeviceToken(String),
    LegacyDeviceToken(String),
    LegacyBootstrapTicket(String),
    BootstrapTicket(String),
}

impl Credentials {
    fn redeem(
        self,
        manager: &DeviceTokenManager,
    ) -> Result<crate::gateway::security::store::DeviceTokenRow, StatusCode> {
        let token = match self {
            Self::DeviceToken(token) | Self::LegacyDeviceToken(token) if !token.is_empty() => token,
            Self::BootstrapTicket(ticket) | Self::LegacyBootstrapTicket(ticket)
                if !ticket.is_empty() =>
            {
                manager
                    .exchange_principal_bound_bootstrap_ticket(&ticket)
                    .map_err(|_| StatusCode::UNAUTHORIZED)?
                    .device_token
            }
            _ => return Err(StatusCode::BAD_REQUEST),
        };
        manager
            .validate_device_token(&token)
            .ok()
            .flatten()
            .ok_or(StatusCode::UNAUTHORIZED)
    }
}

fn throttle(state: &GatewaySharedState, ip: IpAddr) -> Result<(), StatusCode> {
    let key = RateLimitKey::new(&format!("web-v1:{ip}"), RateLimitScope::Auth);
    state
        .rate_limiter
        .check_and_record(&key)
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)
}

async fn exchange(
    State(state): State<Arc<WebIngress>>,
    Extension(access): Extension<WebRequest>,
    OriginalUri(uri): OriginalUri,
    request: Request,
) -> Result<impl IntoResponse, StatusCode> {
    if access.loopback_origin.is_some() {
        return Err(StatusCode::FORBIDDEN);
    }
    let origin = same_origin(request.headers(), &uri)
        .ok_or(StatusCode::FORBIDDEN)?
        .to_owned();
    throttle(&state.gateway, access.ip)?;
    let previous_session = cookie_handle(request.headers());
    let Json(credentials) = timeout(
        IO_TIMEOUT,
        Json::<Credentials>::from_request(request, &state),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map_err(|error| match error.status() {
        StatusCode::UNPROCESSABLE_ENTITY => StatusCode::BAD_REQUEST,
        status => status,
    })?;
    let gateway = &state.gateway;
    let store = gateway
        .security_store
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let manager = gateway
        .device_token_mgr
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;

    // Reserve capacity before redeeming a one-shot pairing ticket. No await
    // occurs with this guard held; verification always consults Core separately.
    let mut sessions = state
        .sessions
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    sessions.retain(|_, binding| binding.expires > Instant::now());
    // A legacy credential can initialize a session, but cannot replace a live binding.
    if matches!(
        credentials,
        Credentials::LegacyDeviceToken(_) | Credentials::LegacyBootstrapTicket(_)
    ) && previous_session
        .and_then(|handle| sessions.get(&handle))
        .is_some_and(|binding| binding.origin == origin && binding.current_role().is_some())
    {
        return Err(StatusCode::CONFLICT);
    }
    if sessions.len() >= MAX_SESSIONS {
        return Err(StatusCode::SERVICE_UNAVAILABLE);
    }
    let token = credentials.redeem(manager)?;
    let (user, _) = store
        .active_device_principal(&token.token_id, &token.device_id)
        .ok()
        .flatten()
        .ok_or(StatusCode::UNAUTHORIZED)?;
    let handle = Uuid::new_v4();
    sessions.insert(
        handle,
        WebBinding {
            store: store.clone(),
            origin,
            token_id: token.token_id,
            device_id: token.device_id,
            user,
            expires: Instant::now() + TTL,
        },
    );
    let cookie = HeaderValue::from_str(&format!(
        "{COOKIE}={handle}; Secure; HttpOnly; SameSite=Strict; Path=/; Max-Age={}",
        TTL.as_secs()
    ))
    .expect("static attributes and UUID");
    Ok((
        StatusCode::NO_CONTENT,
        [
            (header::SET_COOKIE, cookie),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    ))
}

fn cookie_handle(headers: &HeaderMap) -> Option<Uuid> {
    let mut found = None;
    for value in headers.get_all(header::COOKIE).iter() {
        for raw in value.to_str().ok()?.split(';') {
            if let Some((name, value)) = raw.trim().split_once('=') {
                if name == COOKIE {
                    if found.is_some() {
                        return None;
                    }
                    found = Some(value.parse().ok()?);
                }
            }
        }
    }
    found
}

fn bound_session(state: &WebIngress, headers: &HeaderMap, origin: &str) -> Option<WebBinding> {
    let id = cookie_handle(headers)?;
    state
        .sessions
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .get(&id)
        .cloned()
        .filter(|binding| binding.origin == origin)
}

async fn download_artifact(
    State(state): State<Arc<WebIngress>>,
    Extension(access): Extension<WebRequest>,
    OriginalUri(uri): OriginalUri,
    request: Request,
) -> Result<Response, StatusCode> {
    let origin = access.origin(request.headers(), &uri)?;
    let rate_key = RateLimitKey::new(
        &format!("web-v1:artifact:{}", access.ip),
        RateLimitScope::RpcHeavy,
    );
    state
        .gateway
        .rate_limiter
        .check_and_record(&rate_key)
        .map_err(|_| StatusCode::TOO_MANY_REQUESTS)?;
    let binding = access.authority(&state, request.headers(), origin)?;
    let role = binding.current_role().ok_or(StatusCode::UNAUTHORIZED)?;
    let Json(params) = timeout(
        IO_TIMEOUT,
        Json::<crate::gateway::handlers::artifacts::PreviewParams>::from_request(request, &state),
    )
    .await
    .map_err(|_| StatusCode::REQUEST_TIMEOUT)?
    .map_err(|error| error.status())?;
    let key = crate::gateway::router::SessionKey::from_key_string(&params.session_key)
        .ok_or(StatusCode::NOT_FOUND)?;
    let sessions = state
        .gateway
        .session_store
        .as_deref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let store = state
        .artifacts
        .as_ref()
        .ok_or(StatusCode::SERVICE_UNAVAILABLE)?;
    let permit = state
        .artifact_downloads
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let role_is_current = || binding.current_role() == Some(role);
    let artifact = crate::gateway::caller_identity::with_verified_caller_identity(
        Some(role.to_owned()),
        Some(binding.user().to_owned()),
        false,
        None,
        Some(binding.user().to_owned()),
        async {
            let metadata = sessions.get_metadata(&key).await.ok().flatten()?;
            if !crate::gateway::visibility::session_visible(&metadata) {
                return None;
            }
            store.read(&key.to_key_string(), &params.id).await.ok()
        },
    )
    .await;
    if !role_is_current() {
        return Err(StatusCode::UNAUTHORIZED);
    }
    let (record, bytes) = artifact.ok_or(StatusCode::NOT_FOUND)?;
    let disposition = super::super::artifact_route::download_disposition(&record.filename);
    let length = bytes.len().to_string();
    let body = axum::body::Body::from_stream(async_stream::stream! {
        let _permit = permit;
        let bytes = axum::body::Bytes::from(bytes);
        for start in (0..bytes.len()).step_by(64 * 1024) {
            let end = (start + 64 * 1024).min(bytes.len());
            yield Ok::<_, std::convert::Infallible>(bytes.slice(start..end));
        }
    });
    Ok((
        [
            (header::CONTENT_TYPE, "application/octet-stream"),
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::CONTENT_DISPOSITION, disposition.as_str()),
            (header::CONTENT_LENGTH, length.as_str()),
        ],
        body,
    )
        .into_response())
}

async fn upgrade(
    ws: WebSocketUpgrade,
    State(state): State<Arc<WebIngress>>,
    Extension(access): Extension<WebRequest>,
    lifetime: Option<Extension<super::super::network_listener::NetworkConnections>>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
) -> Result<Response, StatusCode> {
    let origin = access.origin(&headers, &uri)?;
    let ip = access.ip;
    throttle(&state.gateway, ip)?;
    if one_header(&headers, header::SEC_WEBSOCKET_PROTOCOL) != Some(SUBPROTOCOL) {
        return Err(StatusCode::BAD_REQUEST);
    }
    let binding = access.authority(&state, &headers, origin)?;
    binding.current_role().ok_or(StatusCode::UNAUTHORIZED)?;
    let permit = state
        .sockets
        .clone()
        .try_acquire_owned()
        .map_err(|_| StatusCode::SERVICE_UNAVAILABLE)?;
    let conn_id = format!("web-v1-{}", Uuid::new_v4());
    let reservation = {
        let mut connections = state.gateway.connections.write().await;
        if state.stop.is_cancelled() || at_capacity(&connections, &state.gateway, ip) {
            return Err(StatusCode::SERVICE_UNAVAILABLE);
        }
        binding.current_role().ok_or(StatusCode::UNAUTHORIZED)?;
        connections.insert(conn_id.clone(), ConnectionState::new(ip, false));
        PendingAdmission {
            gateway: state.gateway.clone(),
            conn_id: Some(conn_id),
        }
    };
    let wire_limit = MAX_MESSAGE as usize + HEADER_BYTES;
    let admission = lifetime.map(|Extension(lifetime)| lifetime.upgrades.token());
    Ok(ws
        .protocols([SUBPROTOCOL])
        .max_message_size(wire_limit)
        .max_frame_size(wire_limit)
        .on_upgrade(move |mut socket| async move {
            let _admission = admission;
            let _permit = permit;
            let mut reservation = reservation;
            serve(
                &mut socket,
                &state.gateway,
                binding,
                ip,
                &state.stop,
                &mut reservation,
            )
            .await;
            if state.stop.is_cancelled() {
                let _ = timeout(
                    super::super::NETWORK_DRAIN_TIMEOUT / 3,
                    socket.send(super::network_close()),
                )
                .await;
            }
            // Finish normal teardown before dropping the transport.
            reservation.release().await;
        }))
}

// Axum drops the callback without invoking it if the transport upgrade fails.
// The callback owns the reservation through handshake and normal cleanup.
struct PendingAdmission {
    gateway: Arc<GatewaySharedState>,
    conn_id: Option<String>,
}

impl PendingAdmission {
    async fn release(&mut self) {
        if let Some(conn_id) = &self.conn_id {
            self.gateway.connections.write().await.remove(conn_id);
            self.conn_id = None;
        }
    }
}

impl Drop for PendingAdmission {
    fn drop(&mut self) {
        if let Some(conn_id) = self.conn_id.take() {
            let gateway = self.gateway.clone();
            tokio::spawn(async move {
                gateway.connections.write().await.remove(&conn_id);
            });
        }
    }
}

fn at_capacity(
    connections: &HashMap<String, ConnectionState>,
    gateway: &GatewaySharedState,
    ip: IpAddr,
) -> bool {
    connections.len() >= gateway.max_connections
        || (gateway.max_connections_per_ip != 0
            && connections
                .values()
                .filter(|row| row.client_ip == ip)
                .count()
                >= gateway.max_connections_per_ip)
}

async fn serve(
    socket: &mut WebSocket,
    gateway: &GatewaySharedState,
    binding: WebAuthority,
    ip: IpAddr,
    stop: &CancellationToken,
    reservation: &mut PendingAdmission,
) {
    let hello_deadline = Instant::now() + IO_TIMEOUT;
    let expires = binding.expires();
    let hello_deadline = expires.map_or(hello_deadline, |expires| expires.min(hello_deadline));
    let first = tokio::select! {
        biased;
        _ = stop.cancelled() => return,
        first = timeout_at(hello_deadline, read(socket)) => first,
    };
    let Some((_, request)) = first.ok().flatten() else {
        return;
    };
    let conn_id = reservation
        .conn_id
        .as_ref()
        .expect("reserved before upgrade")
        .clone();
    let (hello, granted) = if request.method == "system.hello" {
        system_hello::negotiate(
            request,
            conn_id.clone(),
            HelloLimits {
                max_message_bytes: u64::from(MAX_MESSAGE),
                max_inflight_requests: 1,
            },
            gateway
                .security_store
                .as_deref()
                .and_then(|store| system_hello::subject_for(store, binding.user())),
            super::V1_FEATURES,
        )
    } else {
        (
            JsonRpcResponse::error(request.id, AUTH_REQUIRED, "system.hello must be first"),
            Vec::new(),
        )
    };
    if hello.error.is_some() {
        let _ = send_response(socket, &hello).await;
        return;
    }
    let expected = {
        let mut connections = gateway.connections.write().await;
        if stop.is_cancelled() {
            return;
        }
        let (Some(role), Some(row)) = (binding.current_role(), connections.get_mut(&conn_id))
        else {
            return;
        };
        let expected = binding.snapshot(role);
        row.first_message = false;
        row.caller_user = expected.user.clone();
        row.verified_user = expected.verified_user.clone();
        row.device_id = expected.device_id.clone();
        row.caller_role = role.to_owned();
        row.permissions = crate::gateway::event_scope::scope_for_role(role);
        expected
    };
    let ctx = ConnectionContext::from_shared(gateway, ChannelClass::Bot, ip, false);
    // Subscribed before the hello reply is written, so no frame published
    // after the client learns it may expect events is missed.
    let device_id = expected.device_id.clone();
    let mut events = granted.contains(&Feature::LiveEvents).then(|| {
        V1EventFeed::subscribe(
            &ctx,
            conn_id.clone(),
            device_id.clone(),
            MAX_MESSAGE as usize,
            &granted,
        )
    });
    let cancellation = CancellationToken::new();
    let _cancel_on_close = cancellation.clone().drop_guard();
    let peer = DispatchPeer::web(
        gateway.connections.clone(),
        conn_id.clone(),
        expected,
        binding,
        cancellation,
        events.is_some(),
    );
    let executor = rpc::RpcExecutor {
        middleware: ctx.middleware_chain.clone(),
        lanes: ctx.lane_manager.clone(),
        idempotency: ctx.idempotency_guard.clone(),
        class: ctx.channel_class,
    };
    let traffic = async {
        send_response(socket, &hello).await?;
        cleanup::join_v1_presence(&ctx, &conn_id, device_id, "web");
        let (mut sink, mut incoming) = (&mut *socket).split();
        // Leave room for the media reply behind unwritten control replies.
        let (writes, mut replies) = Writes::<Message>::queue(MAX_PENDING_VOICE_CONTROLS + 1);
        let writer = async {
            use futures_util::SinkExt;
            while let Some(item) = replies.recv().await {
                timeout(IO_TIMEOUT, sink.send(item.frame))
                    .await
                    .ok()?
                    .ok()?;
                let _ = item.sent.send(());
            }
            Some(())
        };
        let requests = async {
            let mut deferred = None;
            loop {
                // One ordinary execution at a time (`max_inflight_requests: 1`).
                // Admission runs in the branch body; events still run between jobs.
                let (text, request) = tokio::select! {
                    biased;
                    _ = stop.cancelled() => break,
                    received = next_received(&mut events) => {
                        let feed = events.as_mut().expect("only a feed yields frames");
                        match feed.admit(&ctx, received).await {
                            None => continue,
                            Some(V1Event::Send(frame)) => {
                                writes.flush(wire_message(&frame, None, INTERNAL_ERROR, false)?).await?;
                                continue;
                            }
                            Some(V1Event::ToolPresentation(frame)) => {
                                if peer.snapshot().await.is_none() {
                                    break;
                                }
                                writes.flush(wire_message(&frame, None, INTERNAL_ERROR, false)?).await?;
                                continue;
                            }
                            Some(V1Event::Lost(warning)) => {
                                let _ = writes.flush(wire_message(&warning, None, INTERNAL_ERROR, false)?).await;
                                break;
                            }
                            Some(V1Event::Close(_)) => break,
                        }

                    }
                    frame = async {
                        if deferred.is_some() {
                            deferred.take()
                        } else {
                            read(&mut incoming).await
                        }
                    } => match frame {
                        Some(frame) => frame,
                        None => break,
                    },
                };
                let Some(caller) = peer.snapshot().await else {
                    break;
                };
                if !super::v1_request_mounted(&request) {
                    // Rejected traffic doesn't consume legacy RPC or auth buckets.
                    let key = RateLimitKey::new(
                        &format!("web-v1-unsupported:{ip}"),
                        RateLimitScope::Auth,
                    );
                    if gateway.rate_limiter.check_and_record(&key).is_err() {
                        break;
                    }
                    let rejection = JsonRpcResponse::error(
                        request.id,
                        METHOD_NOT_FOUND,
                        "method unavailable on Web v1",
                    );
                    writes.flush(response_message(&rejection)?).await?;
                    continue;
                }
                if let Err(rejection) =
                    rpc::check_origin_rate(&gateway.rate_limiter, Some(ip), &request)
                {
                    writes.flush(response_message(&rejection)?).await?;
                    continue;
                }
                match rpc::prepare(&request, &caller, gateway.require_idempotency_key) {
                    Ok(plan) => {
                        let execution = executor.execute(&text, &request, plan, &peer, &caller);
                        let response = if matches!(
                            request.method.as_str(),
                            VOICE_TURN_TRANSCRIBE_METHOD | VOICE_TURN_SYNTHESIZE_METHOD
                        ) {
                            drive_voice_media(
                                execution,
                                &mut incoming,
                                &request.id,
                                &mut deferred,
                                &writes,
                                |control_text, control| {
                                    let executor = &executor;
                                    let peer = &peer;
                                    async move {
                                        let current = peer.snapshot().await?;
                                        match rpc::check_origin_rate(
                                            &gateway.rate_limiter,
                                            Some(ip),
                                            &control,
                                        ) {
                                            Err(error) => response_message(&error),
                                            Ok(()) => match rpc::prepare(
                                                &control,
                                                &current,
                                                gateway.require_idempotency_key,
                                            ) {
                                                Ok(plan) => {
                                                    let reply = executor
                                                        .execute(
                                                            &control_text,
                                                            &control,
                                                            plan,
                                                            peer,
                                                            &current,
                                                        )
                                                        .await;
                                                    peer.snapshot().await?;
                                                    wire_message(
                                                        &reply,
                                                        control.id,
                                                        INTERNAL_ERROR,
                                                        false,
                                                    )
                                                }
                                                Err(error) => response_message(&error),
                                            },
                                        }
                                    }
                                },
                            )
                            .await?
                        } else {
                            execution.await
                        };
                        if peer.snapshot().await.is_none() {
                            break;
                        }
                        let voice_synthesis = request.method == VOICE_TURN_SYNTHESIZE_METHOD;
                        writes
                            .flush(wire_message(
                                &response,
                                request.id,
                                INTERNAL_ERROR,
                                voice_synthesis,
                            )?)
                            .await?;
                    }
                    Err(error) => writes.flush(response_message(&error)?).await?,
                }
            }
            Some(())
        };
        tokio::select! {
            biased;
            result = writer => result,
            result = requests => result,
        }
    };
    let revoked = async {
        let mut ticks = tokio::time::interval(Duration::from_secs(1));
        ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            ticks.tick().await;
            if peer.snapshot().await.is_none() {
                break;
            }
        }
    };
    tokio::select! {
        biased;
        _ = revoked => {},
        _ = super::drain_network_traffic(stop, async {
            match expires {
                Some(deadline) => { let _ = timeout_at(deadline, traffic).await; }
                None => { let _ = traffic.await; }
            }
        }) => {},
    }
    cleanup::run_cleanup(&conn_id, &ctx, &Arc::new(PendingInvokes::new())).await;
    reservation.conn_id = None;
}

async fn drive_voice_media<E, F>(
    execution: impl Future<Output = String>,
    incoming: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
    active_id: &Option<serde_json::Value>,
    deferred: &mut Option<(String, JsonRpcRequest)>,
    writes: &Writes<Message>,
    control: impl Fn(String, JsonRpcRequest) -> F,
) -> Option<String>
where
    F: Future<Output = Option<Message>>,
{
    tokio::pin!(execution);
    let mut pending_controls: Vec<(Option<serde_json::Value>, oneshot::Receiver<()>)> = Vec::new();
    loop {
        tokio::select! {
            biased;
            // The caller flushes the media reply behind these controls before
            // taking another request, so their IDs cannot be reused in that gap.
            response = &mut execution => return Some(response),
            frame = read(incoming) => {
                let (text, request) = frame?;
                pending_controls.retain_mut(|(_, ack)| ack.try_recv().is_err());
                if &request.id == active_id
                    || deferred.as_ref().is_some_and(|(_, saved)| saved.id == request.id)
                    || pending_controls.iter().any(|(id, _)| id == &request.id)
                {
                    return None;
                }
                if request.method == VOICE_TURN_CANCEL_METHOD {
                    if pending_controls.len() >= MAX_PENDING_VOICE_CONTROLS {
                        return None;
                    }
                    let id = request.id.clone();
                    let ack = writes.enqueue(control(text, request).await?)?;
                    pending_controls.push((id, ack));
                } else if deferred.replace((text, request)).is_some() {
                    // Preserve at most one already-arrived ordinary frame.
                    // Further pipelining exceeds the negotiated ordinary limit.
                    return None;
                }
            }
        }
    }
}

async fn read<E>(
    socket: &mut (impl Stream<Item = Result<Message, E>> + Unpin),
) -> Option<(String, JsonRpcRequest)> {
    loop {
        match socket.next().await?.ok()? {
            Message::Binary(bytes) => {
                let (text, tail) = split_frame(&bytes, MAX_MESSAGE).ok()??;
                if !tail.is_empty() {
                    return None;
                }
                let request: JsonRpcRequest =
                    serde_json::from_value(parse_request_payload(text).ok()?).ok()?;
                if request.jsonrpc != "2.0"
                    || !request
                        .id
                        .as_ref()
                        .is_some_and(|id| id.is_string() || id.is_i64() || id.is_u64())
                {
                    return None;
                }
                return Some((text.to_owned(), request));
            }
            Message::Ping(_) | Message::Pong(_) => continue,
            Message::Close(_) | Message::Text(_) => return None,
        }
    }
}

async fn send_response(socket: &mut WebSocket, response: &JsonRpcResponse) -> Option<()> {
    timeout(IO_TIMEOUT, socket.send(response_message(response)?))
        .await
        .ok()?
        .ok()
}

fn response_message(response: &JsonRpcResponse) -> Option<Message> {
    let text = serde_json::to_string(response).ok()?;
    let code = response
        .error
        .as_ref()
        .map_or(INTERNAL_ERROR, |error| error.code);
    wire_message(&text, response.id.clone(), code, false)
}

fn wire_message(
    text: &str,
    id: Option<serde_json::Value>,
    code: i32,
    voice_synthesis: bool,
) -> Option<Message> {
    let budget = MAX_MESSAGE as usize;
    let fits = if voice_synthesis {
        parse_voice_response_payload(text, budget, |actual| id.as_ref() == Some(actual)).is_ok()
    } else {
        text.len() <= budget && parse_payload(text).is_ok()
    };
    let fallback;
    let text = if !fits {
        fallback = serde_json::to_string(&JsonRpcResponse::error(
            id,
            code,
            "response exceeds Web v1 limits",
        ))
        .ok()?;
        &fallback
    } else {
        text
    };
    let prefix = encode_header(text.len(), MAX_MESSAGE).ok()?;
    let mut wire = Vec::with_capacity(HEADER_BYTES + text.len());
    wire.extend_from_slice(&prefix);
    wire.extend_from_slice(text.as_bytes());
    Some(Message::Binary(wire.into()))
}

#[cfg(test)]
mod tests;
