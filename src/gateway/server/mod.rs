//! WebSocket Gateway Server
//!
//! Handles WebSocket connections and dispatches JSON-RPC 2.0 requests
//! to registered handlers.

mod artifact_route;
mod attachment_route;
mod browser_live_runtime;
mod browser_provider_viewer;
mod browser_viewer_route;
mod browser_workspace;
mod byte_range;
mod canvas_asset_route;
pub mod connection;
mod credential_rpc;
mod design_preview;
mod flood_guard;
pub(crate) mod handler;
mod metrics_endpoint;
mod network_listener;
#[cfg(test)]
mod panel_asset_http_tests;
mod panel_asset_route;
#[cfg(test)]
#[path = "panel_asset_route_tests.rs"]
mod panel_asset_route_tests;
mod per_client_buffer;
mod probe;

use super::openai_api::{openai_routes, OpenAiApiState};
use crate::capability::tool_adapters::TerminalCapabilitySource;
use crate::sync_primitives::{Arc, AtomicBool, Mutex, Ordering, PoisonError};
use axum::{routing::get, Router};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::{
    sync::{oneshot, RwLock},
    task::{JoinHandle, JoinSet},
};
use tokio_util::sync::CancellationToken;
use tracing::{debug, info, warn};

use super::event_bus::{GatewayEventBus, TopicEvent};
use super::event_scope::EventScopeGuard;
use super::handlers::events::SubscriptionManager;
use super::handlers::HandlerRegistry;
use super::lane::{LaneConfig, LaneManager};
use super::middleware::MiddlewareChain;
use super::presence::PresenceTracker;
use super::rate_limiter::{RateLimitConfig, RateLimiter};
use super::security::{authorization::GatewayAuthorization, SharedTokenManager};
use super::state_version::StateVersionTracker;
use crate::providers::protocols::ProtocolLoader;
use crate::security::headers::SecurityHeadersLayer;
use notify::RecommendedWatcher;
use notify_debouncer_full::{Debouncer, RecommendedCache};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct RemoteWorkspace {
    features: Vec<aleph_protocol::system_hello::Feature>,
    // Child of the socket lifetime, unique even for identical handshakes.
    trade: Option<CancellationToken>,
}

/// State for an individual WebSocket connection
pub struct ConnectionState {
    /// Whether this is the first message (for handshake enforcement)
    pub first_message: bool,
    /// Event topics this connection is subscribed to
    pub subscriptions: Vec<String>,
    /// Connection metadata
    pub metadata: HashMap<String, String>,
    /// Event-scope permissions, stamped at the `connect` handshake from the
    /// **resolved role** via
    /// [`event_scope::scope_for_role`](crate::gateway::event_scope::scope_for_role)
    /// and re-stamped in place by `handlers::users::restamp_live_connections`
    /// when that role changes. Operator ⇒ the `"*"` wildcard; member and walled
    /// ⇒ empty.
    ///
    /// Read by two consumers on the per-event delivery path:
    /// [`EventScopeGuard::can_receive`], which is *default-allow* — an empty
    /// scope still receives every unguarded topic (chat, session,
    /// `agent.run.*`) and only loses the admin-guarded prefixes
    /// (`surface.approval`, `config.changed`, `pairing.*`, `guest.*`, `node.`)
    /// — and `event_scope::is_superuser_scope`, which supplies the admin arm of
    /// `event_visibility`'s `BySessionKeyOrAdmin`. The raw `approval.*` topics
    /// moved from the first consumer to the second on 2026-08-08 so a member
    /// can receive the card for their own parked tool call; see
    /// `event_visibility`'s module doc.
    pub permissions: Vec<String>,
    /// Resolved client IP (the trusted-proxy-forwarded client behind a
    /// reverse proxy, else the raw socket peer). The per-IP connection cap
    /// counts established connections by this value.
    pub client_ip: std::net::IpAddr,
    /// Surface identity declared by the client on `connect` (or inferred from
    /// loopback when undeclared). Names *what kind of shell* this connection is
    /// — desktop / browser / cli — for tiering and (Phase 1+) delivery routing.
    /// Distinct from `ChannelClass` (lane priority). `None` before connect or
    /// for legacy clients that declared nothing.
    pub channel_kind: Option<crate::gateway::surface::SurfaceKind>,
    /// Originating connection's authorization role for the config-tier gates
    /// (`"operator"` / `"guest"`). Resolved at the `connect` handshake from the
    /// device tier (loopback ⇒ operator; remote ⇒ persisted per-device tier,
    /// default chat) and read per-request by the WS dispatch gate. Defaulted by
    /// loopback in `ConnectionState::new` so the pre-handshake `connect` frame
    /// and any probe path behave safely.
    pub caller_role: String,
    /// The paired Panel device this session authenticated as, latched at the
    /// `connect` handshake. `None` for loopback, the legacy shared-token path,
    /// and still-walled connections — none of which are bound to a device
    /// record. Read by [`invalidate_device_sessions`] so a per-device revoke can
    /// strip authority from exactly the right sockets.
    pub device_id: Option<String>,
    /// Authenticated user behind this connection (`users.user_id`), resolved at
    /// `connect` together with `caller_role`. `None` for walled connections.
    pub caller_user: Option<String>,
    /// Server-verified user behind this connection: `Some(uid)` only when the
    /// `connect` handshake authenticated a paired device whose `devices.user_id`
    /// binding resolves to an Active user equal to `caller_user` (see
    /// `connection::auth::derive_verified_user`). `None` for loopback, legacy
    /// shared token, unbound devices, walled connections and before handshake.
    /// Unlike `caller_user` it never carries the implicit-owner compat identity.
    /// Cleared together with `caller_user` by [`invalidate_device_sessions`].
    pub verified_user: Option<String>,
    /// Non-secret row ID from the exact credential revalidated at handshake.
    pub(crate) verified_device_token_id: Option<String>,
    /// Optional /ws grant, replaced together with the verified device proof.
    pub(crate) remote_workspace: RemoteWorkspace,
    pub(crate) disconnected: tokio_util::sync::CancellationToken,
    /// Cancels connection-owned STT, including an open still in progress.
    pub(crate) voice_stream_lifetime: tokio_util::sync::CancellationToken,
}

impl Drop for ConnectionState {
    fn drop(&mut self) {
        self.voice_stream_lifetime.cancel();
    }
}

impl ConnectionState {
    pub(crate) fn replace_remote_workspace(
        &mut self,
        features: Vec<aleph_protocol::system_hello::Feature>,
    ) {
        use aleph_protocol::system_hello::Feature;
        if let Some(old) = self.remote_workspace.trade.take() {
            old.cancel();
        }
        let trade = (features.contains(&Feature::WorkspaceV1)
            && features.contains(&Feature::WorkspaceTradeV1))
        .then(|| self.disconnected.child_token());
        self.remote_workspace = RemoteWorkspace { features, trade };
    }

    /// Create a new connection state for a connection from `client_ip`
    /// (the resolved real client IP — see [`ConnectionState::client_ip`]),
    /// with `client_is_local` supplied by the caller.
    ///
    /// ⚠️ `client_is_local` is a PARAMETER and must stay one. It used to be
    /// re-derived here as `client_ip.is_loopback()`, which is the predicate the
    /// trusted-proxy fix replaced at every other authority site on 2026-08-29 —
    /// and this one was missed, which is the whole shape of that bug rather
    /// than a second instance of it. Behind a same-host reverse proxy that emits
    /// no `X-Forwarded-For`, `resolve_client` reports the proxy's own loopback
    /// address as `ip` while setting `local: false`; re-deriving the bit from
    /// `ip` here stamps `caller_role = "operator"` on a remote connection before
    /// any handshake has happened. `client_ip` answers "which bucket does this
    /// belong to" (rate limiting, audit). It never answers "may this do that".
    ///
    /// Taking it as an argument is what makes the difference enforceable: a
    /// future call site cannot forget the distinction, because there is nothing
    /// to forget — the compiler asks for the bit.
    pub(crate) fn new(client_ip: std::net::IpAddr, client_is_local: bool) -> Self {
        Self {
            first_message: true,
            subscriptions: vec![],
            metadata: HashMap::new(),
            permissions: vec![],
            client_ip,
            channel_kind: None,
            // Local (the desktop App over loopback, not merely an address that
            // looks like loopback) is the implicit operator; every remote
            // connection starts at guest until the handshake elevates it.
            caller_role: if client_is_local {
                "operator".to_string()
            } else {
                "guest".to_string()
            },
            device_id: None,
            caller_user: None,
            verified_user: None,
            verified_device_token_id: None,
            remote_workspace: RemoteWorkspace::default(),
            disconnected: Default::default(),
            voice_stream_lifetime: tokio_util::sync::CancellationToken::new(),
        }
    }
}

/// Strip operator authority from every live session bound to `device_id`.
///
/// The synchronous half of `gateway.devices.revoke`: the store write alone only
/// stops the *next* handshake, and the `DeviceRevoked` kick only lands when the
/// connection's event arm is next polled — until then a `tokio::select!` loop may
/// still serve requests the revoked client already pipelined onto its socket.
/// Downgrading `caller_role` here makes those requests hit the existing login
/// wall instead, so revocation is effective the instant the RPC returns rather
/// than "eventually". Mirrors openclaw's `invalidateClientsForDevice` running
/// before `disconnectClientsForDevice`.
///
/// Returns how many connections were downgraded (0 when the device has no open
/// session). Sessions with no `device_id` — loopback, legacy shared token, walled
/// — are never touched.
pub async fn invalidate_device_sessions(
    connections: &Arc<RwLock<HashMap<String, ConnectionState>>>,
    device_id: &str,
) -> usize {
    let mut conns = connections.write().await;
    invalidate_device_sessions_locked(&mut conns, device_id)
}

/// Synchronous core of [`invalidate_device_sessions`] for callers that already
/// hold the connection-map write guard (so a revoke's store write and the
/// downgrade are one critical section against the `connect` handshake).
pub(crate) fn invalidate_device_sessions_locked(
    conns: &mut HashMap<String, ConnectionState>,
    device_id: &str,
) -> usize {
    let mut hit = 0;
    for state in conns.values_mut() {
        if state.device_id.as_deref() == Some(device_id) {
            state.caller_role = "guest".to_string();
            // caller_user is resolved together with caller_role (see its doc
            // comment) — a downgrade to guest must clear it too, or a walled
            // connection would keep reading a stale authenticated user.
            state.caller_user = None;
            // The verified identity dies with the role: a revoked/deactivated
            // device must not keep proving a user to per-user capabilities.
            state.verified_user = None;
            state.verified_device_token_id = None;
            state.replace_remote_workspace(Vec::new());
            state.permissions.clear();
            hit += 1;
        }
    }
    hit
}

/// Shared state for the Gateway HTTP and WebSocket server.
#[derive(Clone)]
pub struct GatewaySharedState {
    pub handlers: Arc<HandlerRegistry>,
    pub event_bus: Arc<GatewayEventBus>,
    pub connections: Arc<RwLock<HashMap<String, ConnectionState>>>,
    pub subscription_manager: Arc<SubscriptionManager>,
    pub max_connections: usize,
    /// Per-IP concurrent-connection cap enforced at WS upgrade. `0` disables.
    /// Loopback is exempt. See [`GatewayConfig::max_connections_per_ip`].
    pub max_connections_per_ip: usize,
    pub presence: Arc<PresenceTracker>,
    pub state_versions: Arc<StateVersionTracker>,
    pub rate_limiter: Arc<RateLimiter>,
    pub lane_manager: Arc<LaneManager>,
    pub idempotency_guard: Arc<crate::gateway::idempotency::IdempotencyGuard>,
    pub event_scope_guard: Arc<EventScopeGuard>,
    pub audit_log: Option<crate::security::audit::SecurityAuditLog>,
    /// Trusted-proxy toggle (mirror of `[gateway.trusted_proxy] enabled`).
    pub trusted_proxy_enabled: bool,
    /// Parsed trusted-proxy peer IPs whose `X-Forwarded-*` are honored.
    pub trusted_proxy_ips: Vec<std::net::IpAddr>,
    /// Mirror of `[gateway] allow_insecure_remote`. `false` ⇒ a non-loopback
    /// insecure connection is refused at upgrade (Task 5).
    pub allow_insecure_remote: bool,
    /// True when the gateway terminates TLS in-process (native tiers). Every
    /// connection is then secure regardless of forwarding headers.
    pub tls_enabled: bool,
    /// True while all required listeners are serving. Read by the `/ready` HTTP probe.
    pub ready: Arc<crate::sync_primitives::AtomicBool>,
    /// Per-process instance identifier (UUID v4). Stable for the lifetime
    /// of the server; regenerated on every restart. Clients use it to
    /// detect server restart vs same-server-came-back.
    pub instance_id: String,
    /// Unix epoch seconds at server construction. Surfaced by `/health`
    /// and `gateway.identity.get` so clients can compute uptime without
    /// trusting their local clock.
    pub started_at_unix: i64,
    /// Server-initiated WS Ping cadence. See `GatewayConfig::ping_interval_secs`.
    pub ping_interval_secs: u64,
    /// Inbound idle threshold before the connection is closed. See
    /// `GatewayConfig::idle_timeout_secs`.
    pub idle_timeout_secs: u64,
    /// Hard-require an `idempotency_key` on mutating RPCs. See
    /// `GatewayConfig::require_idempotency_key`.
    pub require_idempotency_key: bool,
    pub(crate) authorization: GatewayAuthorization,
    /// Vault handle (`SharedTokenManager`). The WS path no longer reads it
    /// (the cookie-bootstrap auto-inject died with the LAN-trust revert),
    /// but the handle is retained alongside the process-global installed by
    /// [`GatewayServer::set_shared_token_manager`] — the vault is live
    /// infrastructure (provider keys, channel secrets, admin IPC bearer).
    pub shared_token_mgr: Option<Arc<SharedTokenManager>>,
    /// Device-token manager for bootstrap-ticket / per-device-token auth.
    /// Populated at boot by [`GatewayServer::set_device_token_manager`].
    pub device_token_mgr: Option<Arc<crate::gateway::security::DeviceTokenManager>>,
    /// Security store handle. The cluster node connect/disconnect paths use
    /// it to stamp the enrolled device's `last_seen_at` for the offline
    /// `environments.list` view. `None` in probe/legacy wiring.
    pub security_store: Option<Arc<crate::gateway::security::SecurityStore>>,
    /// The JSON-RPC middleware chain, built **once** at server construction and
    /// cloned per connection. Building it per-connection (the previous
    /// behaviour) re-ran [`MiddlewareChain::new`], which reinstalls the global
    /// `RequestStateRegistry` — so every new connection wiped the
    /// request-lifecycle counters that `/metrics` reads and undercounted
    /// in-flight requests from other connections. A single shared chain keeps
    /// those metrics monotonic and drops a per-connect allocation.
    pub middleware_chain: MiddlewareChain,
    /// Cross-origin policy enforced at the `/ws` upgrade. Rejects browser
    /// pages whose `Origin` is neither same-origin on an IP literal or loopback host, nor
    /// operator-allow-listed — the DNS-rebinding / cross-origin-WebSocket
    /// guard. Native clients (no `Origin` header) are unaffected.
    pub origin_policy: Arc<crate::gateway::origin_policy::OriginPolicy>,
    /// Cluster node registry (shared Arc with `GatewayServer`). Center-side view
    /// of connected `role:node` peers; populated by the connect handler.
    pub node_registry: Arc<crate::cluster::NodeRegistry>,
    pub exec_approval_manager: Option<Arc<crate::exec::manager::ExecApprovalManager>>,
    /// Session store handle for the owner-scoped WS event filter (P1 data
    /// isolation, spec §5.4 — `event_visibility::EventVisibilityIndex`).
    /// Probe and legacy wiring can omit the store. Operator-only events still
    /// require the live operator role, and capability frames requiring stored
    /// ownership are withheld. See `connection::event_admission`.
    pub session_store: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    pub(crate) thought_translation:
        Option<Arc<crate::gateway::handlers::thought_translation::TranslationService>>,
    /// Team store handle for the same filter's `team.<id>.*` plane, whose
    /// frames resolve to a TEAM's owner rather than a session's. `None` in
    /// probe/legacy wiring and in any deployment with no team database — those
    /// frames are then denied, not waved through (nothing can publish them
    /// either; see `event_visibility::EventVisibilityIndex::event_admits`).
    pub team_store: Option<Arc<dyn crate::teams::TeamStore>>,
    /// Process-shared run→session / session→owner cache backing the
    /// owner-scoped WS event filter. Always constructed (unlike
    /// `session_store`) — the index itself is cheap and harmless to warm
    /// even when no store is wired to consult it.
    pub event_visibility: Arc<crate::gateway::event_visibility::EventVisibilityIndex>,
}

/// Configuration for the Gateway server
#[derive(Debug, Clone)]
pub struct GatewayConfig {
    /// Maximum number of concurrent connections
    pub max_connections: usize,
    /// Maximum concurrent connections from a single (non-loopback) remote IP.
    /// Bounds preauth slot-exhaustion: a remote peer cannot consume all global
    /// connection slots with sockets that never authenticate. `0` disables the
    /// cap; loopback is always exempt.
    pub max_connections_per_ip: usize,
    /// Connection timeout in seconds
    pub timeout_secs: u64,
    /// How often the server sends a WebSocket Ping frame to each authenticated
    /// peer. Browsers and `tokio-tungstenite` clients auto-reply with Pong, so
    /// this also proves the socket is still alive even when no application
    /// traffic flows.
    pub ping_interval_secs: u64,
    /// If no inbound frame (including the auto-Pong reply) arrives within this
    /// many seconds, the server closes the connection with WS code 1008. Half-
    /// open TCP sockets are otherwise invisible until the next failed write,
    /// which on macOS/Linux can take 2 hours due to default TCP keepalive.
    pub idle_timeout_secs: u64,
    /// Lane concurrency / channel-class priority config. Populated by
    /// the binary from the TOML `[gateway.lane]` block (or defaults).
    pub lane: LaneConfig,
    /// When true, mutating RPCs (Execute / Mutate / System lanes) must
    /// carry an `idempotency_key` in params or are rejected before lane
    /// dispatch. See `GatewayServerConfig::require_idempotency_key`.
    pub require_idempotency_key: bool,
    /// Extra browser origins allowed on the `/ws` upgrade, in addition to the
    /// built-in same-origin rules. Populated by the
    /// binary from the TOML `[gateway] allowed_origins`. Empty (default)
    /// ⇒ only same-origin and same-machine clients may open a WebSocket. See
    /// [`crate::gateway::origin_policy::OriginPolicy`].
    pub allowed_origins: Vec<String>,
    /// Trust every Origin on the `/ws` upgrade (reverse-proxy escape
    /// hatch). Mirrors `GatewayServerConfig::allow_any_origin`.
    pub allow_any_origin: bool,
    /// Trusted-proxy toggle. Mirrors `GatewayServerConfig::trusted_proxy.enabled`.
    pub trusted_proxy_enabled: bool,
    /// Trusted-proxy peer IPs (raw strings; parsed in `build_router`).
    /// Mirrors `GatewayServerConfig::trusted_proxy.trusted_ips`.
    pub trusted_proxy_ips: Vec<String>,
    /// Mirrors `GatewayServerConfig::allow_insecure_remote`.
    pub allow_insecure_remote: bool,
    /// Mirrors `GatewayServerConfig::tls.enabled`.
    pub tls_enabled: bool,
    /// Mirrors `GatewayServerConfig::tls.cert_path`.
    pub tls_cert_path: String,
    /// Mirrors `GatewayServerConfig::tls.key_path`.
    pub tls_key_path: String,
    /// Mirrors `GatewayServerConfig::tls.san`.
    pub tls_san: Vec<String>,
    /// Mirrors `GatewayServerConfig::panel_web_dir`.
    pub panel_web_dir: Option<std::path::PathBuf>,
    /// Mirrors `GatewayServerConfig::panel_web_preview_bookmarks`.
    pub panel_web_preview_bookmarks: bool,
    /// Mirrors `GatewayServerConfig::panel_web_root`.
    pub panel_web_root: bool,
    /// Per-principal RPC rate-limit ceilings. Populated by the binary from
    /// the TOML `[gateway.rate_limit]` block (or the compiled defaults).
    /// RESTART-ONLY: read once here, when the limiter is built.
    pub rate_limit: RateLimitConfig,
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            max_connections: 1000,
            max_connections_per_ip: 64,
            timeout_secs: 300,
            ping_interval_secs: 30,
            idle_timeout_secs: 90,
            allowed_origins: Vec::new(),
            allow_any_origin: false,
            panel_web_dir: None,
            panel_web_preview_bookmarks: false,
            panel_web_root: false,
            trusted_proxy_enabled: false,
            trusted_proxy_ips: vec!["127.0.0.1".to_string(), "::1".to_string()],
            allow_insecure_remote: false,
            tls_enabled: false,
            tls_cert_path: String::new(),
            tls_key_path: String::new(),
            tls_san: Vec::new(),
            lane: LaneConfig::default(),
            require_idempotency_key: false,
            rate_limit: RateLimitConfig::default(),
        }
    }
}

/// Unified Gateway Server
///
/// Serves WebSocket connections at `/ws` and mounts the available HTTP routes,
/// dispatching JSON-RPC 2.0 requests to registered handlers.
///
/// # Example
///
/// ```rust,ignore
/// use alephcore::gateway::GatewayServer;
/// use std::net::SocketAddr;
///
/// #[tokio::main]
/// async fn main() {
///     let addr: SocketAddr = "127.0.0.1:18790".parse().unwrap();
///     let server = GatewayServer::new(addr);
///     server.run().await.unwrap();
/// }
/// ```
pub struct GatewayServer {
    addr: Option<SocketAddr>,
    config: GatewayConfig,
    terminal_source: Option<Arc<TerminalCapabilitySource>>,
    subagents: Option<Arc<super::subagents::SubagentsCapability>>,
    sandbox_owner: Option<Arc<crate::sandbox::provider::SandboxProvider>>,
    handlers: Arc<HandlerRegistry>,
    event_bus: Arc<GatewayEventBus>,
    pub connections: Arc<RwLock<HashMap<String, ConnectionState>>>,
    /// Subscription manager for per-connection event filtering
    subscription_manager: Arc<SubscriptionManager>,
    /// Protocol file watcher for hot-reload (None if watching disabled/failed).
    /// Held for ownership: dropping the Debouncer stops the watcher.
    #[allow(dead_code)]
    protocol_watcher: Option<Debouncer<RecommendedWatcher, RecommendedCache>>,
    /// Presence tracker for connected device awareness
    pub presence: Arc<PresenceTracker>,
    /// Monotonic version tracker for state change detection
    pub state_versions: Arc<StateVersionTracker>,
    /// Per-identity, per-scope sliding window rate limiter
    pub rate_limiter: Arc<RateLimiter>,
    /// Lane-based concurrency control for RPC methods
    pub lane_manager: Arc<LaneManager>,
    /// Idempotency guard for preventing duplicate RPC execution
    pub idempotency_guard: Arc<crate::gateway::idempotency::IdempotencyGuard>,
    /// Permission-based event scope guard
    pub event_scope_guard: Arc<EventScopeGuard>,
    /// Server start time for uptime calculation
    pub start_time: Instant,
    /// Per-process instance identifier (UUID v4). Stable for the lifetime
    /// of this `GatewayServer`; regenerated on every restart.
    pub instance_id: String,
    /// Unix epoch seconds captured at construction. Sibling of `start_time`
    /// in JSON-serializable form.
    pub started_at_unix: i64,
    /// Readiness flag published after all configured listeners bind.
    /// Read by `/ready` HTTP probe.
    pub ready: Arc<AtomicBool>,
    run_slot: Arc<tokio::sync::Mutex<()>>,
    /// Optional A2A server state (set during startup if A2A is enabled)
    a2a_state: Option<Arc<crate::a2a::adapter::server::A2AServerState>>,
    /// Execution adapter for OpenAI-compatible agent completions
    pub execution_adapter: Option<Arc<dyn crate::gateway::execution_adapter::ExecutionAdapter>>,
    /// Agent registry for OpenAI-compatible agent completions
    pub openai_agent_registry: Option<Arc<crate::gateway::agent_instance::AgentRegistry>>,
    /// Model → `HttpProvider` map for passthrough completions
    pub openai_provider_map:
        Arc<HashMap<String, Arc<crate::providers::http_provider::HttpProvider>>>,
    /// Provider configs for /v1/models listing
    pub openai_provider_configs: Vec<(String, crate::config::ProviderConfig)>,
    /// Embedding provider for /v1/embeddings
    pub memory_runtime: Option<Arc<crate::memory::runtime::MemoryRuntime>>,
    /// Phase 5 Orchestrator (flow composition). Populated at boot after
    /// agent registry + session + tool + provider + sandbox are assembled.
    /// Task 10 (Gateway `run_agent_loop` replacement) consumes this.
    pub orchestrator: Option<Arc<crate::orchestrator::Orchestrator>>,
    // Note: the OpenAI-compat bearer token used to live here as an
    // `Option<String>` snapshot taken from `SharedTokenManager` at boot.
    // That snapshot was frozen for the lifetime of the server, so a
    // `gateway.token.rotate` would not revoke the previously issued
    // token for `/v1/*`. The auth path now reads the *current* token
    // through the `api_token` closure injected into `OpenAiApiState`
    // at boot, which captures `SharedTokenManager` directly. Do not
    // reintroduce a snapshot here.
    /// Admin IPC router (Spec C). Mounted under `/v1/admin` when set.
    /// `None` means CLI subcommands routed via `LockOrIpc` will receive
    /// 404 from the server side — the CLI is expected to take the local
    /// lock instead.
    admin_router: Option<Router>,

    /// Live channel webhook mount table, shared with `ChannelRegistry`.
    ///
    /// `build_router()` always registers the one wildcard route over this
    /// table, so the route table does not depend on configuration — that is
    /// what lets a channel started or created after `serve()` become
    /// reachable without a restart. An empty table 404s every webhook path.
    webhook_mounts: Arc<crate::gateway::webhook_receiver::WebhookMountTable>,
    authorization: GatewayAuthorization,
    /// One device selection map shared by RPC discovery and HTTP delivery.
    panel_projects: Option<Arc<crate::gateway::panel_project_context::PanelProjectSelector>>,
    /// Whiteboard canvas store, installed by [`GatewayServer::set_canvas_store`]
    /// — the SAME Arc the `canvas.*` handlers hold (a second instance would
    /// split the per-canvas critical sections in two). `Some` mounts the
    /// capability-gated `/canvas-asset/...` byte route in `build_router`;
    /// `None` (canvas root unavailable / probe constructors) leaves the
    /// Panel on the `canvas.asset.get` base64 fallback.
    canvas_store: Option<Arc<crate::canvas::CanvasStore>>,
    /// The MCP server face, installed by [`GatewayServer::set_mcp_face`]
    /// (boot, when `[mcp_server] enabled` and a tool registry exists).
    /// `Some` mounts `/mcp` in `build_router`; `None` leaves the path to the
    /// SPA fallback. The same `Arc` is process-global via
    /// `mcp_face::install_mcp_face` so lifecycle can broadcast through it.
    mcp_face: Option<Arc<crate::gateway::mcp_face::McpFace>>,
    /// One issuer state owns the store for both RPCs and viewer routes. When
    /// absent the routes are not mounted and issuer RPCs deny generically.
    browser_viewer: Option<(
        Arc<super::handlers::browser_viewer::BrowserViewerIssuerState>,
        browser_viewer_route::RouteBackend,
    )>,
    /// Late-bound slot for the browser live grant store, shared with the
    /// `users.update` deactivation kick so issuer death runs the canonical
    /// whole-grant revoke. Bound by `install_browser_live_runtime`.
    browser_viewer_grants: super::handlers::users::BrowserViewerGrantRevocation,
    /// See [`GatewaySharedState::node_registry`]. `build_router` clones this Arc
    /// into the shared state so both point at the same registry.
    pub node_registry: Arc<crate::cluster::NodeRegistry>,
    /// Shared exec-approval manager (cluster ③). `Some` once boot wires the
    /// canonical instance; `None` in test/probe constructors ⇒ node-approval
    /// routing is inert (the handler refuses `node.approval.request`).
    pub exec_approval_manager: Option<Arc<crate::exec::manager::ExecApprovalManager>>,
    /// Security audit log for remote-connection auth forensics. Installed by
    /// [`GatewayServer::set_audit_log`] and cloned into `GatewaySharedState`.
    /// `None` in test/probe constructors ⇒ auth events go unrecorded.
    audit_log: Option<crate::security::audit::SecurityAuditLog>,
    /// See [`GatewaySharedState::session_store`]. Installed by
    /// [`GatewayServer::set_session_store`].
    session_store: Option<Arc<dyn crate::gateway::session_store::SessionStore>>,
    pub(crate) thought_translation:
        Option<Arc<crate::gateway::handlers::thought_translation::TranslationService>>,
    /// Markdown session store for Phase A storage backend. Installed during
    /// boot if the store can be initialized; `None` means sessions are not
    /// saved as Markdown files.
    markdown_session_store: Option<Arc<crate::memory::store::markdown::MarkdownSessionStore>>,
    /// See [`GatewaySharedState::team_store`]. Installed by
    /// [`GatewayServer::set_team_store`].
    team_store: Option<Arc<dyn crate::teams::TeamStore>>,
    /// See [`GatewaySharedState::event_visibility`]. Always constructed.
    event_visibility: Arc<crate::gateway::event_visibility::EventVisibilityIndex>,
}

impl GatewayServer {
    /// Create a new Gateway server with default configuration
    pub fn new(addr: SocketAddr) -> Self {
        Self::with_config(addr, GatewayConfig::default())
    }

    /// Create a Gateway server with custom configuration.
    pub fn with_config(addr: SocketAddr, config: GatewayConfig) -> Self {
        Self::with_listener_config(Some(addr), config)
    }

    /// Create a server configured to run without a network endpoint.
    pub fn with_desktop_ipc_config(config: GatewayConfig) -> Self {
        Self::with_listener_config(None, config)
    }

    fn with_listener_config(addr: Option<SocketAddr>, config: GatewayConfig) -> Self {
        // Start protocol file watcher for hot-reload
        let protocol_watcher = match ProtocolLoader::start_watching() {
            Ok(watcher) => watcher,
            Err(e) => {
                warn!("Failed to start protocol watcher: {}", e);
                None
            }
        };

        let lane_config = config.lane.clone();
        // The one production site that can honor `[gateway.rate_limit]`:
        // `new` takes no config at all.
        let rate_limit_config = config.rate_limit.clone();

        Self {
            addr,
            config,
            panel_projects: None,
            terminal_source: None,
            subagents: None,
            sandbox_owner: None,
            handlers: Arc::new(HandlerRegistry::new()),
            event_bus: Arc::new(GatewayEventBus::new()),
            connections: Arc::new(RwLock::new(HashMap::new())),
            subscription_manager: Arc::new(SubscriptionManager::new()),
            protocol_watcher,
            presence: Arc::new(PresenceTracker::new()),
            state_versions: Arc::new(StateVersionTracker::new()),
            rate_limiter: Arc::new(RateLimiter::new(rate_limit_config)),
            lane_manager: Arc::new(LaneManager::new(lane_config)),
            idempotency_guard: Arc::new(crate::gateway::idempotency::IdempotencyGuard::new(
                std::time::Duration::from_secs(300), // 5 minute TTL
            )),
            event_scope_guard: Arc::new(EventScopeGuard::default_rules()),
            start_time: Instant::now(),
            instance_id: uuid::Uuid::new_v4().to_string(),
            started_at_unix: chrono::Utc::now().timestamp(),
            ready: Arc::new(AtomicBool::new(false)),
            run_slot: Arc::default(),
            a2a_state: None,
            execution_adapter: None,
            openai_agent_registry: None,
            openai_provider_map: Arc::new(HashMap::new()),
            openai_provider_configs: Vec::new(),
            memory_runtime: None,
            orchestrator: None,
            admin_router: None,
            webhook_mounts: Arc::new(crate::gateway::webhook_receiver::WebhookMountTable::new()),
            authorization: GatewayAuthorization::default(),
            canvas_store: None,
            mcp_face: None,
            browser_viewer: None,
            browser_viewer_grants: Default::default(),
            node_registry: Arc::new(crate::cluster::NodeRegistry::new()),
            exec_approval_manager: None,
            audit_log: None,
            session_store: None,
            thought_translation: None,
            markdown_session_store: None,
            team_store: None,
            event_visibility: Arc::new(
                crate::gateway::event_visibility::EventVisibilityIndex::new(),
            ),
        }
    }

    /// Register terminal RPCs with their shared lifecycle source.
    pub fn register_terminal_handlers(&mut self, source: Arc<TerminalCapabilitySource>) {
        use super::handlers::pty;
        use super::protocol::{JsonRpcRequest, JsonRpcResponse};

        fn terminal_handler<F, Fut>(
            source: &Arc<TerminalCapabilitySource>,
            handler: F,
        ) -> impl Fn(JsonRpcRequest) -> Fut + Send + Sync + 'static
        where
            F: Fn(JsonRpcRequest, Arc<TerminalCapabilitySource>) -> Fut + Send + Sync + 'static,
            Fut: std::future::Future<Output = JsonRpcResponse> + Send + 'static,
        {
            let source = source.clone();
            move |request| handler(request, source.clone())
        }

        let registry: &mut HandlerRegistry = self.handlers_mut();
        registry.register(
            "pty.spawn",
            terminal_handler(&source, pty::handle_spawn_with_source),
        );
        registry.register(
            "pty.input",
            terminal_handler(&source, pty::handle_input_with_source),
        );
        registry.register(
            "pty.attach",
            terminal_handler(&source, pty::handle_attach_with_source),
        );
        registry.register(
            "pty.history",
            terminal_handler(&source, pty::handle_history_with_source),
        );
        registry.register(
            "pty.resize",
            terminal_handler(&source, pty::handle_resize_with_source),
        );
        registry.register(
            "pty.close",
            terminal_handler(&source, pty::handle_close_with_source),
        );
        registry.register(
            "pty.list",
            terminal_handler(&source, pty::handle_list_with_source),
        );
        self.terminal_source = Some(source);
    }

    pub fn install_sandbox_provider(
        &mut self,
        owner: Arc<crate::sandbox::provider::SandboxProvider>,
    ) {
        self.sandbox_owner = Some(owner);
    }

    pub fn observe_terminal_for_groups(&self, group: &Arc<crate::capability::group::GroupRuntime>) {
        if let Some(source) = &self.terminal_source {
            match source.boot_terminal(self.event_bus.clone()) {
                Ok(()) => group.observe_terminal(),
                Err(error) => tracing::warn!(%error, "terminal lifecycle mount failed"),
            }
        }
    }
    /// Register the explicit application reload through the server's terminal source.
    pub fn register_config_reload_handler(
        &mut self,
        watcher: Arc<super::hot_reload::ConfigWatcher>,
        config: Arc<RwLock<crate::Config>>,
    ) {
        self.register_config_reload_handler_with_channels(watcher, config, None);
    }

    pub fn register_config_reload_handler_with_channels(
        &mut self,
        watcher: Arc<super::hot_reload::ConfigWatcher>,
        config: Arc<RwLock<crate::Config>>,
        channels: Option<Arc<super::channel_registry::ChannelRegistry>>,
    ) {
        self.register_config_reload_handler_with_sources(watcher, config, channels, None, None);
    }

    pub fn set_subagents(&mut self, capability: Arc<super::subagents::SubagentsCapability>) {
        self.subagents = Some(capability);
    }

    pub fn subagents(&self) -> Option<Arc<super::subagents::SubagentsCapability>> {
        self.subagents.clone()
    }

    pub fn register_config_reload_handler_with_sources(
        &mut self,
        watcher: Arc<super::hot_reload::ConfigWatcher>,
        config: Arc<RwLock<crate::Config>>,
        channels: Option<Arc<super::channel_registry::ChannelRegistry>>,
        browser: Option<Arc<crate::capability::browser_source::BrowserCapabilitySource>>,
        mcp_provider: Option<super::mcp_provider::McpProviderRuntime>,
    ) {
        self.register_config_reload_handler_with_patcher(
            watcher,
            config,
            channels,
            browser,
            mcp_provider,
            None,
        );
    }

    pub fn register_config_reload_handler_with_patcher(
        &mut self,
        watcher: Arc<super::hot_reload::ConfigWatcher>,
        config: Arc<RwLock<crate::Config>>,
        channels: Option<Arc<super::channel_registry::ChannelRegistry>>,
        browser: Option<Arc<crate::capability::browser_source::BrowserCapabilitySource>>,
        mcp_provider: Option<super::mcp_provider::McpProviderRuntime>,
        patcher: Option<Arc<crate::ConfigPatcher>>,
    ) {
        let bus = self.event_bus.clone();
        let source = self.terminal_source.clone();
        let memory_runtime = self.memory_runtime.clone();
        let subagents = self.subagents.clone();
        let sandbox_owner = self.sandbox_owner.clone();
        self.handlers_mut()
            .register("config.reload", move |request| {
                super::handlers::config::reload_with_sources(
                    request,
                    watcher.clone(),
                    config.clone(),
                    bus.clone(),
                    source.clone(),
                    browser.clone(),
                    mcp_provider.clone(),
                    channels.clone(),
                    memory_runtime.clone(),
                    subagents.clone(),
                    sandbox_owner.clone(),
                    patcher.clone(),
                )
            });
    }

    /// Register config patches through the shared patcher and server event bus.
    pub fn register_config_patch_handler(
        &mut self,
        patcher: Arc<crate::ConfigPatcher>,
        vault: Arc<super::security::SharedTokenManager>,
    ) {
        let settings_patcher = patcher.clone();
        self.handlers_mut()
            .register("capabilities.settings.list", move |request| {
                super::handlers::capability_settings::list(request, settings_patcher.clone())
            });
        let settings_patcher = patcher.clone();
        let settings_bus = self.event_bus.clone();
        self.handlers_mut()
            .register("capabilities.settings.set", move |request| {
                super::handlers::capability_settings::set(
                    request,
                    settings_patcher.clone(),
                    settings_bus.clone(),
                )
            });
        let bus = self.event_bus.clone();
        self.handlers_mut()
            .register("config.patch", move |request| {
                super::handlers::config::handle_patch_config(
                    request,
                    patcher.clone(),
                    bus.clone(),
                    vault.clone(),
                )
            });
    }

    /// Get a reference to the subscription manager
    #[must_use]
    pub const fn subscription_manager(&self) -> &Arc<SubscriptionManager> {
        &self.subscription_manager
    }

    /// Get a reference to the handler registry for registering custom handlers
    #[must_use]
    pub const fn handlers(&self) -> &Arc<HandlerRegistry> {
        &self.handlers
    }

    /// Get a mutable reference to the handler registry
    ///
    /// # Panics — boot-phase-only API
    ///
    /// `Arc::get_mut` succeeds only while THIS server holds the sole strong
    /// reference to the registry. It panics (via `unreachable!`) the moment
    /// the registry has been cloned anywhere — e.g. into a middleware chain,
    /// a handler context, or a spawned task. Call ONLY during server setup,
    /// before `run()` and before any clone of [`Self::handlers`] escapes.
    /// A panic here is a startup-ordering bug in the boot sequence, not a
    /// runtime condition to handle: if you see it in the field, some code
    /// cloned the registry before the last `handlers_mut` call finished.
    pub fn handlers_mut(&mut self) -> &mut HandlerRegistry {
        debug_assert!(
            Arc::strong_count(&self.handlers) == 1,
            "handlers_mut called while the registry is shared — this is a boot-ordering bug"
        );
        Arc::get_mut(&mut self.handlers)
            .unwrap_or_else(|| unreachable!("Cannot modify handlers after server is running"))
    }

    /// Get a reference to the event bus for publishing events
    #[must_use]
    pub const fn event_bus(&self) -> &Arc<GatewayEventBus> {
        &self.event_bus
    }

    /// Set the A2A server state (enables A2A routes in `build_router`)
    pub fn set_a2a_state(&mut self, state: Arc<crate::a2a::adapter::server::A2AServerState>) {
        self.a2a_state = Some(state);
    }

    /// Mount the Spec C admin IPC router under `/v1/admin` in `build_router`.
    /// Idempotent — replaces any previously set admin router.
    pub fn set_admin_router(&mut self, router: Router) {
        self.admin_router = Some(router);
    }

    /// Serve channel webhook ingestion from `table`.
    ///
    /// Idempotent. Call order does not matter: the table is shared state, not
    /// a snapshot, so mounts added before or after this call are both served.
    pub fn set_webhook_mounts(
        &mut self,
        table: Arc<crate::gateway::webhook_receiver::WebhookMountTable>,
    ) {
        self.webhook_mounts = table;
    }

    /// Install the `SharedTokenManager` (vault handle). Also publishes the
    /// process-global (`SharedTokenManager::set_global`) that vault
    /// consumers resolve outside the request path.
    pub fn set_shared_token_manager(&mut self, manager: Arc<SharedTokenManager>) {
        SharedTokenManager::set_global(manager.clone());
        self.authorization.shared_token = Some(manager);
    }

    /// Install the device credential manager and its authoritative store
    /// before publishing handlers that capture the authorization service.
    pub fn set_device_token_manager(
        &mut self,
        manager: Arc<crate::gateway::security::DeviceTokenManager>,
    ) {
        self.panel_projects = Some(Arc::new(
            crate::gateway::panel_project_context::PanelProjectSelector::new(
                crate::projects::ProjectStore::shared(),
                manager.store().clone(),
            ),
        ));
        self.authorization.store = Some(manager.store().clone());
        self.authorization.devices = Some(manager);
    }

    /// Install the `SecurityStore` so the WS node connect/disconnect paths
    /// can stamp enrolled-node `last_seen_at` (offline fleet view honesty).
    pub fn set_security_store(&mut self, store: Arc<crate::gateway::security::SecurityStore>) {
        self.authorization.store = Some(store);
    }

    pub fn authorization(&self) -> &GatewayAuthorization {
        &self.authorization
    }

    /// Install the whiteboard `CanvasStore` (enables the `/canvas-asset/...`
    /// byte route in `build_router`). Pass the same Arc the `canvas.*` RPC
    /// handlers were registered with — one instance owns the per-canvas
    /// locks and the event bus.
    pub fn set_canvas_store(&mut self, store: Arc<crate::canvas::CanvasStore>) {
        self.canvas_store = Some(store);
    }

    /// Install the MCP server face (mounts `/mcp` in `build_router`). Pass the
    /// same `Arc` that `mcp_face::install_mcp_face` holds.
    /// Handle the deactivation kick holds so user deactivation revokes that
    /// user's browser live viewer grants. Inert until the runtime installs.
    pub fn browser_viewer_grant_revocation(
        &self,
    ) -> super::handlers::users::BrowserViewerGrantRevocation {
        self.browser_viewer_grants.clone()
    }

    pub fn set_mcp_face(&mut self, face: Arc<crate::gateway::mcp_face::McpFace>) {
        self.mcp_face = Some(face);
    }

    /// Install the backend together with its server-owned issuer state. Only
    /// [`GatewayServer::install_browser_live_runtime`] calls this, passing the
    /// runtime's lifecycle-backed issuer and an explicit configured origin. There is
    /// no default store, guessed localhost origin, or caller-derived authority.
    pub(crate) fn set_browser_viewer_backend(
        &mut self,
        backend: impl Into<browser_viewer_route::RouteBackend>,
        issuer: Arc<super::handlers::browser_viewer::BrowserViewerIssuerState>,
    ) {
        self.browser_viewer = Some((issuer, backend.into()));
        // Register only after installation; also replaces an earlier denying
        // registration if the builder ran before backend initialization.
        self.register_browser_viewer_handlers();
    }

    /// Builder seam: missing browser backend/registry/origin is a generic
    /// denial, not an alternate default store or a half-open route.
    pub fn register_browser_viewer_handlers(&mut self) {
        let state = self
            .browser_viewer
            .as_ref()
            .map(|(issuer, _)| issuer.clone());
        super::handlers::browser_viewer::register(self.handlers_mut(), state);
        self.register_design_preview();
    }

    /// "Is an operator surface connected?" for the MCP face's attendance
    /// decision: any connection past its `connect` handshake whose resolved
    /// role is operator. Reads the live table on every call — a Panel that
    /// closes between two MCP calls flips the next call to unattended.
    pub fn operator_presence_probe(&self) -> crate::gateway::mcp_face::OperatorPresence {
        let connections = self.connections.clone();
        Arc::new(move || {
            let connections = connections.clone();
            Box::pin(async move {
                connections.read().await.values().any(|c| {
                    !c.first_message
                        && crate::tools::turn_context::role_is_operator(Some(
                            c.caller_role.as_str(),
                        ))
                })
            })
        })
    }

    /// Install the `SecurityAuditLog` so the WS auth path records a forensic
    /// trail of remote-connection auth failures and flood-guard closes. Fed by
    /// a dedicated drain (see the start command); `None` leaves auth events
    /// unrecorded, matching pre-wiring behavior.
    pub fn set_audit_log(&mut self, log: crate::security::audit::SecurityAuditLog) {
        self.audit_log = Some(log);
    }

    /// A clone of the installed `SecurityAuditLog`, for boot-time wiring
    /// that hands a *handler* its own sender rather than reading it off the
    /// connection (`trace.list` / `trace.get` record cross-user content reads
    /// — see `handlers::trace_replay`). `None` before
    /// [`GatewayServer::set_audit_log`] runs and in test/probe constructors,
    /// which is why any registration that wants it must be ordered after the
    /// setter; the trace registration says so at its own call site.
    #[must_use]
    pub fn audit_log(&self) -> Option<crate::security::audit::SecurityAuditLog> {
        self.audit_log.clone()
    }

    /// Install the `SessionStore` so the WS event-delivery loop can resolve
    /// session ownership for the owner-scoped event filter (P1 data
    /// isolation, spec §5.4 — `event_visibility::EventVisibilityIndex`).
    /// `None` (unset) skips that 4th filter term entirely, matching pre-P1
    /// delivery behavior — the same zero-change guarantee every other
    /// `Option<Arc<...>>` dependency on this struct provides.
    pub fn set_session_store(
        &mut self,
        store: Arc<dyn crate::gateway::session_store::SessionStore>,
    ) {
        self.session_store = Some(Arc::clone(&store));
        self.register_capability_ui_handlers(store);
    }

    fn register_capability_ui_handlers(
        &mut self,
        session_store: Arc<dyn crate::gateway::session_store::SessionStore>,
    ) {
        let event_bus = Arc::clone(&self.event_bus);
        let attach_store = Arc::clone(&session_store);
        self.handlers_mut().register("capabilities.ui.attach", move |request| {
            let store = Arc::clone(&attach_store);
            let bus = Arc::clone(&event_bus);
            async move { crate::gateway::capability_ui::handle_attach(request, store, bus).await }
        });
        // `capabilities.ui.invoke` is the effect half of the capability-UI
        // surface: after `capabilities.ui.attach` delivered a surface, the
        // client that holds it calls back here to actuate an affordance. The
        // expected first-party caller is the UI client bound to that
        // connection (the Panel's capability-UI host / an ACP client) — the
        // Rust core never invokes its own gateway RPC. No first-party client
        // sends this method yet, so the arm below is the contract, not a live
        // path: authorization is already wired on the server side
        // (`method_census` Class::Open, `method_visibility` KeyChecked, and the
        // per-connection lane/idempotency handling in
        // `server/connection/dispatch.rs` + `acknowledged_effects.rs`), and
        // the handler fails closed (SERVICE_UNAVAILABLE) when no projection
        // host is mounted. Keep the registration until that client lands —
        // deleting it would turn every such call into a bare Method-not-found
        // and silently drop the capability-UI effect path.
        self.handlers_mut().register(
            "capabilities.ui.invoke",
            crate::gateway::capability_ui::handle_invoke,
        );
        self.handlers_mut().register(
            "capabilities.ui.ack",
            crate::gateway::capability_ui::handle_ack,
        );
        self.handlers_mut().register(
            "capabilities.ui.submit_input",
            crate::gateway::capability_ui::handle_submit_input,
        );
        self.handlers_mut().register(
            "capabilities.ui.detach",
            crate::gateway::capability_ui::handle_detach,
        );
    }

    /// Install the `TeamStore` so the WS event-delivery loop can resolve the
    /// OWNER of a `team.<id>.*` frame — the raw-string event plane that carries
    /// team chat bodies and has no `GatewayEventFrame` variant behind it (see
    /// `event_visibility`'s module doc). Pass the same ownership-scoped handle
    /// every other consumer receives (`builder::agent_init::coord_stores`);
    /// leaving it unset denies those frames rather than broadcasting them.
    pub fn set_team_store(&mut self, store: Arc<dyn crate::teams::TeamStore>) {
        self.team_store = Some(store);
    }

    /// Install the Markdown session store for Phase A storage backend.
    /// Called during boot after successful store initialization.
    pub fn set_markdown_session_store(
        &mut self,
        store: Arc<crate::memory::store::markdown::MarkdownSessionStore>,
    ) {
        self.markdown_session_store = Some(store);
    }

    /// The event-plane ownership cache (P1 data isolation, spec §5.4 —
    /// `event_visibility::EventVisibilityIndex`). Always constructed (see the
    /// field doc); exposed so a handler that REWRITES a cached session's
    /// `(owner_user_id, scope_id)` pair — today only
    /// `handlers::projects_channel::handle_bind`'s rescope — can invalidate
    /// the cache after its write commits, instead of the cache silently
    /// serving the pre-rewrite pair until FIFO eviction.
    #[must_use]
    pub const fn event_visibility(
        &self,
    ) -> &Arc<crate::gateway::event_visibility::EventVisibilityIndex> {
        &self.event_visibility
    }

    /// Get the current number of active connections
    pub async fn connection_count(&self) -> usize {
        self.connections.read().await.len()
    }

    /// Build the Gateway HTTP and WebSocket router.
    /// WebSocket connections are handled at `/ws`, everything else serves the Panel UI.
    pub fn build_router(&self) -> Router {
        self.router_from_shared(self.build_shared_state())
    }

    fn build_shared_state(&self) -> Arc<GatewaySharedState> {
        // Build the middleware chain ONCE here (cloned per connection) rather
        // than per-connection, so the global request-state registry is
        // installed a single time and its counters accumulate across
        // connections instead of resetting on every connect.
        let middleware_chain =
            MiddlewareChain::new(self.handlers.clone(), self.rate_limiter.clone())
                .with_panel_projects(self.panel_projects.clone());

        if let Some(source) = &self.terminal_source {
            match source.boot_terminal(self.event_bus.clone()) {
                Ok(()) => {
                    if let Some(manager) = source.manager() {
                        self.event_visibility.bind_terminal(manager);
                    }
                }
                Err(error) => tracing::warn!(%error, "terminal lifecycle mount failed"),
            }
        }

        Arc::new(GatewaySharedState {
            handlers: self.handlers.clone(),
            event_bus: self.event_bus.clone(),
            connections: self.connections.clone(),
            subscription_manager: self.subscription_manager.clone(),
            max_connections: self.config.max_connections,
            max_connections_per_ip: self.config.max_connections_per_ip,
            presence: self.presence.clone(),
            state_versions: self.state_versions.clone(),
            rate_limiter: self.rate_limiter.clone(),
            lane_manager: self.lane_manager.clone(),
            idempotency_guard: self.idempotency_guard.clone(),
            event_scope_guard: self.event_scope_guard.clone(),
            audit_log: self.audit_log.clone(),
            trusted_proxy_enabled: self.config.trusted_proxy_enabled,
            trusted_proxy_ips: handler::parse_trusted_ips(&self.config.trusted_proxy_ips),
            allow_insecure_remote: self.config.allow_insecure_remote,
            tls_enabled: self.config.tls_enabled,
            ready: self.ready.clone(),
            instance_id: self.instance_id.clone(),
            started_at_unix: self.started_at_unix,
            ping_interval_secs: self.config.ping_interval_secs,
            idle_timeout_secs: self.config.idle_timeout_secs,
            require_idempotency_key: self.config.require_idempotency_key,
            authorization: self.authorization.clone(),
            shared_token_mgr: self.authorization.shared_token.clone(),
            device_token_mgr: self.authorization.devices.clone(),
            security_store: self.authorization.store.clone(),
            middleware_chain,
            origin_policy: Arc::new(if self.config.allow_any_origin {
                crate::gateway::origin_policy::OriginPolicy::allow_any()
            } else {
                crate::gateway::origin_policy::OriginPolicy::new(
                    self.config.allowed_origins.clone(),
                )
            }),
            node_registry: self.node_registry.clone(),
            exec_approval_manager: self.exec_approval_manager.clone(),
            thought_translation: self.thought_translation.clone(),
            session_store: self.session_store.clone(),
            team_store: self.team_store.clone(),
            event_visibility: self.event_visibility.clone(),
        })
    }

    fn router_from_shared(&self, shared: Arc<GatewaySharedState>) -> Router {
        // OpenAI-compatible API routes (/v1/models, /v1/health, /v1/chat/completions)
        let openai_state = Arc::new(OpenAiApiState {
            server_id: self.addr.map_or_else(
                || format!("aleph-{}", self.instance_id),
                |addr| format!("aleph-{addr}"),
            ),
            // Live read of the current bearer token from SharedTokenManager.
            // Using a closure (rather than a snapshot `Option<String>`)
            // means `SharedTokenManager::rotate` immediately revokes the
            // previously issued token — previously the snapshot was taken
            // at boot and `/v1/*` would accept the rotated-out token
            // indefinitely.
            api_token: {
                let authorization = self.authorization.clone();
                Arc::new(move || authorization.current_token())
                    as Arc<dyn Fn() -> Option<String> + Send + Sync>
            },
            execution_adapter: self.execution_adapter.clone(),
            provider_map: self.openai_provider_map.clone(),
            agent_registry: self.openai_agent_registry.clone(),
            provider_configs: Arc::new(self.openai_provider_configs.clone()),
            created_at: std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs(),
            memory_runtime: self.memory_runtime.clone(),
        });
        let openai = openai_routes(openai_state);

        // Capability-gated artifact bytes carry their own transport, origin and rate-limit guards.
        let artifacts = match crate::artifacts::ArtifactStore::default_root() {
            Ok(root) => Some(artifact_route::artifact_routes(Arc::new(
                artifact_route::ArtifactRouteState::new(
                    Arc::new(crate::artifacts::ArtifactStore::new(root)),
                    shared.origin_policy.clone(),
                    shared.trusted_proxy_enabled,
                    shared.trusted_proxy_ips.clone(),
                    shared.allow_insecure_remote,
                    shared.tls_enabled,
                ),
            ))),
            Err(e) => {
                // Not fatal: the Panel simply has no artifact bytes to show.
                warn!(error = %e, "artifact byte route not mounted");
                None
            }
        };

        // Canvas asset delivery requires the shared Core store and its own ingress guards.
        let canvas_assets = self.canvas_store.as_ref().map(|store| {
            canvas_asset_route::canvas_asset_routes(Arc::new(
                canvas_asset_route::CanvasAssetRouteState::new(
                    store.clone(),
                    shared.origin_policy.clone(),
                    shared.trusted_proxy_enabled,
                    shared.trusted_proxy_ips.clone(),
                    shared.allow_insecure_remote,
                    shared.tls_enabled,
                ),
            ))
        });

        // Session attachment download route. Mounted only when a Markdown
        // session store exists; absent store means the route is not mounted.
        let attachments = self.markdown_session_store.as_ref().map(|store| {
            attachment_route::attachment_routes(Arc::new(attachment_route::AttachmentRouteState {
                store: store.clone(),
                gateway_store: self
                    .session_store
                    .clone()
                    .expect("session store must be installed before attachment routes"),
                authorization: self.authorization.clone(),
                trusted_proxy_enabled: shared.trusted_proxy_enabled,
                trusted_proxy_ips: shared.trusted_proxy_ips.clone(),
            }))
        });

        let mut router = Router::new()
            .route("/ws", get(connection::ws_upgrade_handler))
            .route("/health", get(probe::handle_health))
            .route("/ready", get(probe::handle_ready))
            .route("/metrics", get(metrics_endpoint::handle_metrics))
            .with_state(shared.clone())
            .merge(openai);

        // Panel assets are a separate authenticated HTTP ingress. Mount even
        // before a Core manager is available; absence refuses instead of SPA HTML.
        router = router.merge(panel_asset_route::panel_asset_routes(
            self.authorization.devices.as_ref().map(|_| {
                panel_asset_route::production_state(
                    self.authorization.clone(),
                    shared.origin_policy.clone(),
                    shared.trusted_proxy_enabled,
                    shared.trusted_proxy_ips.clone(),
                    shared.allow_insecure_remote,
                    shared.tls_enabled,
                    self.panel_projects.clone(),
                )
            }),
        ));

        if let Some(artifacts) = artifacts {
            router = router.merge(artifacts);
        }

        if let Some(canvas_assets) = canvas_assets {
            router = router.merge(canvas_assets);
        }

        if let Some(attachments) = attachments {
            router = router.merge(attachments);
        }

        // r4 capability-limited browser viewer (`/viewer/browser/...`). Its
        // own transport / origin guards, like the artifact and canvas routes;
        // mounted only when boot installed the backend (fail-closed: absent,
        // never open).
        if let Some((issuer, backend)) = &self.browser_viewer {
            router = router.merge(browser_viewer_route::browser_viewer_routes(Arc::new(
                browser_viewer_route::BrowserViewerRouteState::new(
                    issuer.grants.clone(),
                    backend.clone(),
                    shared.origin_policy.clone(),
                    shared.trusted_proxy_enabled,
                    shared.trusted_proxy_ips.clone(),
                    shared.allow_insecure_remote,
                    shared.tls_enabled,
                ),
            )));
        }

        // MCP server face (`/mcp`, spec §3.7). A real route so the SPA
        // fallback never answers it; its own copy of the transport / origin
        // guards, like the artifact and canvas routes. Needs the two auth
        // handles the `connect` rules read — without them the route is not
        // mounted rather than mounted open.
        match (
            &self.mcp_face,
            &self.authorization.devices,
            &self.authorization.store,
        ) {
            (Some(face), Some(_), Some(_)) => {
                let authorization = self.authorization.clone();
                let mcp = crate::gateway::mcp_face::http::mcp_routes(Arc::new(
                    crate::gateway::mcp_face::http::McpRouteState::new(
                        face.clone(),
                        shared.origin_policy.clone(),
                        shared.trusted_proxy_enabled,
                        shared.trusted_proxy_ips.clone(),
                        shared.allow_insecure_remote,
                        shared.tls_enabled,
                        Arc::new(move |headers, client| {
                            authorization.mcp_identity(headers, client)
                        }),
                    ),
                ));
                router = router.merge(mcp);
            }
            (Some(_), _, _) => {
                warn!("mcp face installed but the device-token manager or security store is missing; /mcp not mounted");
            }
            _ => {}
        }

        // Merge A2A routes if the subsystem is enabled
        if let Some(a2a_state) = &self.a2a_state {
            let a2a = crate::a2a::adapter::server::a2a_routes(a2a_state.clone());
            router = router.merge(a2a);
        }

        // Spec C: mount admin IPC router under /v1/admin if configured.
        if let Some(admin) = self.admin_router.clone() {
            router = router.nest("/v1/admin", admin);
        }

        // Channel webhook ingestion. One constant route over the shared mount
        // table; auth is per-handler HMAC, the same posture as /metrics and
        // /a2a — see the design spec.
        router = router.merge(crate::gateway::webhook_receiver::WebhookReceiver::router(
            self.webhook_mounts.clone(),
        ));

        router.layer(SecurityHeadersLayer::new())
    }

    fn spawn_background_tasks(
        &self,
        stop: CancellationToken,
        run_slot: ServingSlot,
    ) -> JoinSet<()> {
        let mut tasks = JoinSet::new();
        let prune_interval = Duration::from_secs(60);

        let rl = self.rate_limiter.clone();
        spawn_maintenance_worker(&mut tasks, &stop, &run_slot, prune_interval, move || {
            rl.prune_stale(Duration::from_secs(300));
        });

        let ig = self.idempotency_guard.clone();
        spawn_maintenance_worker(&mut tasks, &stop, &run_slot, prune_interval, move || {
            let pruned = ig.prune();
            if pruned > 0 {
                debug!("Pruned {} expired idempotency entries", pruned);
            }
        });

        spawn_maintenance_worker(&mut tasks, &stop, &run_slot, prune_interval, || {
            // Resolve the registry on each tick so this worker sees the installed chain.
            let Some(reg) = crate::gateway::middleware::request_state::get_global_registry() else {
                return;
            };
            // Age settled entries without changing cumulative request metrics.
            let pruned = reg.cleanup(300_000);
            if pruned > 0 {
                debug!("Pruned {} settled request-state entries", pruned);
            }
        });

        let eb = self.event_bus.clone();
        let sv = self.state_versions.clone();
        let pr = self.presence.clone();
        let st = self.start_time;
        spawn_maintenance_worker(
            &mut tasks,
            &stop,
            &run_slot,
            Duration::from_secs(10),
            move || {
                let _ = eb.publish_json(&TopicEvent::new(
                    "system.tick",
                    serde_json::json!({
                        "ts": chrono::Utc::now().timestamp_millis(),
                        "state_version": sv.snapshot(),
                        "connections": pr.count(),
                        "uptime_ms": st.elapsed().as_millis() as u64,
                    }),
                ));
            },
        );
        tasks
    }

    /// Refuse to boot if the gateway would serve plaintext to the network, and
    /// — for the binds that *do* pass — say so once, out loud.
    ///
    /// Two independent verdicts, deliberately evaluated in this order:
    /// [`insecure_exposure_refused`] answers *"are the bytes readable"*,
    /// [`network_exposure_warning`] answers *"who can open the socket at all"*.
    /// A TLS-enabled LAN bind clears the first and still earns the second —
    /// encryption is not reachability, and the operator handing out a credential
    /// is handing out full operator authority.
    fn check_network_exposure(&self, addr: SocketAddr) -> Result<(), GatewayError> {
        if let Some(msg) = insecure_exposure_refused(
            addr.ip().is_loopback(),
            self.config.tls_enabled,
            self.config.trusted_proxy_enabled,
            self.config.allow_insecure_remote,
        ) {
            return Err(GatewayError::ConnectionError(msg));
        }
        if let Some(msg) = network_exposure_warning(
            &addr,
            self.config.tls_enabled,
            self.config.trusted_proxy_enabled,
            self.config.allow_insecure_remote,
        ) {
            warn!("{msg}");
        }
        Ok(())
    }

    fn network_router(
        &self,
        state: Arc<GatewaySharedState>,
        stop: tokio_util::sync::CancellationToken,
        native_tls: bool,
        listen_addr: SocketAddr,
    ) -> Router {
        let router = self.router_from_shared(state.clone());
        let plaintext_loopback =
            (!native_tls && !state.trusted_proxy_enabled && listen_addr.ip().is_loopback())
                .then_some(listen_addr);
        if native_tls
            || ((state.trusted_proxy_enabled || plaintext_loopback.is_some())
                && connection::web_v1::panel_assets_available(self.config.panel_web_dir.as_deref()))
        {
            router.merge(connection::web_v1::routes(
                state,
                stop,
                native_tls,
                plaintext_loopback,
                self.config.panel_web_dir.as_deref(),
                self.config.panel_web_preview_bookmarks,
                self.config.panel_web_root,
            ))
        } else {
            router
        }
    }

    /// Run the Gateway server until serving ends or the future is dropped.
    pub async fn run(&self) -> Result<(), GatewayError> {
        let (_stop, shutdown) = oneshot::channel();
        self.run_until_shutdown(shutdown).await
    }

    /// Run the server with graceful shutdown support.
    pub async fn run_until_shutdown(
        &self,
        shutdown: oneshot::Receiver<()>,
    ) -> Result<(), GatewayError> {
        self.run_with_desktop_ipc(shutdown, None).await
    }

    /// Serve the network routes and an explicitly enabled Desktop IPC endpoint.
    pub async fn run_with_desktop_ipc(
        &self,
        shutdown: oneshot::Receiver<()>,
        endpoint: Option<&Path>,
    ) -> Result<(), GatewayError> {
        self.run_with_desktop_ipc_ready(GatewayRunControl::legacy(shutdown), endpoint)
            .await
    }

    /// Serve the network and optionally Desktop IPC. Report actual bound endpoints.
    pub async fn run_with_desktop_ipc_ready(
        &self,
        control: GatewayRunControl,
        endpoint: Option<&Path>,
    ) -> Result<(), GatewayError> {
        let listeners = endpoint.map_or(GatewayListeners::Network, GatewayListeners::Dual);
        self.serve_listeners(control, listeners).await
    }

    /// Run the selected listeners. Native desktop launches can supply a managed network owner.
    pub async fn serve_listeners(
        &self,
        mut control: GatewayRunControl,
        listeners: GatewayListeners<'_>,
    ) -> Result<(), GatewayError> {
        let (network_enabled, endpoint) = match listeners {
            GatewayListeners::Network => (true, None),
            GatewayListeners::Dual(path) => (true, Some(path)),
            GatewayListeners::DesktopIpc(path) => (false, Some(path)),
        };
        if endpoint.is_some() && !aleph_client::local_ipc::AVAILABLE {
            return Err(GatewayError::ConnectionError(
                "Desktop IPC is unavailable on this platform".into(),
            ));
        }
        let run_slot = Arc::new(
            self.run_slot
                .clone()
                .try_lock_owned()
                .map_err(|_| GatewayError::ConnectionError("Gateway is already running".into()))?,
        );
        let managed = control.managed_network.take();
        let network_enabled = network_enabled && managed.is_none();
        let socket = tokio::select! {
            biased;
            _ = &mut control.shutdown => return Ok(()),
            result = async {
                if network_enabled {
                    network_listener::NetworkSocket::bind(self).await.map(Some)
                } else {
                    Ok(None)
                }
            } => result?,
        };
        #[cfg(any(unix, windows))]
        let local = endpoint
            .map(connection::local_ipc::bind)
            .transpose()
            .map_err(|error| {
                GatewayError::ConnectionError(format!("Desktop IPC bind failed: {error}"))
            })?;
        #[cfg(not(any(unix, windows)))]
        let _ = endpoint;

        let stop = CancellationToken::new();
        let handle = axum_server::Handle::new();
        let state = self.build_shared_state();
        let network_state = state.clone();
        let network_connections = network_listener::NetworkConnections::default();
        let network = async {
            match socket {
                Some(socket) => {
                    socket.announce(socket.local_addr()?);
                    socket
                        .serve(
                            self,
                            network_state,
                            network_connections.clone(),
                            handle.clone(),
                        )
                        .await
                }
                None => Ok(()),
            }
        };
        tokio::pin!(network);
        let managed = managed
            .map(|(access, dir)| {
                let endpoint = endpoint.ok_or_else(|| {
                    GatewayError::ConnectionError(
                        "A live network listener requires Desktop IPC".into(),
                    )
                })?;
                let dir = dir.ok_or_else(|| {
                    GatewayError::ConnectionError(
                        "Desktop IPC requires a data directory for endpoint discovery".into(),
                    )
                })?;
                let discovery = network_listener::DesktopDiscovery::publish_ipc(
                    dir,
                    endpoint,
                    &self.instance_id,
                    self.config.tls_enabled,
                )
                .map_err(|error| {
                    GatewayError::ConnectionError(format!(
                        "Desktop IPC discovery publication failed: {error}"
                    ))
                })?;
                Ok::<_, GatewayError>((access, discovery))
            })
            .transpose()?;
        let discovery_owned = managed.is_some();
        let owner_state = state.clone();
        let owner_stop = stop.clone();
        let owner = async {
            if let Some((access, discovery)) = managed {
                network_listener::run(self, owner_state, &owner_stop, access, discovery).await;
            }
        };
        tokio::pin!(owner);
        let mut run = ServingRun {
            readiness: ServingReadiness {
                ready: self.ready.clone(),
                startup_withdrawn: control
                    .readiness
                    .as_ref()
                    .map(|readiness| readiness.withdrawn.clone()),
            },
            stop: stop.clone(),
            handle: handle.clone(),
            maintenance: JoinSet::new(),
        };
        // Watch listening before polling serve so a newly bound socket returns to the shutdown check.
        let addr = if network_enabled {
            let addr = tokio::select! {
                biased;
                _ = &mut control.shutdown => return Ok(()),
                addr = handle.listening() => addr,
                result = &mut network => return result,
            };
            if addr.is_none() {
                return network.await;
            }
            addr
        } else {
            None
        };
        #[cfg(test)]
        if let Some(before_commit) = control.before_ready_commit.take() {
            let (resume, resumed) = oneshot::channel();
            let _ = before_commit.send((addr, resume));
            let _ = resumed.await;
        }
        if !control.commit_readiness(&run.readiness.ready, addr, endpoint, discovery_owned) {
            return Ok(());
        }

        let legacy_advertisement = addr
            .filter(|_| control.advertise_network)
            .and_then(network_listener::advertise);
        run.maintenance = self.spawn_background_tasks(stop.clone(), run_slot.clone());
        let (ipc_exited, ipc_exit) = oneshot::channel::<()>();
        #[cfg(any(unix, windows))]
        let ipc_task = local.map(|listener| {
            let stop = stop.child_token();
            #[cfg(test)]
            if let Some(ipc_stop) = control.ipc_stop.take() {
                let _ = ipc_stop.send(stop.clone());
            }
            let exit = connection::local_ipc::ListenerExit::new(run.readiness.clone(), ipc_exited);
            let run_slot = run_slot.clone();
            tokio::spawn(async move {
                // Keep exclusive ownership until admitted peers finish cleanup after outer drop.
                let _run_slot = run_slot;
                connection::local_ipc::serve(listener, state, stop, exit).await
            })
        });
        #[cfg(not(any(unix, windows)))]
        let ipc_task: Option<JoinHandle<std::io::Result<()>>> = {
            drop(ipc_exited);
            None
        };

        if let Some(endpoint) = endpoint {
            info!(path = %endpoint.display(), "Desktop IPC listening");
        }

        let (network_result, ipc_exited_first) = tokio::select! {
            biased;
            _ = &mut control.shutdown => (None, false),
            result = &mut network, if network_enabled => (Some(result), false),
            _ = ipc_exit, if ipc_task.is_some() => (None, true),
            _ = &mut owner, if discovery_owned => (None, false),
        };
        run.cancel();
        drop(legacy_advertisement);
        network_connections.stop();
        handle.graceful_shutdown(Some(NETWORK_DRAIN_TIMEOUT));
        let (network_result, ipc_result, (), (), _) = tokio::join!(
            async {
                match network_result {
                    Some(result) => result,
                    None => network.await,
                }
            },
            join_ipc(ipc_task),
            run.join_maintenance(),
            owner,
            tokio::time::timeout(NETWORK_DRAIN_TIMEOUT, network_connections.upgrades.wait()),
        );
        if ipc_exited_first {
            ipc_result.and(network_result)
        } else {
            network_result.and(ipc_result)
        }
    }

    async fn prepare_network_tls(
        &self,
    ) -> Result<Option<(axum_server::tls_rustls::RustlsConfig, String)>, GatewayError> {
        if !self.config.tls_enabled {
            return Ok(None);
        }
        install_ring_provider();
        let tls_cfg = crate::gateway::config::GatewayTlsConfig {
            enabled: true,
            cert_path: self.config.tls_cert_path.clone(),
            key_path: self.config.tls_key_path.clone(),
            san: self.config.tls_san.clone(),
        };
        let tls_dir = crate::utils::paths::get_data_dir()
            .map_err(|e| GatewayError::ConnectionError(format!("data dir: {e}")))?
            .join("tls");
        let (cert_pem, key_pem, fingerprint) =
            crate::gateway::tls::load_or_generate(&tls_cfg, &tls_dir)
                .await
                .map_err(|e| GatewayError::ConnectionError(format!("TLS material: {e}")))?;
        let config = axum_server::tls_rustls::RustlsConfig::from_pem(cert_pem, key_pem)
            .await
            .map_err(|e| GatewayError::ConnectionError(format!("rustls config: {e}")))?;
        Ok(Some((config, fingerprint)))
    }
}

/// The transport endpoints required by one serving run.
#[derive(Clone, Copy, Debug)]
pub enum GatewayListeners<'a> {
    Network,
    Dual(&'a Path),
    DesktopIpc(&'a Path),
}

impl GatewayListeners<'_> {
    pub fn has_network(self) -> bool {
        matches!(self, Self::Network | Self::Dual(_))
    }
}

/// Control consumed by the Gateway's readiness-reporting serving entry point.
pub struct GatewayRunControl {
    shutdown: oneshot::Receiver<()>,
    readiness: Option<ReadinessCommit>,
    advertise_network: bool,
    managed_network: Option<(
        tokio::sync::watch::Sender<super::network_access::NetworkSnapshot>,
        Option<PathBuf>,
    )>,
    #[cfg(test)]
    before_ready_commit: Option<BeforeReadyCommit>,
    #[cfg(test)]
    before_ready_notification: Option<Box<dyn FnOnce() + Send>>,
    #[cfg(all(test, any(unix, windows)))]
    ipc_stop: Option<oneshot::Sender<CancellationToken>>,
}

struct ReadinessCommit {
    withdrawn: Arc<Mutex<bool>>,
    notify: oneshot::Sender<GatewayReady>,
}

/// A run's bound endpoints and its single opportunity to publish startup.
pub struct GatewayReady {
    addr: Option<SocketAddr>,
    desktop_ipc: Option<PathBuf>,
    discovery_owned: bool,
    withdrawn: Arc<Mutex<bool>>,
}

impl GatewayReady {
    /// The actual bound network address, including the assigned port.
    pub fn network_addr(&self) -> Option<SocketAddr> {
        self.addr
    }

    pub fn desktop_ipc(&self) -> Option<&Path> {
        self.desktop_ipc.as_deref()
    }

    pub fn owns_discovery(&self) -> bool {
        self.discovery_owned
    }

    /// Publish startup synchronously while this run still holds the publication right.
    /// A returned value accepts dispatch of the asynchronous startup hook, which
    /// runs outside this critical section and may observe shutdown.
    pub fn publish<T>(self, publish: impl FnOnce() -> T) -> Option<T> {
        let withdrawn = self
            .withdrawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if *withdrawn {
            return None;
        }
        Some(publish())
    }
}

#[cfg(test)]
type BeforeReadyCommit = oneshot::Sender<(Option<SocketAddr>, oneshot::Sender<()>)>;

impl GatewayRunControl {
    fn legacy(shutdown: oneshot::Receiver<()>) -> Self {
        Self {
            shutdown,
            readiness: None,
            advertise_network: false,
            managed_network: None,
            #[cfg(test)]
            before_ready_commit: None,
            #[cfg(test)]
            before_ready_notification: None,
            #[cfg(all(test, any(unix, windows)))]
            ipc_stop: None,
        }
    }

    /// Create the shutdown handle, serving control, and startup receipt receiver for one run.
    /// The receiver closes without a receipt if the run ends before readiness commits.
    pub fn channel() -> (GatewayShutdown, Self, oneshot::Receiver<GatewayReady>) {
        let (stop, shutdown) = oneshot::channel();
        let (notify, ready) = oneshot::channel();
        let withdrawn = Arc::new(Mutex::new(false));
        (
            GatewayShutdown {
                stop: Some(stop),
                withdrawn: withdrawn.clone(),
            },
            Self {
                shutdown,
                readiness: Some(ReadinessCommit { withdrawn, notify }),
                advertise_network: false,
                managed_network: None,
                #[cfg(test)]
                before_ready_commit: None,
                #[cfg(test)]
                before_ready_notification: None,
                #[cfg(all(test, any(unix, windows)))]
                ipc_stop: None,
            },
            ready,
        )
    }

    pub fn with_network_discovery(
        mut self,
        access: &super::network_access::GatewayNetworkAccess,
        discovery_dir: Option<PathBuf>,
    ) -> Self {
        self.advertise_network = true;
        self.managed_network = access.managed().map(|owner| (owner, discovery_dir));
        self
    }

    fn commit_readiness(
        &mut self,
        ready: &AtomicBool,
        addr: Option<SocketAddr>,
        desktop_ipc: Option<&Path>,
        discovery_owned: bool,
    ) -> bool {
        let readiness = self.readiness.take();
        let withdrawn = readiness
            .as_ref()
            .map(|readiness| readiness.withdrawn.clone());
        let _guard = withdrawn
            .as_ref()
            .map(|withdrawn| withdrawn.lock().unwrap_or_else(PoisonError::into_inner));
        if !matches!(
            self.shutdown.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ) {
            return false;
        }
        ready.store(true, Ordering::Release);
        #[cfg(test)]
        if let Some(before_notify) = self.before_ready_notification.take() {
            before_notify();
        }
        if let Some(ReadinessCommit { withdrawn, notify }) = readiness {
            let _ = notify.send(GatewayReady {
                addr,
                desktop_ipc: desktop_ipc.map(Path::to_path_buf),
                discovery_owned,
                withdrawn,
            });
        }
        true
    }
}

/// Requests shutdown explicitly or when dropped and invalidates startup publication.
pub struct GatewayShutdown {
    stop: Option<oneshot::Sender<()>>,
    withdrawn: Arc<Mutex<bool>>,
}

impl GatewayShutdown {
    /// Request shutdown of the paired Gateway run.
    pub fn cancel(self) {
        drop(self);
    }
}

impl Drop for GatewayShutdown {
    fn drop(&mut self) {
        let mut withdrawn = self
            .withdrawn
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        *withdrawn = true;
        drop(self.stop.take());
    }
}

#[derive(Clone)]
struct ServingReadiness {
    ready: Arc<AtomicBool>,
    startup_withdrawn: Option<Arc<Mutex<bool>>>,
}

impl ServingReadiness {
    fn withdraw(&self) {
        let mut withdrawn = self
            .startup_withdrawn
            .as_ref()
            .map(|withdrawn| withdrawn.lock().unwrap_or_else(PoisonError::into_inner));
        if let Some(withdrawn) = &mut withdrawn {
            **withdrawn = true;
        }
        self.ready.store(false, Ordering::Release);
    }
}

struct ServingRun {
    readiness: ServingReadiness,
    stop: CancellationToken,
    handle: axum_server::Handle<SocketAddr>,
    maintenance: JoinSet<()>,
}

impl ServingRun {
    fn cancel(&self) {
        self.readiness.withdraw();
        self.stop.cancel();
    }

    async fn join_maintenance(&mut self) {
        while let Some(result) = self.maintenance.join_next().await {
            if let Err(error) = result {
                warn!(%error, "Gateway maintenance task failed");
            }
        }
    }
}

impl Drop for ServingRun {
    fn drop(&mut self) {
        self.cancel();
        self.handle.shutdown();
    }
}

async fn join_ipc(task: Option<JoinHandle<std::io::Result<()>>>) -> Result<(), GatewayError> {
    let Some(task) = task else { return Ok(()) };
    task.await
        .map_err(std::io::Error::other)
        .and_then(|result| result)
        .map_err(|error| {
            GatewayError::ConnectionError(format!("Desktop IPC listener failed: {error}"))
        })
}

type ServingSlot = Arc<tokio::sync::OwnedMutexGuard<()>>;

fn spawn_maintenance_worker(
    tasks: &mut JoinSet<()>,
    stop: &CancellationToken,
    run_slot: &ServingSlot,
    period: Duration,
    mut tick: impl FnMut() + Send + 'static,
) {
    let stop = stop.clone();
    let run_slot = run_slot.clone();
    tasks.spawn(async move {
        // An abort cannot interrupt a synchronous tick already in progress.
        let _run_slot = run_slot;
        let mut interval = tokio::time::interval(period);
        loop {
            tokio::select! {
                biased;
                _ = stop.cancelled() => break,
                _ = interval.tick() => tick(),
            }
        }
    });
}

const NETWORK_DRAIN_TIMEOUT: Duration = Duration::from_secs(3);

/// Install the process-wide rustls crypto provider once (idempotent). Native
/// TLS tiers need a default `CryptoProvider` installed before the first
/// `RustlsConfig::from_pem` call — both `ring` and `aws-lc-rs` are compiled
/// into the dependency graph, so relying on a single-implementation default
/// is not safe; pin `ring` explicitly. `install_default` returns `Err` if a
/// provider is already installed (fine — idempotent, first writer wins).
fn install_ring_provider() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let _ = rustls::crypto::ring::default_provider().install_default();
    });
}

/// Boot-time verdict: `Some(diagnostic)` when the server would expose plaintext
/// to the network and must refuse to start. Loopback bind, any native-TLS tier,
/// a trusted-proxy (TLS-terminating) upstream, or an explicit
/// `allow_insecure_remote` all pass.
fn insecure_exposure_refused(
    host_is_loopback: bool,
    tls_enabled: bool,
    trusted_proxy_enabled: bool,
    allow_insecure_remote: bool,
) -> Option<String> {
    if host_is_loopback || tls_enabled || trusted_proxy_enabled || allow_insecure_remote {
        return None;
    }
    Some(
        "gateway would serve PLAINTEXT on a non-loopback interface. Refusing to start. \
         Fix: enable [gateway.tls], OR front it with a TLS reverse proxy and set \
         [gateway.trusted_proxy] enabled = true, OR knowingly set \
         [gateway] allow_insecure_remote = true."
            .to_string(),
    )
}

/// Boot-time advisory: `Some(line)` when the socket is reachable from beyond
/// this machine. Loopback returns `None` — that is the zero-config desktop
/// install and it has nothing to announce.
///
/// This is the line [`SECURITY.md`'s "Network boundary = reachability"] section
/// promises and, until now, did not exist. It is deliberately **not** folded
/// into [`insecure_exposure_refused`]: that function answers *"are the bytes
/// readable"* and lets a TLS'd LAN bind through, while the fact worth saying to
/// an operator is *"anything that can route to this box can now open the
/// socket"*. Encryption does not shrink the audience.
///
/// The transport clause is a fourth arm rather than three: the combination that
/// reaches neither TLS, nor a trusted proxy, nor an explicit opt-in is exactly
/// the one the boot gate above refuses, so it never reaches a running server —
/// returning `None` there keeps the refusal message the only thing printed.
///
/// [`SECURITY.md`'s "Network boundary = reachability"]: ../../../docs/reference/SECURITY.md
fn network_exposure_warning(
    addr: &SocketAddr,
    tls_enabled: bool,
    trusted_proxy_enabled: bool,
    allow_insecure_remote: bool,
) -> Option<String> {
    if addr.ip().is_loopback() {
        return None;
    }
    let transport = if tls_enabled {
        "encrypted by native TLS"
    } else if trusted_proxy_enabled {
        "encrypted by the trusted reverse proxy"
    } else if allow_insecure_remote {
        "PLAINTEXT — allow_insecure_remote = true"
    } else {
        return None;
    };
    Some(format!(
        "gateway is bound to {addr}, which is reachable from the network ({transport}). \
         Remote connections are walled until they present a device token, a bootstrap \
         ticket, or the shared gateway token — but any credential that passes grants \
         FULL operator authority (PTY and shell included). Share it only over a trusted \
         channel and rotate it with `gateway.token.rotate` if it may have leaked. \
         Bind [gateway] host = \"127.0.0.1\" to close this."
    ))
}

/// Gateway server errors
#[derive(Debug, thiserror::Error)]
pub enum GatewayError {
    #[error("Failed to bind to {addr}: {source}")]
    BindFailed {
        addr: SocketAddr,
        source: std::io::Error,
    },

    #[error("Connection error: {0}")]
    ConnectionError(String),

    #[error("Protocol error: {0}")]
    ProtocolError(String),
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn capability_settings_rejects_stale_write_and_preserves_unrelated_edit() {
        use crate::config::backup::ConfigBackup;
        use crate::config::patcher::ConfigPatcher;
        use crate::gateway::capability_terminal_tests::terminal_tool_domain_with_config;
        use crate::gateway::security::{SecurityStore, SharedTokenManager};
        use serde_json::{json, Value};

        async fn request(
            chain: &MiddlewareChain,
            role: &str,
            method: &str,
            params: Value,
        ) -> JsonRpcResponse {
            let payload = json!({"jsonrpc": "2.0", "id": 1, "method": method, "params": params});
            let response = crate::gateway::caller_identity::CALLER_ROLE
                .scope(Some(role.to_owned()), async {
                    handler::process_request(&payload.to_string(), chain).await
                })
                .await;
            serde_json::from_str(&response).unwrap()
        }

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("aleph.toml");
        std::fs::write(&path, "[policies.terminal]\nenabled = false\n").unwrap();
        let mut initial = crate::Config::default();
        initial.policies.terminal.enabled = false;
        let config = Arc::new(RwLock::new(initial));
        let (_facade, source, _, _) =
            terminal_tool_domain_with_config(Default::default(), config.clone());
        let mut server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        server.register_terminal_handlers(source.clone());
        let patcher = ConfigPatcher::new(
            config.clone(),
            path.clone(),
            ConfigBackup::new(dir.path().join("backups"), 3),
        )
        .with_event_bus(server.event_bus().clone())
        .with_terminal_capability_source(source.clone());
        let vault = SharedTokenManager::new(
            Arc::new(SecurityStore::in_memory().unwrap()),
            dir.path().join("test.vault"),
        );
        server.register_config_patch_handler(Arc::new(patcher), Arc::new(vault));
        server.register_terminal_handlers(source.clone());
        let _router = server.build_router();
        let chain = MiddlewareChain::new(
            server.handlers().clone(),
            Arc::new(RateLimiter::new(RateLimitConfig::default())),
        );

        let list = "capabilities.settings.list";
        let set = "capabilities.settings.set";
        let response = request(&chain, "operator", list, json!({})).await;
        assert!(response.is_success(), "settings list: {:?}", response.error);
        let listed = response.result.unwrap();
        let terminal = listed["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["kind"] == "terminal")
            .expect("Terminal remains visible while disabled");
        assert_eq!(terminal["configured_enabled"], false);
        let edit = json!({"id": terminal["id"], "enabled": true, "revision": terminal["revision"]});
        for (method, params) in [(list, json!({})), (set, edit.clone())] {
            let response = request(&chain, "member", method, params).await;
            assert_eq!(
                response.error.unwrap().code,
                crate::gateway::protocol::AUTH_REQUIRED
            );
        }
        let response = request(
            &chain,
            "operator",
            "config.patch",
            json!({"path": "general", "patch": {"language": "en"}}),
        )
        .await;
        assert!(
            response.is_success(),
            "unrelated config edit: {:?}",
            response.error
        );

        let mut invalid = edit.clone();
        invalid["unexpected"] = json!(true);
        let response = request(&chain, "operator", set, invalid).await;
        assert_eq!(
            response.error.unwrap().code,
            crate::gateway::protocol::INVALID_PARAMS
        );

        let mut keyed_edit = edit.clone();
        keyed_edit["idempotency_key"] = json!("enable-terminal");
        let response = request(&chain, "operator", set, keyed_edit).await;
        assert!(
            response.is_success(),
            "settings write with transport key: {:?}",
            response.error
        );
        let receipt = response.result.unwrap();
        assert_eq!(receipt["outcome"], "applied");
        assert_eq!(receipt["item"]["effective_enabled"], true);
        assert!(source.native_lifecycle_snapshot().unwrap().enabled);
        assert_eq!(config.read().await.general.language.as_deref(), Some("en"));
        let saved: toml::Value = toml::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(
            saved["policies"]["terminal"]["enabled"].as_bool(),
            Some(true)
        );
        assert_eq!(saved["general"]["language"].as_str(), Some("en"));

        let mut stale = edit.clone();
        stale["enabled"] = json!(false);
        let response = request(&chain, "operator", set, stale).await;
        assert_eq!(
            response.error.unwrap().data.unwrap()["kind"],
            "revision_conflict"
        );
        let mut unknown = edit.clone();
        unknown["id"] = json!("unknown");
        let response = request(&chain, "operator", set, unknown).await;
        assert_eq!(
            response.error.unwrap().data.unwrap()["kind"],
            "unknown_setting"
        );
        let mut repeated = edit;
        repeated["revision"] = receipt["item"]["revision"].clone();
        let response = request(&chain, "operator", set, repeated).await;
        assert_eq!(response.result.unwrap()["outcome"], "unchanged");
    }

    #[tokio::test]
    async fn registered_terminal_discovery_and_config_keep_the_provider_cold() {
        crate::session::in_process::install_test_session_service();
        use crate::capability::provider::ProviderState;
        use crate::gateway::capability_terminal_tests::terminal_tool_domain_with_config;
        use crate::gateway::protocol::JsonRpcRequest;
        use serde_json::json;

        let mut initial = crate::Config::default();
        initial.policies.terminal.enabled = false;
        let config = Arc::new(RwLock::new(initial));
        let (_facade, source, _, _) =
            terminal_tool_domain_with_config(Default::default(), config.clone());
        let mut server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        server.register_terminal_handlers(source.clone());
        let _router = server.build_router();
        let initial = source.native_lifecycle_snapshot().unwrap();
        assert_eq!(initial.state, ProviderState::Disabled);
        assert!(initial.active_revision.is_none());
        let (provider, _) = source.native_provider_generation().unwrap();
        let result = server
            .handlers()
            .handle(&JsonRpcRequest::new("pty.list", None, Some(json!(1))))
            .await;
        assert!(
            result.error.is_none(),
            "registered list: {:?}",
            result.error
        );
        assert_eq!(result.result.unwrap()["sessions"], json!([]));
        let result = server
            .handlers()
            .handle(&JsonRpcRequest::new(
                "pty.attach",
                Some(json!({"session_id": "unknown"})),
                Some(json!(2)),
            ))
            .await;
        assert!(result.error.is_some());
        assert_eq!(source.native_lifecycle_snapshot().unwrap(), initial);

        for enabled in [true, false] {
            config.write().await.policies.terminal.enabled = enabled;
            let current = config.read().await.clone();
            assert!(crate::config::live_apply::apply_live_sections(
                &current,
                &["policies.terminal"],
                Some(server.event_bus()),
                Some(&source),
            )
            .await
            .contains(&"policies.terminal"));
            let (current_provider, _) = source.native_provider_generation().unwrap();
            assert!(provider.same_instance(&current_provider));
            let snapshot = source.native_lifecycle_snapshot().unwrap();
            assert_eq!(snapshot.enabled, enabled);
            assert_ne!(snapshot.state, ProviderState::Ready);
            assert!(snapshot.active_revision.is_none());
        }
    }

    use super::super::middleware::MiddlewareChain;
    use super::super::protocol::{JsonRpcResponse, PARSE_ERROR};
    use super::*;
    use axum::http::StatusCode;

    use aleph_protocol::gateway_probe::{
        Health, HealthStatus, Readiness, PANEL_SHELL_HEADER, PANEL_SHELL_NSH_V1,
    };

    fn write_serving_tls_material(dir: &Path, certificate: &str, key: &str) -> GatewayConfig {
        let cert_path = dir.join("cert.pem");
        let key_path = dir.join("key.pem");
        std::fs::write(&cert_path, certificate).unwrap();
        std::fs::write(&key_path, key).unwrap();
        GatewayConfig {
            tls_enabled: true,
            tls_cert_path: cert_path.to_str().unwrap().to_owned(),
            tls_key_path: key_path.to_str().unwrap().to_owned(),
            ..Default::default()
        }
    }

    fn loopback_port() -> (std::net::TcpListener, SocketAddr) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        (listener, addr)
    }

    async fn assert_serving_readiness(response: reqwest::Response, ready: bool) {
        let status = if ready {
            StatusCode::OK
        } else {
            StatusCode::SERVICE_UNAVAILABLE
        };
        assert_eq!(response.status(), status);
        assert_eq!(response.headers()[PANEL_SHELL_HEADER], PANEL_SHELL_NSH_V1);
        assert_eq!(
            response.json::<Readiness>().await.unwrap(),
            Readiness::new(ready, env!("ALEPH_VERSION")),
        );
    }

    #[tokio::test]
    async fn serving_reports_bound_address_and_clears_ready_before_drain() {
        let tls_dir = tempfile::tempdir().unwrap();
        let mut ca_params = rcgen::CertificateParams::default();
        ca_params.is_ca = rcgen::IsCa::Ca(rcgen::BasicConstraints::Unconstrained);
        ca_params
            .distinguished_name
            .push(rcgen::DnType::CommonName, "Aleph listener test root");
        ca_params.key_usages = vec![
            rcgen::KeyUsagePurpose::KeyCertSign,
            rcgen::KeyUsagePurpose::CrlSign,
        ];
        let ca =
            rcgen::CertifiedIssuer::self_signed(ca_params, rcgen::KeyPair::generate().unwrap())
                .unwrap();
        let key = rcgen::KeyPair::generate().unwrap();
        let mut leaf = rcgen::CertificateParams::new(vec!["127.0.0.1".into()]).unwrap();
        leaf.distinguished_name
            .push(rcgen::DnType::CommonName, "Aleph listener test server");
        leaf.use_authority_key_identifier_extension = true;
        let certificate = leaf.signed_by(&key, &ca).unwrap();
        let tls_config =
            write_serving_tls_material(tls_dir.path(), &certificate.pem(), &key.serialize_pem());
        let root = reqwest::Certificate::from_pem(ca.pem().as_bytes()).unwrap();
        let client = reqwest::Client::builder()
            .no_proxy()
            .http1_only()
            .tls_certs_only([root])
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();

        for (scheme, config) in [("http", GatewayConfig::default()), ("https", tls_config)] {
            let mut gateway = GatewayServer::with_config("127.0.0.1:0".parse().unwrap(), config);
            let entered = Arc::new(tokio::sync::Notify::new());
            let release = Arc::new(tokio::sync::Notify::new());
            let state = gateway.build_shared_state();
            gateway.set_admin_router(Router::new().route(
                "/held",
                get({
                    let (entered, release) = (entered.clone(), release.clone());
                    move || async move {
                        entered.notify_one();
                        release.notified().await;
                        probe::handle_ready(axum::extract::State(state)).await
                    }
                }),
            ));
            let gateway = Arc::new(gateway);
            let mut events = gateway.event_bus.subscribe();
            let (stop, control, addr) = GatewayRunControl::channel();
            let server = tokio::spawn({
                let gateway = gateway.clone();
                async move { gateway.run_with_desktop_ipc_ready(control, None).await }
            });
            let addr = tokio::time::timeout(Duration::from_secs(5), addr)
                .await
                .unwrap()
                .unwrap()
                .network_addr()
                .unwrap();
            assert!(addr.ip().is_loopback());
            assert_ne!(addr.port(), 0);
            let url = format!("{scheme}://{addr}");
            let health = client.get(format!("{url}/health")).send().await.unwrap();
            assert_eq!(health.status(), StatusCode::OK);
            let health = health.json::<Health>().await.unwrap();
            assert_eq!(health.status, HealthStatus::Ok);
            assert_eq!(health.instance_id, gateway.instance_id);
            assert_eq!(health.version, env!("ALEPH_VERSION"));
            assert_serving_readiness(
                client.get(format!("{url}/ready")).send().await.unwrap(),
                true,
            )
            .await;
            let tick = tokio::time::timeout(Duration::from_secs(2), events.recv())
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                serde_json::from_str::<serde_json::Value>(&tick).unwrap()["topic"],
                "system.tick"
            );

            let request = tokio::spawn(client.get(format!("{url}/v1/admin/held")).send());
            tokio::time::timeout(Duration::from_secs(2), entered.notified())
                .await
                .unwrap();
            stop.cancel();
            tokio::time::timeout(Duration::from_secs(2), async {
                while gateway.ready.load(Ordering::Acquire) {
                    tokio::task::yield_now().await;
                }
            })
            .await
            .expect("readiness must clear while the request is still held");
            assert!(!server.is_finished());
            release.notify_one();
            assert_serving_readiness(request.await.unwrap().unwrap(), false).await;
            tokio::time::timeout(Duration::from_secs(5), server)
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            assert!(std::net::TcpListener::bind(addr).is_ok());
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(61)).await;
            tokio::task::yield_now().await;
            assert!(matches!(
                events.try_recv(),
                Err(tokio::sync::broadcast::error::TryRecvError::Empty)
            ));
            tokio::time::resume();
        }
    }

    async fn assert_no_serving_readiness(
        gateway: &GatewayServer,
        ready: oneshot::Receiver<GatewayReady>,
        mut events: tokio::sync::broadcast::Receiver<String>,
    ) {
        assert!(ready.await.is_err());
        assert!(!gateway.ready.load(Ordering::Acquire));
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(61)).await;
        tokio::task::yield_now().await;
        assert!(matches!(
            events.try_recv(),
            Err(tokio::sync::broadcast::error::TryRecvError::Empty)
        ));
        tokio::time::resume();
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn desktop_only_readiness_ignores_occupied_tcp_and_unusable_tls() {
        use std::os::unix::fs::PermissionsExt;

        let (_occupied, addr) = loopback_port();
        let dir = tempfile::Builder::new()
            .permissions(std::fs::Permissions::from_mode(0o700))
            .tempdir()
            .unwrap();
        let endpoint = dir.path().join("aleph.sock");
        let gateway = GatewayServer::with_config(
            addr,
            write_serving_tls_material(dir.path(), "invalid PEM", "invalid key"),
        );
        let (stop, control, receipt) = GatewayRunControl::channel();
        let (result, ()) = tokio::join!(
            gateway.serve_listeners(control, GatewayListeners::DesktopIpc(&endpoint)),
            async {
                let ready = receipt.await.unwrap();
                assert_eq!(ready.network_addr(), None);
                assert_eq!(ready.desktop_ipc(), Some(endpoint.as_path()));
                assert!(tokio::net::UnixStream::connect(&endpoint).await.is_ok());
                stop.cancel();
                assert!(ready.publish(|| ()).is_none());
            },
        );
        result.unwrap();
        assert!(!gateway.ready.load(Ordering::Acquire));
    }

    #[cfg(windows)]
    #[tokio::test]
    async fn windows_dual_requires_tcp_but_desktop_only_authenticates_without_it() {
        let (occupied, addr) = loopback_port();
        let gateway = GatewayServer::new(addr);
        let endpoint =
            std::path::PathBuf::from(format!(r"\\.\pipe\aleph-s1b-{}", uuid::Uuid::new_v4()));
        let events = gateway.event_bus.subscribe();
        let (_stop, control, ready) = GatewayRunControl::channel();
        let error = gateway
            .serve_listeners(control, GatewayListeners::Dual(&endpoint))
            .await
            .unwrap_err();
        assert!(matches!(error, GatewayError::BindFailed { addr: failed, source }
            if failed == addr && source.kind() == std::io::ErrorKind::AddrInUse));
        assert_no_serving_readiness(&gateway, ready, events).await;

        let (stop, control, receipt) = GatewayRunControl::channel();
        let (result, ()) = tokio::join!(
            gateway.serve_listeners(control, GatewayListeners::DesktopIpc(&endpoint)),
            async {
                let ready = receipt.await.unwrap();
                assert_eq!(ready.network_addr(), None);
                assert_eq!(ready.desktop_ipc(), Some(endpoint.as_path()));
                let pipe = aleph_client::local_ipc::windows::connect_for_pid(
                    &endpoint,
                    Some(std::process::id()),
                )
                .await
                .unwrap();
                drop(pipe);
                stop.cancel();
                assert!(ready.publish(|| ()).is_none());
            },
        );
        result.unwrap();
        assert!(!gateway.ready.load(Ordering::Acquire));
        drop(occupied);
        assert!(std::net::TcpListener::bind(addr).is_ok());
    }

    #[tokio::test]
    async fn serving_failures_and_early_shutdown_never_report_ready() {
        let (occupied, addr) = loopback_port();
        let gateway = GatewayServer::new(addr);
        let events = gateway.event_bus.subscribe();
        let (_stop, control, ready) = GatewayRunControl::channel();
        let error = gateway
            .run_with_desktop_ipc_ready(control, None)
            .await
            .unwrap_err();
        match error {
            GatewayError::BindFailed {
                addr: failed,
                source,
            } => {
                assert_eq!(failed, addr);
                assert_eq!(source.kind(), std::io::ErrorKind::AddrInUse);
                assert!(source.raw_os_error().is_some());
            }
            error => panic!("expected TCP bind error: {error}"),
        }
        assert_no_serving_readiness(&gateway, ready, events).await;
        drop(occupied);

        let tls_dir = tempfile::tempdir().unwrap();
        let gateway = GatewayServer::with_config(
            addr,
            write_serving_tls_material(tls_dir.path(), "invalid PEM", "invalid key"),
        );
        let events = gateway.event_bus.subscribe();
        let (_stop, control, ready) = GatewayRunControl::channel();
        let error = gateway
            .run_with_desktop_ipc_ready(control, None)
            .await
            .unwrap_err();
        assert!(
            matches!(error, GatewayError::ConnectionError(message) if message.starts_with("rustls config:"))
        );
        assert_no_serving_readiness(&gateway, ready, events).await;
        assert!(std::net::TcpListener::bind(addr).is_ok());

        #[cfg(any(unix, windows))]
        {
            let gateway = GatewayServer::new(addr);
            let events = gateway.event_bus.subscribe();
            let (_stop, control, ready) = GatewayRunControl::channel();
            let endpoint = Path::new("not-an-absolute-ipc-endpoint");
            let error = gateway
                .run_with_desktop_ipc_ready(control, Some(endpoint))
                .await
                .unwrap_err();
            assert!(
                matches!(error, GatewayError::ConnectionError(message) if message.starts_with("Desktop IPC bind failed:"))
            );
            assert_no_serving_readiness(&gateway, ready, events).await;
            assert!(std::net::TcpListener::bind(addr).is_ok());
        }

        let gateway = GatewayServer::new(addr);
        let events = gateway.event_bus.subscribe();
        let (stop, control, ready) = GatewayRunControl::channel();
        drop(stop);
        gateway
            .run_with_desktop_ipc_ready(control, None)
            .await
            .unwrap();
        assert_no_serving_readiness(&gateway, ready, events).await;
        assert!(std::net::TcpListener::bind(addr).is_ok());

        let events = gateway.event_bus.subscribe();
        let (stop, control, mut ready) = GatewayRunControl::channel();
        let mut serving = Box::pin(gateway.run_with_desktop_ipc_ready(control, None));
        assert!(futures_util::poll!(&mut serving).is_pending());
        assert!(matches!(
            ready.try_recv(),
            Err(oneshot::error::TryRecvError::Empty)
        ));
        assert!(
            std::net::TcpListener::bind(addr).is_err(),
            "TCP must already be bound"
        );
        stop.cancel();
        serving.await.unwrap();
        assert_no_serving_readiness(&gateway, ready, events).await;
        assert!(std::net::TcpListener::bind(addr).is_ok());

        let events = gateway.event_bus.subscribe();
        let (_stop, control, ready) = GatewayRunControl::channel();
        let mut serving = Box::pin(gateway.run_with_desktop_ipc_ready(control, None));
        assert!(futures_util::poll!(&mut serving).is_pending());
        assert!(std::net::TcpListener::bind(addr).is_err());
        drop(serving);
        assert_no_serving_readiness(&gateway, ready, events).await;
        assert!(std::net::TcpListener::bind(addr).is_ok());
    }

    #[tokio::test]
    async fn serving_orders_shutdown_and_readiness_commit() {
        let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        for cancel_first in [true, false] {
            let events = gateway.event_bus.subscribe();
            let (stop, mut control, mut ready) = GatewayRunControl::channel();
            let shutdown_lock = stop.withdrawn.clone();
            control.before_ready_notification = Some(Box::new(move || {
                std::thread::spawn(move || {
                    assert!(
                        matches!(
                            shutdown_lock.try_lock(),
                            Err(std::sync::TryLockError::WouldBlock)
                        ),
                        "shutdown can overtake the final check before the readiness send"
                    );
                })
                .join()
                .unwrap();
            }));
            let (before_commit, paused) = oneshot::channel();
            control.before_ready_commit = Some(before_commit);
            let mut serving = Box::pin(gateway.run_with_desktop_ipc_ready(control, None));
            let (addr, resume) = tokio::select! {
                result = &mut serving => panic!("serving ended before readiness: {result:?}"),
                pause = paused => pause.unwrap(),
            };
            let addr = addr.unwrap();
            assert!(!gateway.ready.load(Ordering::Acquire));
            assert!(matches!(
                ready.try_recv(),
                Err(oneshot::error::TryRecvError::Empty)
            ));
            assert!(std::net::TcpListener::bind(addr).is_err());

            if cancel_first {
                stop.cancel();
                resume.send(()).unwrap();
                serving.await.unwrap();
                assert_no_serving_readiness(&gateway, ready, events).await;
            } else {
                resume.send(()).unwrap();
                let published = tokio::select! {
                    result = &mut serving => panic!("serving ended before readiness: {result:?}"),
                    addr = ready => addr.unwrap().network_addr().unwrap(),
                };
                assert_eq!(published, addr);
                assert!(gateway.ready.load(Ordering::Acquire));
                stop.cancel();
                serving.await.unwrap();
                assert!(!gateway.ready.load(Ordering::Acquire));
            }
            assert!(std::net::TcpListener::bind(addr).is_ok());
        }
    }

    #[tokio::test]
    async fn serving_rejects_duplicate_port_zero_runs_and_can_restart() {
        let gateway = Arc::new(GatewayServer::new("127.0.0.1:0".parse().unwrap()));
        let client = reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        for attempt in 0..3 {
            let (stop, control, ready) = GatewayRunControl::channel();
            let server = tokio::spawn({
                let gateway = gateway.clone();
                async move { gateway.run_with_desktop_ipc_ready(control, None).await }
            });
            let addr = tokio::time::timeout(Duration::from_secs(5), ready)
                .await
                .unwrap()
                .unwrap()
                .network_addr()
                .unwrap();
            let url = format!("http://{addr}/ready");
            assert_serving_readiness(client.get(&url).send().await.unwrap(), true).await;

            let (_duplicate_stop, duplicate, rejected_addr) = GatewayRunControl::channel();
            let error = tokio::time::timeout(
                Duration::from_secs(5),
                gateway.run_with_desktop_ipc_ready(duplicate, None),
            )
            .await
            .expect("a duplicate run must be rejected without waiting for the incumbent")
            .unwrap_err();
            assert!(
                matches!(error, GatewayError::ConnectionError(message) if message == "Gateway is already running")
            );
            assert!(rejected_addr.await.is_err());
            assert_serving_readiness(client.get(&url).send().await.unwrap(), true).await;

            if attempt == 1 {
                server.abort();
                assert!(server.await.unwrap_err().is_cancelled());
                drop(
                    tokio::time::timeout(Duration::from_secs(5), gateway.run_slot.lock())
                        .await
                        .expect("aborted maintenance must release the run slot"),
                );
            } else {
                stop.cancel();
                server.await.unwrap().unwrap();
            }
            assert!(!gateway.ready.load(Ordering::Acquire));
            assert!(std::net::TcpListener::bind(addr).is_ok());
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn serving_aborted_maintenance_holds_run_slot_until_tick_exits() {
        let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let run_slot = Arc::new(gateway.run_slot.clone().try_lock_owned().unwrap());
        let mut workers = JoinSet::new();
        let (entered, tick_entered) = oneshot::channel();
        let (release, tick_release) = std::sync::mpsc::channel();
        let mut entered = Some(entered);
        spawn_maintenance_worker(
            &mut workers,
            &CancellationToken::new(),
            &run_slot,
            Duration::from_secs(60),
            move || {
                entered.take().unwrap().send(()).unwrap();
                tick_release.recv_timeout(Duration::from_secs(5)).unwrap();
            },
        );
        tokio::time::timeout(Duration::from_secs(5), tick_entered)
            .await
            .unwrap()
            .unwrap();
        // Reproduce outer future drop while a worker is executing synchronous code.
        drop(workers);
        drop(run_slot);

        let (_stop, control, rejected_addr) = GatewayRunControl::channel();
        let error = tokio::time::timeout(
            Duration::from_secs(2),
            gateway.run_with_desktop_ipc_ready(control, None),
        )
        .await
        .expect("a running tick must make a concurrent start fail immediately")
        .unwrap_err();
        assert!(
            matches!(error, GatewayError::ConnectionError(message) if message == "Gateway is already running")
        );
        assert!(rejected_addr.await.is_err());

        release.send(()).unwrap();
        drop(
            tokio::time::timeout(Duration::from_secs(5), gateway.run_slot.lock())
                .await
                .expect("run slot must become available when the aborted tick exits"),
        );
        let (stop, control, ready) = GatewayRunControl::channel();
        let (result, ()) = tokio::join!(gateway.run_with_desktop_ipc_ready(control, None), async {
            assert_ne!(ready.await.unwrap().network_addr().unwrap().port(), 0);
            stop.cancel();
        });
        result.unwrap();
    }

    #[tokio::test]
    async fn serving_maintenance_cancellation_joins_each_worker() {
        let gateway = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let stop = CancellationToken::new();
        let mut events = gateway.event_bus.subscribe();
        let run_slot = Arc::new(gateway.run_slot.clone().try_lock_owned().unwrap());
        let mut workers = gateway.spawn_background_tasks(stop.clone(), run_slot);
        assert_eq!(workers.len(), 4);
        tokio::time::timeout(Duration::from_secs(2), events.recv())
            .await
            .unwrap()
            .unwrap();
        assert!(workers.try_join_next().is_none());
        stop.cancel();
        for _ in 0..4 {
            tokio::time::timeout(Duration::from_secs(2), workers.join_next())
                .await
                .unwrap()
                .unwrap()
                .unwrap();
        }
        assert!(workers.is_empty());
    }

    #[tokio::test]
    async fn test_legacy_ws_first_frame_and_rpc_dispatch() {
        use futures_util::{SinkExt, StreamExt};
        use serde_json::{json, Value};
        use tokio_tungstenite::connect_async;
        use tokio_tungstenite::tungstenite::error::ProtocolError;
        use tokio_tungstenite::tungstenite::{Error, Message};

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let mut gateway = GatewayServer::with_config(addr, GatewayConfig::default());
        let context = Arc::new(crate::gateway::handlers::connect::ConnectContext {
            state_versions: Arc::new(crate::gateway::state_version::StateVersionTracker::new()),
            transport_policy: crate::gateway::handlers::auth::TransportPolicy::defaults(),
        });
        gateway.handlers_mut().register("connect", move |request| {
            Box::pin(crate::gateway::handlers::connect::handle_connect(
                request,
                context.clone(),
            ))
        });
        let bus = gateway.event_bus.clone();
        let app = gateway.build_router();
        let (stop, stopped) = tokio::sync::oneshot::channel();
        let server = tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .await
            .unwrap();
        });

        tokio::time::timeout(Duration::from_secs(5), async {
            let url = format!("ws://{addr}/ws");
            let (mut unbound, _) = connect_async(&url).await.unwrap();
            unbound
                .send(Message::Text(
                    r#"{"jsonrpc":"2.0","id":1,"method":"health"}"#.into(),
                ))
                .await
                .unwrap();
            let frame = unbound.next().await.unwrap().unwrap();
            let denied: Value = serde_json::from_str(frame.to_text().unwrap()).unwrap();
            assert_eq!(denied["id"], 1);
            assert_eq!(
                denied["error"]["code"],
                crate::gateway::protocol::AUTH_REQUIRED
            );
            assert!(matches!(
                unbound.next().await,
                None | Some(Ok(Message::Close(_)))
                    | Some(Err(Error::Protocol(
                        ProtocolError::ResetWithoutClosingHandshake
                    )))
            ));
            drop(unbound);

            let (mut bound, _) = connect_async(&url).await.unwrap();
            for (id, method, params) in [
                (1, "connect", json!({"channel_kind":"desktop"})),
                (2, "health", json!({})),
            ] {
                let request = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
                bound
                    .send(Message::Text(request.to_string().into()))
                    .await
                    .unwrap();
                loop {
                    match bound.next().await.unwrap().unwrap() {
                        Message::Ping(data) => bound.send(Message::Pong(data)).await.unwrap(),
                        Message::Text(text) => {
                            let response: Value = serde_json::from_str(&text).unwrap();
                            if response["id"] != id {
                                continue;
                            }
                            assert!(response.get("result").is_some(), "{response}");
                            if method == "health" {
                                assert_eq!(response["result"]["status"], "healthy");
                            }
                            break;
                        }
                        other => panic!("unexpected frame: {other:?}"),
                    }
                }
            }
            // The event arm delivers through the shared admission: a bare
            // TopicEvent published on the bus arrives wrapped as `event`.
            let published = json!({"topic": "characterization.global", "data": {"n": 1}});
            bus.publish(published.to_string());
            loop {
                match bound.next().await.unwrap().unwrap() {
                    Message::Ping(data) => bound.send(Message::Pong(data)).await.unwrap(),
                    Message::Text(text) => {
                        let frame: Value = serde_json::from_str(&text).unwrap();
                        if frame["method"] != "event" {
                            continue;
                        }
                        assert_eq!(frame["params"], published);
                        break;
                    }
                    other => panic!("unexpected frame: {other:?}"),
                }
            }
            bound.close(None).await.unwrap();
            assert!(connect_async(format!("ws://{addr}/v1/ws")).await.is_err());
            stop.send(()).unwrap();
            server.await.unwrap();
        })
        .await
        .expect("legacy ingress fixture must complete");
    }

    /// Every unbounded per-request map the middleware chain writes into needs
    /// a pruner here, or it grows for the whole process lifetime.
    ///
    /// Stated as "the state registry must be pruned" rather than "there are
    /// three spawns", because the failure this guards was not a deleted arm —
    /// it was an arm nobody ever wrote, while `RequestStateRegistry::cleanup`
    /// sat next to its own passing unit tests. `#[must_use]` cannot fire for a
    /// function with no callers, and dead-code lints do not fire for a `pub`
    /// one that its tests call.
    #[test]
    fn every_registry_the_chain_inserts_into_has_a_background_pruner() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/gateway/server/mod.rs"
        ))
        .expect("this file is readable from its own test");
        let production = crate::utils::source_scan::production_prefix(&src);
        let code = crate::utils::source_scan::strip_comment_lines(&production);

        let start = code
            .find("fn spawn_background_tasks(")
            .expect("spawn_background_tasks still exists");
        // Bounded by the next item at the same level; the heartbeat spawn is
        // the last arm, so scanning to the end of the impl is enough.
        let body = &code[start..];

        for (what, needle) in [
            ("rate limiter", "prune_stale("),
            ("idempotency guard", ".prune()"),
            ("request-state registry", ".cleanup("),
        ] {
            assert!(
                body.contains(needle),
                "spawn_background_tasks never prunes the {what}: `{needle}` \
                 does not appear in its body. An unbounded map written once \
                 per request grows for the process lifetime with no error and \
                 no gauge"
            );
        }
        // The registry handle must be resolved INSIDE the tick loop. It is
        // installed by `MiddlewareChain::new` in `build_router`, which is not
        // ordered against this function, so a handle captured at spawn time
        // can be `None` forever — a pruner that prunes nothing looks exactly
        // like the bug it was written to fix.
        let cleanup_at = body.find(".cleanup(").expect("checked above");
        let arm_start = body[..cleanup_at]
            .rfind("spawn_maintenance_worker(")
            .expect("the pruner lives in a spawned task");
        assert!(
            body[arm_start..cleanup_at].contains("get_global_registry()"),
            "the request-state pruner must resolve its registry handle inside \
             its maintenance callback, on each tick — not capture it before the \
             middleware chain that installs it has been built"
        );
    }

    #[tokio::test]
    async fn test_process_valid_request() {
        let handlers_arc = Arc::new(HandlerRegistry::new());
        let chain = MiddlewareChain::new(
            handlers_arc.clone(),
            Arc::new(RateLimiter::new(RateLimitConfig::default())),
        );
        let response =
            handler::process_request(r#"{"jsonrpc":"2.0","method":"health","id":1}"#, &chain).await;

        let parsed: JsonRpcResponse = serde_json::from_str(&response).unwrap();
        assert!(parsed.is_success());
    }

    #[tokio::test]
    async fn test_process_invalid_json() {
        let handlers_arc = Arc::new(HandlerRegistry::new());
        let chain = MiddlewareChain::new(
            handlers_arc.clone(),
            Arc::new(RateLimiter::new(RateLimitConfig::default())),
        );
        let response = handler::process_request("not json", &chain).await;

        let parsed: JsonRpcResponse = serde_json::from_str(&response).unwrap();
        assert!(parsed.is_error());
        assert_eq!(parsed.error.unwrap().code, PARSE_ERROR);
    }

    #[tokio::test]
    async fn test_process_method_not_found() {
        let handlers_arc = Arc::new(HandlerRegistry::empty());
        let chain = MiddlewareChain::new(
            handlers_arc.clone(),
            Arc::new(RateLimiter::new(RateLimitConfig::default())),
        );
        let response =
            handler::process_request(r#"{"jsonrpc":"2.0","method":"unknown","id":1}"#, &chain)
                .await;

        let parsed: JsonRpcResponse = serde_json::from_str(&response).unwrap();
        assert!(parsed.is_error());
    }

    /// Multi-user role gate (spec §4.6), integration-level: a `"member"`
    /// caller must be refused at the `process_request` chokepoint before
    /// registry dispatch, on a real admin-family method
    /// (`config.schema` — one of the `config.` prefix's registered
    /// built-ins). An `"operator"` caller must reach the real handler and
    /// get a normal success response — proving the gate does not
    /// collaterally block the role it is supposed to pass.
    #[tokio::test]
    async fn member_is_refused_admin_methods_at_the_chokepoint() {
        let handlers_arc = Arc::new(HandlerRegistry::new());
        let chain = MiddlewareChain::new(
            handlers_arc.clone(),
            Arc::new(RateLimiter::new(RateLimitConfig::default())),
        );
        let req = r#"{"jsonrpc":"2.0","id":1,"method":"config.schema","params":{}}"#;

        let resp_member = crate::gateway::caller_identity::CALLER_ROLE
            .scope(
                Some("member".to_string()),
                handler::process_request(req, &chain),
            )
            .await;
        let parsed_member: JsonRpcResponse = serde_json::from_str(&resp_member).unwrap();
        assert!(
            parsed_member.is_error(),
            "member must be refused: {resp_member}"
        );
        assert_eq!(
            parsed_member.error.unwrap().code,
            crate::gateway::protocol::AUTH_REQUIRED,
            "refusal must use the same error code as the login wall"
        );

        let resp_operator = crate::gateway::caller_identity::CALLER_ROLE
            .scope(
                Some("operator".to_string()),
                handler::process_request(req, &chain),
            )
            .await;
        let parsed_operator: JsonRpcResponse = serde_json::from_str(&resp_operator).unwrap();
        assert!(
            parsed_operator.is_success(),
            "operator must pass the gate and reach the real handler: {resp_operator}"
        );

        // A caller with no CALLER_ROLE scope at all (internal/cron) is
        // trusted by the same predicate as operator — `current_caller_role()`
        // returns `None` outside a scope, and the gate only refuses `Some("member")`.
        let resp_internal = handler::process_request(req, &chain).await;
        let parsed_internal: JsonRpcResponse = serde_json::from_str(&resp_internal).unwrap();
        assert!(
            parsed_internal.is_success(),
            "internal/cron callers (no CALLER_ROLE scope) must pass the gate: {resp_internal}"
        );
    }

    /// Over-gating guard, sibling of `member_is_refused_admin_methods_at_the_chokepoint`:
    /// a `"member"` caller hitting a real, registered, member-open method
    /// (`health` — not in `method_admin::ADMIN_PREFIXES`) must reach the
    /// real handler and succeed, not be collaterally refused by the gate.
    #[tokio::test]
    async fn member_passes_a_member_open_method_at_the_chokepoint() {
        let handlers_arc = Arc::new(HandlerRegistry::new());
        let chain = MiddlewareChain::new(
            handlers_arc.clone(),
            Arc::new(RateLimiter::new(RateLimitConfig::default())),
        );
        let req = r#"{"jsonrpc":"2.0","id":1,"method":"health","params":{}}"#;

        let resp_member = crate::gateway::caller_identity::CALLER_ROLE
            .scope(
                Some("member".to_string()),
                handler::process_request(req, &chain),
            )
            .await;
        let parsed_member: JsonRpcResponse = serde_json::from_str(&resp_member).unwrap();
        assert!(
            parsed_member.is_success(),
            "member must reach a member-open method: {resp_member}"
        );
    }

    /// The ceiling an operator configured must be the ceiling that rejects.
    /// Asserting only that `with_config` returns a server would stay green
    /// with the limiter still built from `RateLimitConfig::default()`, which
    /// is exactly the state this task found.
    #[test]
    fn with_config_enforces_the_configured_rpc_heavy_ceiling() {
        use super::super::rate_limiter::{RateLimitKey, RateLimitScope, WindowConfig};

        let configured = 3;
        // Guard the guard: a ceiling equal to the default would pass for the
        // wrong reason.
        assert!(
            RateLimitConfig::default().rpc_heavy.max_requests > configured,
            "the test ceiling must differ from the compiled default"
        );

        let config = GatewayConfig {
            rate_limit: RateLimitConfig {
                rpc_heavy: WindowConfig {
                    max_requests: configured,
                    window_secs: 60,
                    lockout_secs: None,
                },
                ..RateLimitConfig::default()
            },
            ..GatewayConfig::default()
        };
        let server = GatewayServer::with_config("127.0.0.1:0".parse().unwrap(), config);

        // Not loopback: a `user:` principal is what round-6 made the identity.
        let key = RateLimitKey::new("user:alice", RateLimitScope::RpcHeavy);
        for i in 1..=configured {
            assert!(
                server.rate_limiter.check_and_record(&key).is_ok(),
                "call {i} is within the configured ceiling"
            );
        }
        assert!(
            server.rate_limiter.check_and_record(&key).is_err(),
            "call {} must be rejected at the CONFIGURED ceiling, not waved \
             through until the default {} is reached",
            configured + 1,
            RateLimitConfig::default().rpc_heavy.max_requests
        );
    }

    /// `GatewayServer::new` takes no config and must keep the compiled
    /// default — the no-config path is what every embedder and test uses.
    #[test]
    fn new_without_config_keeps_the_default_ceiling() {
        use super::super::rate_limiter::{RateLimitKey, RateLimitScope};

        let server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let key = RateLimitKey::new("user:bob", RateLimitScope::RpcHeavy);
        let ceiling = RateLimitConfig::default().rpc_heavy.max_requests;
        for i in 1..=ceiling {
            assert!(
                server.rate_limiter.check_and_record(&key).is_ok(),
                "call {i} is within the default ceiling"
            );
        }
        assert!(
            server.rate_limiter.check_and_record(&key).is_err(),
            "the default ceiling still applies on the no-config path"
        );
    }

    /// Both ends of the `[gateway.rate_limit]` wire have their own tests —
    /// the TOML parses (gateway/config.rs) and a populated `GatewayConfig`
    /// reaches the limiter (above). The middle is one line in the binary, and
    /// nothing else fails if it hands over `RateLimitConfig::default()`
    /// instead: the section would parse, the limiter would run, and the
    /// configured number would simply never arrive.
    #[test]
    fn the_binary_feeds_the_configured_section_into_the_server_config() {
        let src = std::fs::read_to_string(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/src/bin/aleph-server/commands/start/mod.rs"
        ))
        .expect("the start command is readable from this test");
        let code = crate::utils::source_scan::strip_comment_lines(&src);

        let start = code
            .find("ServerConfig {")
            .expect("the boot mapping still builds a ServerConfig literal");
        let end = code[start..].find("};").expect("the literal is terminated") + start;
        let literal = &code[start..end];

        assert!(
            literal.contains("full_config.gateway.rate_limit"),
            "the boot mapping must read the parsed [gateway.rate_limit] \
             section; a `rate_limit: RateLimitConfig::default()` here leaves \
             the operator's numbers parsed and discarded"
        );
    }

    #[test]
    fn test_gateway_config_default() {
        let config = GatewayConfig::default();
        assert_eq!(config.max_connections, 1000);
        assert!(!config.allow_any_origin);
        assert!(config.allowed_origins.is_empty());
    }

    #[tokio::test]
    async fn node_registry_is_empty_on_fresh_server() {
        let server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        assert!(server.node_registry.list_environments().is_empty());
    }

    #[test]
    fn boot_gate_refuses_only_plaintext_non_loopback() {
        // Default loopback install: allowed.
        assert!(super::insecure_exposure_refused(true, false, false, false).is_none());
        // Non-loopback plaintext, no proxy, not allowed ⇒ refuse.
        assert!(super::insecure_exposure_refused(false, false, false, false).is_some());
        // Non-loopback but native TLS ⇒ allowed.
        assert!(super::insecure_exposure_refused(false, true, false, false).is_none());
        // Non-loopback behind trusted proxy ⇒ allowed.
        assert!(super::insecure_exposure_refused(false, false, true, false).is_none());
        // Non-loopback plaintext but explicitly allowed ⇒ allowed.
        assert!(super::insecure_exposure_refused(false, false, false, true).is_none());
    }

    /// The warning is about REACHABILITY, so the encrypted tiers must still
    /// produce one — the whole point is that clearing the boot gate is not the
    /// same as being unexposed. A test that only checked the plaintext arm
    /// would pass against a version that warns exactly where the server refuses
    /// to start, i.e. nowhere a running server can be observed.
    #[test]
    fn a_non_loopback_bind_warns_on_every_tier_that_actually_boots() {
        let loopback: std::net::SocketAddr = "127.0.0.1:18790".parse().unwrap();
        let lan: std::net::SocketAddr = "0.0.0.0:18790".parse().unwrap();

        // Zero-config desktop install has nothing to announce.
        assert!(super::network_exposure_warning(&loopback, false, false, false).is_none());
        assert!(super::network_exposure_warning(&loopback, true, false, false).is_none());

        for (tls, proxy, allow, clause) in [
            (true, false, false, "native TLS"),
            (false, true, false, "trusted reverse proxy"),
            (false, false, true, "PLAINTEXT"),
        ] {
            let msg = super::network_exposure_warning(&lan, tls, proxy, allow)
                .expect("a non-loopback bind that boots must warn");
            assert!(
                msg.contains(clause),
                "the transport tier must be named in the line: {msg}"
            );
            assert!(
                msg.contains("0.0.0.0:18790"),
                "the operator needs the address that is exposed: {msg}"
            );
        }

        // The combination the boot gate refuses prints the refusal, not this.
        assert!(super::network_exposure_warning(&lan, false, false, false).is_none());
    }

    #[tokio::test]
    async fn webhook_prefix_is_always_routed_and_404s_when_nothing_is_mounted() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        // The route is a constant, present with or without configured
        // channels. That is what lets a channel created at runtime become
        // reachable without a restart.
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = GatewayServer::new(addr);
        let router = server.build_router();

        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/none")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        // 404 from the dispatcher — NOT 405 from the SPA fallback. A 405 here
        // would mean the wildcard route is missing and the request fell through.
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    /// `/mcp` is a real route only when boot installed a face AND the two
    /// auth handles it needs. Without them the path falls through to the SPA
    /// fallback and never carries a session header.
    #[tokio::test]
    async fn mcp_route_is_mounted_only_when_a_face_and_auth_handles_are_set() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let init = serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
            "protocolVersion": "2025-03-26", "capabilities": {},
            "clientInfo": {"name": "t", "version": "0"}}});
        let post = || {
            let mut req = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .body(Body::from(serde_json::to_vec(&init).unwrap()))
                .unwrap();
            req.extensions_mut()
                .insert(axum::extract::ConnectInfo(SocketAddr::from((
                    [127, 0, 0, 1],
                    40000,
                ))));
            req
        };

        // Unmounted: nothing answers with a session.
        let bare = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let resp = bare.build_router().oneshot(post()).await.unwrap();
        assert!(resp.headers().get("mcp-session-id").is_none());

        // Mounted.
        let mut server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let store = Arc::new(crate::gateway::security::SecurityStore::in_memory().unwrap());
        server.set_security_store(store.clone());
        server.set_device_token_manager(Arc::new(
            crate::gateway::security::DeviceTokenManager::new(store),
        ));
        let cfg = crate::gateway::mcp_face::McpFaceConfig {
            enabled: true,
            expose: vec![],
        };
        let face = Arc::new(crate::gateway::mcp_face::McpFace::new(
            &cfg,
            Arc::new(
                crate::executor::BuiltinToolRegistry::with_config(Default::default())
                    .await
                    .unwrap(),
            ) as Arc<dyn crate::executor::ToolRegistry>,
            Vec::new(),
            None,
            None,
            server.operator_presence_probe(),
        ));
        server.set_mcp_face(face);
        let resp = server.build_router().oneshot(post()).await.unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        assert!(resp.headers().get("mcp-session-id").is_some());
    }

    /// The presence probe answers "operator" only for a handshaken connection
    /// whose resolved role is operator — the bit the MCP face turns into
    /// `unattended`.
    #[tokio::test]
    async fn operator_presence_probe_reads_the_connection_table() {
        let server = GatewayServer::new("127.0.0.1:0".parse().unwrap());
        let probe = server.operator_presence_probe();
        assert!(!probe().await, "empty table: nobody is present");

        let mut walled = ConnectionState::new("203.0.113.7".parse().unwrap(), false);
        walled.first_message = false;
        walled.caller_role = "guest".to_string();
        server
            .connections
            .write()
            .await
            .insert("c-guest".to_string(), walled);
        assert!(!probe().await, "a walled connection is not an operator");

        let mut pre_handshake = ConnectionState::new("127.0.0.1".parse().unwrap(), true);
        pre_handshake.first_message = true;
        server
            .connections
            .write()
            .await
            .insert("c-early".to_string(), pre_handshake);
        assert!(
            !probe().await,
            "a connection that has not completed connect does not count"
        );

        let mut op = ConnectionState::new("127.0.0.1".parse().unwrap(), true);
        op.first_message = false;
        op.caller_role = "operator".to_string();
        server
            .connections
            .write()
            .await
            .insert("c-op".to_string(), op);
        assert!(probe().await);
    }

    #[tokio::test]
    async fn set_webhook_mounts_makes_a_mounted_path_reachable() {
        use crate::gateway::channel::{ChannelId, ChannelState, ChannelStatus};
        use crate::gateway::webhook_receiver::{WebhookMountTable, WebhookReceiver};
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let state = ChannelState::new(8);
        state.set_status(ChannelStatus::Connected).await;
        let _rx = state.inbound_subscribe();

        // This test owns the route merge, not publication identity, so it binds
        // a permissive guard instead of a registry source.
        struct PermissiveGuard;
        #[async_trait::async_trait]
        impl crate::gateway::webhook_receiver::LegacyWebhookGuard for PermissiveGuard {
            async fn validate_legacy_webhook(
                &self,
                _channel_id: &ChannelId,
                _source_revision: u64,
            ) -> crate::gateway::channel::ChannelResult<()> {
                Ok(())
            }
        }
        let table = Arc::new(WebhookMountTable::guarded_by(Arc::new(PermissiveGuard)));
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let mut server = GatewayServer::new(addr);
        server.set_webhook_mounts(Arc::clone(&table));
        let router = server.build_router();

        // Mounted AFTER build_router: the router holds the table, not a snapshot.
        table
            .mount(crate::gateway::webhook_receiver::WebhookMount {
                handler: Arc::new(AlwaysOkHandler),
                inbound: state.sender(),
                status: state.status_handle(),
                channel_id: ChannelId::new("probe"),
                source_revision: 0,
            })
            .await;

        let body = br#"{"text":"hi"}"#.to_vec();
        let sig = WebhookReceiver::compute_signature("probe-secret", &body);
        let response = router
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/webhook/probe")
                    .header("x-webhook-signature", sig)
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn panel_spa_paths_are_untouched_by_the_webhook_route() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        // Confining webhooks to one prefix is what makes SPA shadowing
        // unexpressible: `path = "/settings"` can no longer become a real
        // POST-only route that turns `GET /settings` into 405.
        let addr: std::net::SocketAddr = "127.0.0.1:0".parse().unwrap();
        let server = GatewayServer::new(addr);
        let router = server.build_router();

        for path in ["/", "/settings"] {
            let response = router
                .clone()
                .oneshot(
                    Request::builder()
                        .method("GET")
                        .uri(path)
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_ne!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{path} must still reach the Panel fallback"
            );
        }
    }

    #[test]
    fn build_router_registers_no_second_route_under_the_webhook_prefix() {
        // matchit lets `/webhook/foo` coexist with `/webhook/{*rest}` — the more
        // specific static route simply wins, with NO panic. So a future gateway
        // route under this prefix would silently steal a channel's webhook path.
        // axum cannot be asked what is in its route table, so scan the source of
        // the only function that builds it.
        //
        // Boundary: this scans only `server/mod.rs`. A `/webhook/...` route
        // registered in a router merged in from another file (`openai_routes`,
        // `a2a_routes`, `artifact_routes`, the `/v1/admin`
        // nest) would NOT be caught — none exists today.
        //
        // The needles use the escaped-quote form (`.route(\"` here vs `.route("`
        // in the scanned text) precisely so the test does not match its own
        // source — correct but fragile; do not "clean up" that escaping.
        let src = include_str!("mod.rs");
        for (idx, line) in src.lines().enumerate() {
            let code = line.split("//").next().unwrap_or(line);
            let offends = code.contains(".route(\"/webhook")
                || code.contains(".nest(\"/webhook")
                || code.contains(".nest_service(\"/webhook");
            assert!(
                !offends,
                "server/mod.rs:{} registers a route under {}; channel webhooks \
                 must enter only through WebhookReceiver::router()",
                idx + 1,
                crate::gateway::webhook_receiver::WEBHOOK_ROUTE_PREFIX
            );
        }
    }

    /// Minimal `WebhookHandler` for router-level assertions: fixed secret,
    /// fixed path, produces no inbound messages so no subscriber is needed.
    struct AlwaysOkHandler;

    #[async_trait::async_trait]
    impl crate::gateway::webhook_receiver::WebhookHandler for AlwaysOkHandler {
        fn verify(&self, headers: &axum::http::HeaderMap, body: &[u8]) -> bool {
            let sig = headers
                .get("x-webhook-signature")
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            crate::gateway::webhook_receiver::WebhookReceiver::verify_signature(
                "probe-secret",
                body,
                sig,
            )
        }

        async fn handle(
            &self,
            _headers: &axum::http::HeaderMap,
            _body: axum::body::Bytes,
        ) -> crate::gateway::channel::ChannelResult<Vec<crate::gateway::channel::InboundMessage>>
        {
            Ok(vec![])
        }

        fn path(&self) -> &str {
            "/webhook/probe"
        }
    }
}

#[cfg(test)]
mod browser_viewer_issuer_tests;

#[cfg(test)]
mod channel_kind_tests {
    use super::*;
    use crate::gateway::surface::SurfaceKind;

    /// A connection whose ADDRESS is loopback but which is not local must not
    /// start as an operator.
    ///
    /// That pair is not hypothetical and it is not rare: it is what
    /// `trusted_proxy::resolve_client` produces for every client behind a
    /// same-host reverse proxy that does not send `X-Forwarded-For` — `ip`
    /// falls back to the proxy's own address (loopback) while `local` is
    /// false, because the hop is known to be a proxy. Deriving `caller_role`
    /// from the address rather than from the bit handed every internet client
    /// the zero-config operator grant, before any handshake.
    ///
    /// The guard is written on the PAIR rather than on either field alone,
    /// because either field alone reads as fine: a loopback address is normal,
    /// and `local: false` is normal. Only together do they name the bug.
    #[test]
    fn a_loopback_address_that_is_not_local_starts_as_guest() {
        let proxied = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
        assert_eq!(
            proxied.caller_role, "guest",
            "a client reached through a trusted proxy hop must start at the \
             login wall — its address is the proxy's, not its own"
        );

        // The control: without it the assertion above is also satisfied by a
        // constructor that returns "guest" for everyone, which would silently
        // lock the desktop App out of its own machine.
        let desktop = ConnectionState::new("127.0.0.1".parse().unwrap(), true);
        assert_eq!(
            desktop.caller_role, "operator",
            "the local desktop App over loopback is the implicit operator — \
             the zero-config grant this repo's trust model is built on"
        );
    }

    #[test]
    fn new_connection_has_no_channel_kind() {
        let cs = ConnectionState::new("127.0.0.1".parse().unwrap(), true);
        assert_eq!(cs.channel_kind, None);
    }

    #[test]
    fn channel_kind_is_settable() {
        let mut cs = ConnectionState::new("127.0.0.1".parse().unwrap(), true);
        cs.channel_kind = Some(SurfaceKind::Desktop);
        assert_eq!(cs.channel_kind, Some(SurfaceKind::Desktop));
    }
}

#[cfg(test)]
mod device_invalidation_tests {
    use super::*;

    fn authorized(conn: &str, device_id: Option<&str>) -> (String, ConnectionState) {
        let mut cs = ConnectionState::new("10.0.0.9".parse().unwrap(), false);
        cs.caller_role = "operator".to_string();
        cs.caller_user = Some(format!("u-{conn}"));
        cs.verified_user = device_id.map(|_| format!("u-{conn}"));
        cs.permissions = vec!["*".to_string()];
        cs.device_id = device_id.map(String::from);
        (conn.to_string(), cs)
    }

    #[tokio::test]
    async fn downgrades_only_the_revoked_device() {
        let conns: Arc<RwLock<HashMap<String, ConnectionState>>> = Arc::new(RwLock::new(
            [
                authorized("a", Some("device-7")),
                authorized("b", Some("device-7")),
                authorized("c", Some("device-8")),
                // Loopback / legacy-shared-token session: not device-bound.
                authorized("d", None),
            ]
            .into_iter()
            .collect(),
        ));

        assert_eq!(invalidate_device_sessions(&conns, "device-7").await, 2);

        let map = conns.read().await;
        for hit in ["a", "b"] {
            let s = &map[hit];
            assert_eq!(s.caller_role, "guest", "{hit} must fall behind the wall");
            assert_eq!(
                s.caller_user, None,
                "{hit} must lose its authenticated user alongside the role — \
                 caller_user is resolved together with caller_role"
            );
            assert!(s.permissions.is_empty(), "{hit} must lose event scope");
            assert_eq!(
                s.verified_user, None,
                "{hit} must lose its verified user alongside the role"
            );
        }
        for spared in ["c", "d"] {
            assert_eq!(
                map[spared].caller_role, "operator",
                "{spared} must be untouched by a per-device revoke"
            );
            assert_eq!(
                map[spared].caller_user,
                Some(format!("u-{spared}")),
                "{spared} must keep its authenticated user"
            );
            assert_eq!(
                map[spared].verified_user,
                (spared == "c").then(|| format!("u-{spared}")),
                "{spared} must keep its verified user untouched"
            );
        }
    }

    #[tokio::test]
    async fn revoking_a_device_with_no_open_session_is_a_no_op() {
        let conns: Arc<RwLock<HashMap<String, ConnectionState>>> = Arc::new(RwLock::new(
            [authorized("a", Some("device-7"))].into_iter().collect(),
        ));
        assert_eq!(invalidate_device_sessions(&conns, "device-99").await, 0);
        assert_eq!(conns.read().await["a"].caller_role, "operator");
    }
}
