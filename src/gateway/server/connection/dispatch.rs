//! Dispatch phase — JSON-RPC request parsing + middleware invocation.
//!
//! The ordinary executor revalidates a live peer here before using a handler
//! or returning a cached result. `dispatch_snapshot` then installs caller
//! scope and delegates through the existing middleware chain.

use std::{collections::HashMap, sync::Arc};

use aleph_protocol::panel_voice::{
    is_native_capture_method, VOICE_TURN_CANCEL_METHOD, VOICE_TURN_SYNTHESIZE_METHOD,
    VOICE_TURN_TRANSCRIBE_METHOD,
};
use tokio::sync::RwLock;
use tokio_util::sync::CancellationToken;

use crate::gateway::handlers::voice_turn::{VoiceIngress, VoiceRequestContext, VoiceTurnScopes};

use crate::gateway::middleware::MiddlewareChain;
use crate::gateway::panel_project_context::{PanelCallerContext, PanelRequestContext};
use crate::gateway::protocol::{
    JsonRpcRequest, JsonRpcResponse, ADMIN_REQUIRED_MESSAGE, AUTH_REQUIRED, PARSE_ERROR,
    PERMISSION_DENIED,
};
use crate::gateway::server::ConnectionState;

/// Scope `process_request` with the caller-identity task-locals + P1 scope
/// attribution that must surround every dispatched request. Single source of
/// truth shared by ordinary dispatch and compatibility callers. See
/// `src/gateway/CLAUDE.md` for the required caller scope around
/// `process_request`. `scope::with_scope` is the outermost
/// (4th) layer: a `caller_user` seeds a personal-scope attribution,
/// observable via `scope::current_scope` for the lifetime of this dispatch
/// (spec P1 §5).
///
/// `caller_verified_user` is the handshake-proved user (see
/// `CALLER_VERIFIED_USER`); `None` for every connection that did not prove one.
pub async fn dispatch_with_caller_context(
    text: &str,
    mc: &MiddlewareChain,
    caller_role: Option<String>,
    caller_user: Option<String>,
    caller_is_loopback: bool,
    caller_conn_id: Option<String>,
    caller_verified_user: Option<String>,
) -> String {
    dispatch_snapshot(
        text,
        mc,
        CallerSnapshot {
            role: caller_role,
            user: caller_user,
            verified_user: caller_verified_user,
            device_id: None,
            remote_workspace: Default::default(),
        },
        caller_is_loopback,
        caller_conn_id,
        None,
        None,
    )
    .await
}

async fn dispatch_snapshot(
    text: &str,
    mc: &MiddlewareChain,
    snapshot: CallerSnapshot,
    caller_is_loopback: bool,
    caller_conn_id: Option<String>,
    voice_context: Option<VoiceRequestContext>,
    bound: Option<&BoundPeer>,
) -> String {
    let authority = bound.map(|peer| &peer.authority);
    let desktop = matches!(authority, Some(BoundAuthority::Desktop(_)));
    let mut caller = if desktop
        || matches!(
            authority,
            Some(BoundAuthority::Web(super::web_v1::WebAuthority::Loopback(
                _
            )))
        ) {
        PanelCallerContext::local_owner()
    } else {
        PanelCallerContext::authenticated(viewer_principal(&snapshot), snapshot.device_id.clone())
    };
    caller.desktop_ipc = desktop;
    caller = caller.with_features(snapshot.features(bound));
    let context = mc.panel_context(caller);
    crate::gateway::caller_identity::with_verified_caller_identity(
        snapshot.role.clone(),
        snapshot.user.clone(),
        caller_is_loopback,
        caller_conn_id,
        snapshot.verified_user.clone(),
        process_request_with_context(text, mc, context, voice_context),
    )
    .await
}

/// One consistent read of a connection's per-request identity (role, user and
/// handshake-verified user all come from the SAME `ConnectionState` read).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CallerSnapshot {
    pub role: Option<String>,
    pub user: Option<String>,
    pub verified_user: Option<String>,
    pub device_id: Option<String>,
    pub(crate) remote_workspace: crate::gateway::server::RemoteWorkspace,
}

impl CallerSnapshot {
    fn features<'a>(
        &'a self,
        bound: Option<&'a BoundPeer>,
    ) -> &'a [aleph_protocol::system_hello::Feature] {
        bound.map_or(&self.remote_workspace.features, |peer| &peer.granted)
    }

    fn from_state(state: &ConnectionState) -> Self {
        Self {
            role: Some(state.caller_role.clone()),
            user: state.caller_user.clone(),
            verified_user: state.verified_user.clone(),
            device_id: state.device_id.clone(),
            remote_workspace: state.remote_workspace.clone(),
        }
    }

    /// Read the live connection state. A missing entry (pre-handshake, probe
    /// or already torn down) defaults by network position exactly as the old
    /// per-field reads did -- loopback operator/owner, remote guest -- and
    /// NEVER carries a verified user (no fallback).
    pub async fn read(
        connections: &RwLock<HashMap<String, ConnectionState>>,
        conn_id: &str,
        client_is_local: bool,
    ) -> Self {
        let conns = connections.read().await;
        match conns.get(conn_id) {
            Some(state) => Self::from_state(state),
            None => Self {
                role: Some(if client_is_local { "operator" } else { "guest" }.to_string()),
                user: client_is_local
                    .then(|| crate::gateway::security::store::OWNER_USER_ID.to_string()),
                verified_user: None,
                device_id: None,
                remote_workspace: Default::default(),
            },
        }
    }
}

type ConnectionTable = RwLock<HashMap<String, ConnectionState>>;

use crate::config::types::policies::PanelIngress;

#[derive(Clone, PartialEq, Eq)]
enum PanelProof {
    Desktop,
    Device {
        token_id: String,
        device_id: String,
        browser_expiry: Option<tokio::time::Instant>,
    },
}

/// A process-local source, revalidated under both guards at every effect.
#[derive(Clone)]
pub(crate) struct PanelShellOrigin {
    workspace: crate::gateway::server::RemoteWorkspace,
    pub(crate) disconnected: CancellationToken,
    workspace_guard: Option<CancellationToken>,
    connections: Arc<ConnectionTable>,
    conn_id: String,
    store: Arc<crate::gateway::security::SecurityStore>,
    proof: PanelProof,
    user: crate::gateway::security::store::ActiveUser,
}

pub(crate) struct PanelShellGuard<'a> {
    // Drop the database reservation before releasing the connection guard.
    account: crate::gateway::security::store::ShellAccountGuard<'a>,
    proof: &'a PanelProof,
    _connection: tokio::sync::RwLockReadGuard<'a, HashMap<String, ConnectionState>>,
}

impl PanelShellGuard<'_> {
    pub(crate) fn account(&self) -> &crate::gateway::security::store::ShellAccountGuard<'_> {
        &self.account
    }

    pub(crate) fn role_at_effect(&self) -> Option<crate::gateway::security::store::UserRole> {
        if let PanelProof::Device {
            browser_expiry: Some(end),
            ..
        } = self.proof
        {
            if *end <= tokio::time::Instant::now() {
                return None;
            }
        }
        self.account.role_at_effect()
    }

    #[cfg(target_os = "linux")]
    pub(crate) fn bound_attempt(
        &self,
        attempt: crate::sandbox::shell_input::ShellPipeAttempt,
    ) -> Result<
        crate::sandbox::shell_input::ShellPipeAttempt,
        crate::sandbox::shell_input::ShellEffectDenied,
    > {
        use crate::sandbox::shell_input::ShellEffectDenied;
        let PanelProof::Device { browser_expiry, .. } = self.proof else {
            return Ok(attempt);
        };
        let expiry = self.account.expiry().ok_or(ShellEffectDenied::Expired)?;
        let attempt = attempt.with_account_expiry(expiry);
        if let Some(end) = browser_expiry {
            let now = std::time::SystemTime::now();
            let left = end
                .checked_duration_since(tokio::time::Instant::now())
                .ok_or(ShellEffectDenied::Expired)?;
            return Ok(attempt
                .with_account_expiry(now.checked_add(left).ok_or(ShellEffectDenied::Expired)?));
        }
        Ok(attempt)
    }
}

impl PanelShellOrigin {
    pub(crate) fn catalog_access(&self) -> crate::workbench::CatalogAccess {
        crate::gateway::panel_project_context::catalog_access(&self.workspace.features)
    }

    pub(in crate::gateway) fn admits_chat_answer(&self) -> bool {
        crate::gateway::panel_project_context::admits_chat_answer(&self.workspace.features)
    }

    pub(in crate::gateway) fn admits_workspace_apps(&self) -> bool {
        aleph_protocol::system_hello::admits_workspace_apps(&self.workspace.features)
    }

    pub(in crate::gateway) fn admits_design_review(&self) -> bool {
        aleph_protocol::system_hello::admits_design_review(&self.workspace.features)
    }

    pub(in crate::gateway) fn admits_selection(&self, version: u8) -> bool {
        use aleph_protocol::system_hello::Feature;
        self.admits_chat_answer()
            && match version {
                1 => self.source_access().sheets,
                2 => self
                    .workspace
                    .features
                    .contains(&Feature::WorkspaceSelectionV2),
                3 => {
                    use aleph_protocol::{
                        system_hello::admits_selection_v3, workbench::selection::Component,
                    };
                    admits_selection_v3(&self.workspace.features, &Component::Paragraph)
                        || admits_selection_v3(&self.workspace.features, &Component::Chart)
                }
                4 => aleph_protocol::system_hello::admits_selection_v4(&self.workspace.features),
                _ => false,
            }
    }

    pub(in crate::gateway) fn admits_selection_source(
        &self,
        selection: &aleph_protocol::workbench::selection::Selection,
    ) -> bool {
        if selection.version == 4 {
            return self.admits_selection(4) && selection.valid_shape();
        }
        if selection.version != 3 {
            return self.admits_selection(selection.version);
        }
        selection.valid_shape()
            && selection.items.iter().all(|item| {
                aleph_protocol::system_hello::admits_selection_v3(
                    &self.workspace.features,
                    &item.component,
                )
            })
    }

    pub(crate) fn source_access(&self) -> crate::workbench::SourceAccess {
        use aleph_protocol::system_hello::Feature;
        let features = &self.workspace.features;
        crate::workbench::SourceAccess {
            sheets: features.contains(&Feature::WorkspaceSheetV1),
            documents: features.contains(&Feature::WorkspaceDocumentV1),
            trade: features.contains(&Feature::WorkspaceTradeV1),
        }
    }

    pub(crate) fn into_catalog_origin(mut self) -> Option<Self> {
        if !self.catalog_access().v2 {
            return None;
        }
        if matches!(self.proof, PanelProof::Device { .. }) {
            self.workspace_guard = Some(self.workspace.lifetime.clone()?);
        }
        Some(self)
    }

    pub(crate) fn shell_queue(&self) -> &Arc<tokio::sync::Mutex<()>> {
        &self.store.shell_queue
    }

    pub(crate) fn guided_actor(&self) -> Option<crate::gateway::security::store::guided::Actor> {
        use crate::gateway::security::store::guided::Actor;
        drop(self.try_effect_guard().ok()?);
        let actor = match &self.proof {
            PanelProof::Desktop => Actor::desktop(&self.store),
            PanelProof::Device {
                token_id,
                device_id,
                ..
            } => Actor::from_connection(&self.store, token_id, device_id),
        }
        .ok()?;
        (actor.user() == self.user.id).then_some(actor)
    }
    pub(crate) fn guided_store(&self) -> &crate::gateway::security::SecurityStore {
        &self.store
    }

    pub(crate) fn connection_id(&self) -> &str {
        &self.conn_id
    }

    pub(crate) fn ingress(&self) -> PanelIngress {
        match self.proof {
            PanelProof::Desktop => PanelIngress::DesktopIpc,
            PanelProof::Device { .. } => PanelIngress::GatewayPanel,
        }
    }

    pub(crate) fn trade_viewer_cancelled(&self) -> bool {
        self.disconnected.is_cancelled()
            || self
                .workspace_guard
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
    }

    fn matches_live_connection(&self, state: &ConnectionState) -> bool {
        if self.trade_viewer_cancelled()
            || self
                .workspace_guard
                .as_ref()
                .is_some_and(|grant| state.remote_workspace.lifetime.as_ref() != Some(grant))
            || state.disconnected.is_cancelled()
            || state.first_message
            || state.caller_role != self.user.role.wire_role()
            || state.caller_user.as_deref() != Some(&self.user.id)
        {
            return false;
        }
        match &self.proof {
            PanelProof::Desktop => {
                state.verified_user.is_none()
                    && state.device_id.is_none()
                    && state.verified_device_token_id.is_none()
            }
            PanelProof::Device {
                token_id,
                device_id,
                browser_expiry,
            } => {
                state.verified_user.as_deref() == Some(&self.user.id)
                    && state.device_id.as_ref() == Some(device_id)
                    && match browser_expiry {
                        Some(end) => {
                            *end > tokio::time::Instant::now()
                                && state.verified_device_token_id.is_none()
                        }
                        None => state.verified_device_token_id.as_ref() == Some(token_id),
                    }
            }
        }
    }

    #[cfg(test)]
    pub(crate) async fn block_answer_connection(&self) -> impl Drop + '_ {
        self.connections.write().await
    }

    #[cfg(test)]
    pub(crate) async fn still_connected(&self) -> bool {
        self.try_effect_guard().is_ok()
    }

    pub(crate) fn same_connection(&self, current: &Self) -> bool {
        Arc::ptr_eq(&self.connections, &current.connections)
            && Arc::ptr_eq(&self.store, &current.store)
            && self.conn_id == current.conn_id
            && self.proof == current.proof
            && !self.disconnected.is_cancelled()
            && !current.disconnected.is_cancelled()
            && self.user == current.user
    }

    pub(crate) fn user_id(&self) -> &str {
        &self.user.id
    }

    pub(crate) fn try_effect_guard(
        &self,
    ) -> Result<PanelShellGuard<'_>, crate::sandbox::shell_lifecycle::ShellEffectDenied> {
        use crate::sandbox::shell_lifecycle::ShellEffectDenied;

        let connection = self
            .connections
            .try_read()
            .map_err(|_| ShellEffectDenied::Busy)?;
        let state = connection
            .get(&self.conn_id)
            .ok_or(ShellEffectDenied::Stale)?;
        if !self.matches_live_connection(state) {
            return Err(ShellEffectDenied::Stale);
        }
        // Device revocation already orders its two authorities this way.
        let account = match &self.proof {
            PanelProof::Desktop => self.store.try_desktop_shell_guard(&self.user),
            PanelProof::Device {
                token_id,
                device_id,
                ..
            } => self.store.try_shell_account_guard(
                token_id,
                device_id,
                &self.user.id,
                self.user.role,
            ),
        }
        .map_err(|error| match error.sqlite_error_code() {
            Some(rusqlite::ErrorCode::DatabaseBusy | rusqlite::ErrorCode::DatabaseLocked) => {
                ShellEffectDenied::Busy
            }
            _ => ShellEffectDenied::Stale,
        })?
        .ok_or(ShellEffectDenied::Stale)?;
        if !account.matches_authority(&self.user) {
            return Err(ShellEffectDenied::Stale);
        }
        Ok(PanelShellGuard {
            account,
            proof: &self.proof,
            _connection: connection,
        })
    }
}

tokio::task_local! {
    pub(crate) static PANEL_SHELL_ORIGIN: Option<PanelShellOrigin>;
}

pub(crate) fn current_panel_shell_origin() -> Option<PanelShellOrigin> {
    PANEL_SHELL_ORIGIN.try_with(Clone::clone).ok().flatten()
}

#[derive(Clone)]
pub(super) struct DispatchPeer {
    management: Option<tokio::sync::watch::Receiver<()>>,
    room_request_scope: uuid::Uuid,
    pub(super) connections: Arc<ConnectionTable>,
    pub(super) conn_id: String,
    legacy_loopback: bool,
    bound: Option<BoundPeer>,
    paired_panel_store: Option<Arc<crate::gateway::security::SecurityStore>>,
}

#[derive(Clone)]
struct BoundPeer {
    expected: CallerSnapshot,
    authority: BoundAuthority,
    cancellation: CancellationToken,
    live_events: bool,
    granted: Vec<aleph_protocol::system_hello::Feature>,
    /// This connection's whole-turn scopes; shared by every request it sends.
    turns: Arc<VoiceTurnScopes>,
}

#[derive(Clone)]
enum BoundAuthority {
    Web(super::web_v1::WebAuthority),
    #[cfg(any(unix, windows))]
    Desktop(Arc<crate::gateway::security::SecurityStore>),
    #[cfg(test)]
    Fixture,
}

pub(super) fn active_local_owner(
    store: &crate::gateway::security::SecurityStore,
) -> Option<&'static str> {
    use crate::gateway::security::store::{UserStatus, OWNER_USER_ID};
    let owner = store.get_user(OWNER_USER_ID).ok()??;
    (owner.status == UserStatus::Active).then(|| owner.role.wire_role())
}

#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn device_trade_test_origin(
    id: &str,
    web: bool,
) -> (PanelShellOrigin, Arc<ConnectionTable>) {
    use aleph_protocol::system_hello::Feature;
    device_workbench_test_origin(
        id,
        web,
        vec![Feature::WorkspaceV1, Feature::WorkspaceTradeV1],
        "workbench.trade",
    )
    .await
}

#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn device_workbench_test_origin(
    id: &str,
    web: bool,
    granted: Vec<aleph_protocol::system_hello::Feature>,
    method: &str,
) -> (PanelShellOrigin, Arc<ConnectionTable>) {
    use crate::gateway::security::{store::OWNER_USER_ID, DeviceTokenManager, SecurityStore};
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let manager = DeviceTokenManager::new(store.clone());
    let ticket = manager
        .create_bootstrap_ticket(None, Some(OWNER_USER_ID))
        .unwrap();
    let paired = manager
        .exchange_bootstrap_ticket(&ticket, Some(id.into()), None, None)
        .unwrap();
    let verified = manager
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    let (peer, start, table) = if web {
        let binding = super::web_v1::WebAuthority::Device(
            crate::gateway::security::authorization::BrowserBinding {
                store,
                origin: "http://localhost".into(),
                token_id: verified.token_id,
                device_id: verified.device_id,
                user: OWNER_USER_ID.into(),
                expires: tokio::time::Instant::now() + std::time::Duration::from_secs(60),
            },
        );
        let start = binding.bind(&mut state, binding.current_role().unwrap(), &granted);
        let table = Arc::new(RwLock::new(HashMap::from([(id.into(), state)])));
        let peer = DispatchPeer::web(
            table.clone(),
            id.into(),
            start.clone(),
            binding,
            CancellationToken::new(),
            true,
        )
        .with_features(granted);
        (peer, start, table)
    } else {
        state.first_message = false;
        state.caller_user = Some(OWNER_USER_ID.into());
        state.verified_user = state.caller_user.clone();
        state.caller_role = active_local_owner(&store).unwrap().into();
        state.device_id = Some(verified.device_id);
        state.verified_device_token_id = Some(verified.token_id);
        state.replace_remote_workspace(granted);
        let start = CallerSnapshot::from_state(&state);
        let table = Arc::new(RwLock::new(HashMap::from([(id.into(), state)])));
        let peer = DispatchPeer::panel(table.clone(), id.into(), false, Some(store));
        (peer, start, table)
    };
    let origin = peer.workbench_origin(&start, method).await.unwrap();
    assert!(origin.try_effect_guard().is_ok());
    (origin, table)
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn workbench_catalog_rechecks_remote_handshake_and_source_permissions() {
    use aleph_protocol::system_hello::Feature;
    for web in [false, true] {
        for (feature, expected) in [
            (Feature::WorkspaceSheetV1, (true, false, false)),
            (Feature::WorkspaceDocumentV1, (false, true, false)),
            (Feature::WorkspaceTradeV1, (false, false, true)),
        ] {
            let features = vec![
                Feature::WorkspaceV1,
                Feature::WorkspaceCatalogV1,
                Feature::WorkspaceCatalogV2,
                feature,
            ];
            let (origin, table) =
                device_workbench_test_origin("catalog", web, features.clone(), "chat.send").await;
            let catalog = origin.clone().into_catalog_origin().unwrap();
            let access = catalog.source_access();
            assert_eq!((access.sheets, access.documents, access.trade), expected);
            assert!(catalog.try_effect_guard().is_ok());
            table
                .write()
                .await
                .get_mut("catalog")
                .unwrap()
                .replace_remote_workspace(features);
            assert!(catalog.try_effect_guard().is_err());
            assert!(origin.try_effect_guard().is_ok());
        }
    }
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn shell_guided_actor_scope_requires_verified_desktop_without_a_token() {
    use crate::gateway::caller_identity::{with_caller_identity, with_local_desktop_owner};
    use crate::gateway::security::{store::OWNER_USER_ID, SecurityStore};
    let root = tempfile::tempdir().unwrap();
    let store = Arc::new(SecurityStore::open(root.path().join("security.db")).unwrap());
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    state.first_message = false;
    state.caller_role = active_local_owner(&store).unwrap().into();
    state.caller_user = Some(OWNER_USER_ID.into());
    let start = CallerSnapshot::from_state(&state);
    let table = Arc::new(RwLock::new(HashMap::from([("desktop".to_owned(), state)])));
    let cancel = CancellationToken::new();
    let desktop = DispatchPeer::desktop(
        table.clone(),
        "desktop".to_owned(),
        store.clone(),
        cancel.clone(),
        true,
    );
    let origin = desktop.panel_shell_origin(&start).await.unwrap();
    let web = DispatchPeer::panel(table, "desktop".to_owned(), true, Some(store));
    assert!(web.panel_shell_origin(&start).await.is_none());
    with_caller_identity(
        Some("operator".into()),
        Some(OWNER_USER_ID.into()),
        true,
        Some("desktop".into()),
        async {
            assert!(origin.guided_actor().is_none());
            with_local_desktop_owner(async {
                assert_eq!(origin.guided_actor().unwrap().user(), OWNER_USER_ID);
                cancel.cancel();
                assert!(origin.guided_actor().is_none());
            })
            .await;
        },
    )
    .await;
}

#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn workbench_test_origin(id: &str) -> PanelShellOrigin {
    workbench_test_origin_with_features(id, vec![]).await
}

#[cfg(all(test, any(unix, windows)))]
pub(crate) async fn workbench_test_origin_with_features(
    id: &str,
    features: Vec<aleph_protocol::system_hello::Feature>,
) -> PanelShellOrigin {
    use crate::gateway::security::{store::OWNER_USER_ID, SecurityStore};
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    state.first_message = false;
    state.caller_role = active_local_owner(&store).unwrap().into();
    state.caller_user = Some(OWNER_USER_ID.into());
    let start = CallerSnapshot::from_state(&state);
    let table = Arc::new(RwLock::new(HashMap::from([(id.into(), state)])));
    let cancel = CancellationToken::new();
    let peer = DispatchPeer::desktop(table.clone(), id.into(), store, cancel.clone(), true);
    peer.with_features(features)
        .panel_shell_origin(&start)
        .await
        .unwrap()
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn workbench_busy_connection_is_unavailable_but_revoked_origin_is_denied() {
    use crate::capability::{
        ownership::OwnershipTree,
        projection_host::{set_projection_host, ProjectionHost},
    };
    use crate::gateway::{
        caller_identity::{CALLER_ROLE, CALLER_USER},
        handlers::workbench::{handle, PANEL},
        protocol::{JsonRpcRequest, SERVICE_UNAVAILABLE},
        router::SessionKey,
        security::{store::OWNER_USER_ID, SecurityStore},
        session_store::{
            file_backend::{FileSessionStore, FileSessionStoreConfig},
            SessionStore,
        },
    };
    use serde_json::json;

    if !crate::utils::test_process::in_fresh_test_process().await {
        return;
    }
    let _home = crate::utils::paths::IsolatedAlephHome::new();
    let _events = crate::session::store::install_test_event_store();
    let host = ProjectionHost::mount(
        crate::tools::registry::ToolHandlerRegistry::new(),
        Arc::new(OwnershipTree::new()),
    );
    host.mount_gateway_resources().unwrap();
    set_projection_host(host.clone());
    let temp = tempfile::tempdir().unwrap();
    let sessions = Arc::new(
        FileSessionStore::new(FileSessionStoreConfig {
            base_dir: temp.path().into(),
            ..Default::default()
        })
        .unwrap(),
    );
    let key = SessionKey::main("workbench-busy");
    crate::scope::with_scope(
        Some(crate::scope::ScopeAttribution::personal(OWNER_USER_ID)),
        sessions.get_or_create(&key),
    )
    .await
    .unwrap();
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let mut state = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    state.first_message = false;
    state.caller_role = active_local_owner(&store).unwrap().into();
    state.caller_user = Some(OWNER_USER_ID.into());
    let start = CallerSnapshot::from_state(&state);
    let table = Arc::new(RwLock::new(HashMap::from([("desktop".into(), state)])));
    let cancel = CancellationToken::new();
    let peer = DispatchPeer::desktop(table.clone(), "desktop".into(), store, cancel.clone(), true);
    let origin = peer.panel_shell_origin(&start).await.unwrap();
    let call = |method: &str, params: serde_json::Value| {
        let request = JsonRpcRequest::with_id(method, Some(params), json!(1));
        CALLER_USER.scope(
            Some(OWNER_USER_ID.into()),
            CALLER_ROLE.scope(
                Some("operator".into()),
                PANEL.scope(
                    (
                        origin.clone(),
                        true,
                        false,
                        false,
                        true,
                        false,
                        Default::default(),
                    ),
                    handle(request, sessions.clone()),
                ),
            ),
        )
    };
    let list = || {
        call(
            "workbench.list",
            json!({"session":key.to_key_string(),"presentation":"editor"}),
        )
    };
    assert!(list().await.result.is_some());
    let path = crate::gateway::session_store::file_backend::session_dir_for(
        temp.path(),
        &key.to_key_string(),
    )
    .join("metadata.json");
    let saved = std::fs::read(&path).unwrap();
    std::fs::write(&path, b"{").unwrap();
    let fault = list().await.error.unwrap();
    std::fs::remove_file(&path).unwrap();
    assert_eq!(list().await.error.unwrap().code, -32009);
    std::fs::write(&path, saved).unwrap();
    assert!(list().await.result.is_some());
    let writer = table.write().await;
    assert!(matches!(
        origin.try_effect_guard(),
        Err(crate::sandbox::shell_lifecycle::ShellEffectDenied::Busy)
    ));
    assert_eq!(list().await.error.unwrap().code, SERVICE_UNAVAILABLE);
    drop(writer);
    let account = origin.try_effect_guard().unwrap();
    assert_eq!(list().await.error.unwrap().code, SERVICE_UNAVAILABLE);
    drop(account);
    assert!(list().await.result.is_some());
    let instance = sessions.workbench_instance(&key).await.unwrap();
    let resource = json!({"session":key.to_key_string(),"kind":"simulation","id":"a"});
    let mut create = json!({"session_instance":instance,"key":resource,"base_revision":"0","cursor":0,"request_id":"create","dataset_id":"example","command":{"type":"create","csv":include_str!("../../../../qa/workbench/market.csv"),"initial_cash":"100"}});
    let writer = table.write().await;
    let busy = call("workbench.trade", create.clone()).await.error.unwrap();
    drop(writer);
    assert_eq!(busy.code, SERVICE_UNAVAILABLE);
    assert_eq!(
        call(
            "workbench.receipt",
            json!({"key":resource,"request_id":"create"})
        )
        .await
        .result,
        Some(json!(null))
    );
    assert_eq!(
        (fault.code, busy.data),
        (SERVICE_UNAVAILABLE, Some(json!({"outcome":"not_executed"})))
    );
    assert!(call("workbench.trade", create.clone())
        .await
        .result
        .is_some());
    let attach = json!({"session_instance":instance,"key":resource,"command":{"type":"attach","view_id":"v"}});
    assert!(call("workbench.trade", attach).await.error.is_none());
    create["request_id"] = json!("play");
    create["base_revision"] = json!("1");
    create["cursor"] = json!(2);
    create["command"] = json!({"type":"play"});
    assert!(call("workbench.trade", create.clone())
        .await
        .result
        .is_some());
    let read = || call("workbench.get", json!({"key":resource}));
    assert_eq!(read().await.result.unwrap()["body"]["playing"], true);
    cancel.cancel();
    assert_eq!(list().await.error.unwrap().code, -32009);
    assert_eq!(
        call("workbench.trade", create).await.error.unwrap().code,
        -32009
    );
    host.close_and_await().await;
    assert_eq!(read().await.error.unwrap().code, SERVICE_UNAVAILABLE);
}

#[cfg(all(test, any(unix, windows)))]
#[tokio::test]
async fn shell_policy_queued_owner_change() {
    use crate::config::types::policies::PanelIngress;
    use crate::gateway::security::store::{SecurityStore, OWNER_USER_ID};
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    let mut row = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    row.first_message = false;
    row.caller_user = Some(OWNER_USER_ID.to_owned());
    row.caller_role = active_local_owner(&store).unwrap().to_owned();
    let start = CallerSnapshot::from_state(&row);
    let table = Arc::new(RwLock::new(HashMap::from([("test".to_owned(), row)])));
    let cancel = CancellationToken::new();
    let peer = DispatchPeer::desktop(table.clone(), "test".into(), store, cancel.clone(), true);
    let origin = peer.panel_shell_origin(&start).await.unwrap();
    assert_eq!(origin.ingress(), PanelIngress::DesktopIpc);
    assert!(origin.try_effect_guard().is_ok());
    let unbound = DispatchPeer::legacy(table.clone(), "test".into(), true);
    assert!(unbound.panel_shell_origin(&start).await.is_none());
    table.write().await.get_mut("test").unwrap().caller_user = Some("changed".into());
    assert!(origin.try_effect_guard().is_err());
    table.write().await.get_mut("test").unwrap().caller_user = start.user.clone();
    cancel.cancel();
    assert!(origin.try_effect_guard().is_err());
}

#[cfg(test)]
#[tokio::test]
async fn shell_policy_missing_or_spoofed_origin() {
    use super::web_v1::WebAuthority;
    use crate::gateway::security::{
        authorization::BrowserBinding,
        store::{SecurityStore, UserRole},
        DeviceTokenManager,
    };
    let store = Arc::new(SecurityStore::in_memory().unwrap());
    store
        .create_user("alice", "Alice", UserRole::Member)
        .unwrap();
    let manager = DeviceTokenManager::new(store.clone());
    let ticket = manager
        .create_bootstrap_ticket(None, Some("alice"))
        .unwrap();
    let paired = manager
        .exchange_bootstrap_ticket(&ticket, Some("device-alice".into()), None, None)
        .unwrap();
    let credential = manager
        .validate_device_token(&paired.device_token)
        .unwrap()
        .unwrap();
    let mut row = ConnectionState::new("127.0.0.1".parse().unwrap(), false);
    row.first_message = false;
    row.caller_user = Some("alice".into());
    row.verified_user = row.caller_user.clone();
    row.caller_role = "member".into();
    row.device_id = Some("device-alice".into());
    let start = CallerSnapshot::from_state(&row);
    let table = Arc::new(RwLock::new(HashMap::from([("browser".to_owned(), row)])));
    let unbound = DispatchPeer::legacy(table.clone(), "browser".into(), true);
    assert!(unbound.panel_shell_origin(&start).await.is_none());
    let make_peer = |expires| {
        DispatchPeer::web(
            table.clone(),
            "browser".into(),
            start.clone(),
            WebAuthority::Device(BrowserBinding {
                store: store.clone(),
                origin: "https://localhost".into(),
                token_id: credential.token_id.clone(),
                device_id: "device-alice".into(),
                user: "alice".into(),
                expires,
            }),
            CancellationToken::new(),
            true,
        )
    };
    let now = tokio::time::Instant::now();
    assert!(make_peer(now).panel_shell_origin(&start).await.is_none());
    let peer = make_peer(now + std::time::Duration::from_secs(60));
    let mut forged = start.clone();
    forged.user = Some("owner".into());
    assert!(peer.panel_shell_origin(&forged).await.is_none());
    let origin = peer.panel_shell_origin(&start).await.unwrap();
    assert_eq!(origin.ingress(), PanelIngress::GatewayPanel);
    assert!(origin.try_effect_guard().is_ok());
    store.revoke_device_token(&credential.token_id).unwrap();
    assert!(origin.try_effect_guard().is_err());
}

impl DispatchPeer {
    pub(super) fn with_features(
        mut self,
        granted: Vec<aleph_protocol::system_hello::Feature>,
    ) -> Self {
        if let Some(bound) = &mut self.bound {
            bound.granted = granted;
        }
        self
    }

    pub(super) fn legacy(
        connections: Arc<ConnectionTable>,
        conn_id: String,
        legacy_loopback: bool,
    ) -> Self {
        Self {
            connections,
            conn_id,
            legacy_loopback,
            bound: None,
            paired_panel_store: None,
            management: None,
            room_request_scope: uuid::Uuid::new_v4(),
        }
    }

    pub(super) fn bind_management(&mut self) -> tokio::sync::watch::Sender<()> {
        let (lifetime, receiver) = tokio::sync::watch::channel(());
        self.management = Some(receiver);
        lifetime
    }

    pub(super) fn panel(
        connections: Arc<ConnectionTable>,
        conn_id: String,
        legacy_loopback: bool,
        store: Option<Arc<crate::gateway::security::SecurityStore>>,
    ) -> Self {
        Self {
            paired_panel_store: store,
            ..Self::legacy(connections, conn_id, legacy_loopback)
        }
    }

    pub(super) async fn admits_selection_source(
        &self,
        start: &CallerSnapshot,
        mc: &MiddlewareChain,
        selection: &aleph_protocol::workbench::selection::Selection,
    ) -> bool {
        self.chat_origin(start, mc)
            .await
            .and_then(PanelShellOrigin::into_catalog_origin)
            .is_some_and(|origin| origin.admits_selection_source(selection))
    }

    async fn chat_origin(
        &self,
        start: &CallerSnapshot,
        mc: &MiddlewareChain,
    ) -> Option<PanelShellOrigin> {
        let mut origin = self.panel_shell_origin(start).await?;
        // The immutable handler registry belongs to this transport, not the handshake.
        let mounted = mc.selection_methods_mounted();
        origin.workspace.features.retain(|feature| {
            use aleph_protocol::system_hello::Feature;
            match feature {
                Feature::WorkspaceSelectionV2 | Feature::WorkspaceSelectionV3 => mounted,
                Feature::WorkspaceSelectionV4 => mounted && mc.research_queries_mounted(),
                _ => true,
            }
        });
        Some(origin)
    }

    async fn workbench_origin(
        &self,
        start: &CallerSnapshot,
        method: &str,
    ) -> Option<PanelShellOrigin> {
        let mut origin = self.panel_shell_origin(start).await?;
        if method == "workbench.trade" && matches!(origin.proof, PanelProof::Device { .. }) {
            if !origin.source_access().trade {
                return None;
            }
            origin.workspace_guard = Some(start.remote_workspace.lifetime.clone()?);
        }
        Some(origin)
    }

    async fn panel_shell_origin(&self, start: &CallerSnapshot) -> Option<PanelShellOrigin> {
        use super::web_v1::WebAuthority;
        use crate::gateway::security::store::OWNER_USER_ID;
        let table = self.connections.read().await;
        let state = table.get(&self.conn_id)?;
        if &CallerSnapshot::from_state(state) != start {
            return None;
        }
        let user_id = state.caller_user.clone()?;
        let (store, proof, disconnected) = match &self.bound {
            Some(bound) => {
                let (store, proof) = match &bound.authority {
                    #[cfg(any(unix, windows))]
                    BoundAuthority::Desktop(store) if user_id == OWNER_USER_ID => {
                        (store.clone(), PanelProof::Desktop)
                    }
                    BoundAuthority::Web(WebAuthority::Device(binding))
                        if binding.user == user_id =>
                    {
                        (
                            binding.store.clone(),
                            PanelProof::Device {
                                token_id: binding.token_id.clone(),
                                device_id: binding.device_id.clone(),
                                browser_expiry: Some(binding.expires),
                            },
                        )
                    }
                    _ => return None,
                };
                (store, proof, bound.cancellation.child_token())
            }
            None => (
                self.paired_panel_store.clone()?,
                PanelProof::Device {
                    token_id: state.verified_device_token_id.clone()?,
                    device_id: state.device_id.clone()?,
                    browser_expiry: None,
                },
                state.disconnected.child_token(),
            ),
        };
        drop(table);
        let user = store.capture_active_user(&user_id)?;
        let origin = PanelShellOrigin {
            workspace: crate::gateway::server::RemoteWorkspace {
                features: start.features(self.bound.as_ref()).to_vec(),
                lifetime: start.remote_workspace.lifetime.clone(),
            },
            disconnected,
            workspace_guard: None,
            connections: self.connections.clone(),
            conn_id: self.conn_id.clone(),
            store,
            proof,
            user,
        };
        let live = self.connections.read().await;
        origin
            .matches_live_connection(live.get(&self.conn_id)?)
            .then_some(origin)
    }

    pub(super) fn web(
        connections: Arc<ConnectionTable>,
        conn_id: String,
        expected: CallerSnapshot,
        binding: super::web_v1::WebAuthority,
        cancellation: CancellationToken,
        live_events: bool,
    ) -> Self {
        Self {
            bound: Some(BoundPeer {
                expected,
                authority: BoundAuthority::Web(binding),
                cancellation,
                live_events,
                granted: Vec::new(),
                turns: Default::default(),
            }),
            ..Self::legacy(connections, conn_id, false)
        }
    }

    #[cfg(any(unix, windows))]
    pub(super) fn desktop(
        connections: Arc<ConnectionTable>,
        conn_id: String,
        owner_store: Arc<crate::gateway::security::SecurityStore>,
        cancellation: CancellationToken,
        live_events: bool,
    ) -> Self {
        Self {
            bound: Some(BoundPeer {
                expected: CallerSnapshot {
                    role: None,
                    user: Some(crate::gateway::security::store::OWNER_USER_ID.to_owned()),
                    verified_user: None,
                    device_id: None,
                    remote_workspace: Default::default(),
                },
                authority: BoundAuthority::Desktop(owner_store),
                cancellation,
                live_events,
                granted: Vec::new(),
                turns: Default::default(),
            }),
            ..Self::legacy(connections, conn_id, false)
        }
    }

    // Test fixture for a generic established peer, not an IPC admission path.
    #[cfg(test)]
    pub(super) fn bound(
        connections: Arc<ConnectionTable>,
        conn_id: String,
        expected: CallerSnapshot,
    ) -> Self {
        Self {
            bound: Some(BoundPeer {
                expected,
                authority: BoundAuthority::Fixture,
                cancellation: CancellationToken::new(),
                live_events: false,
                granted: Vec::new(),
                turns: Default::default(),
            }),
            ..Self::legacy(connections, conn_id, false)
        }
    }

    pub(super) async fn snapshot(&self) -> Option<CallerSnapshot> {
        self.view().snapshot().await
    }

    pub(super) fn is_voice_bound(&self) -> bool {
        let authority = self.bound.as_ref().map(|bound| &bound.authority);
        #[cfg(any(unix, windows))]
        if matches!(authority, Some(BoundAuthority::Desktop(_))) {
            return true;
        }
        matches!(authority, Some(BoundAuthority::Web(_)))
    }

    pub(super) fn is_desktop_voice_bound(&self) -> bool {
        #[cfg(any(unix, windows))]
        {
            self.bound
                .as_ref()
                .is_some_and(|bound| matches!(&bound.authority, BoundAuthority::Desktop(_)))
        }
        #[cfg(not(any(unix, windows)))]
        false
    }

    #[cfg(windows)]
    pub(super) fn has_offline_voice(&self) -> bool {
        self.bound
            .as_ref()
            .is_some_and(|peer| peer.turns.has_offline())
    }

    #[cfg(any(unix, windows))]
    pub(super) async fn drain_desktop_voice(&self) {
        if let Some(bound) = &self.bound {
            bound.cancellation.cancel();
            bound.turns.drain_offline().await;
        }
    }

    fn view(&self) -> PeerView<'_> {
        PeerView {
            connections: &self.connections,
            conn_id: &self.conn_id,
            legacy_loopback: self.legacy_loopback,
            bound: self.bound.as_ref(),
        }
    }
}

struct PeerView<'a> {
    connections: &'a ConnectionTable,
    conn_id: &'a str,
    legacy_loopback: bool,
    bound: Option<&'a BoundPeer>,
}

impl<'a> PeerView<'a> {
    fn legacy(connections: &'a ConnectionTable, conn_id: &'a str, legacy_loopback: bool) -> Self {
        Self {
            connections,
            conn_id,
            legacy_loopback,
            bound: None,
        }
    }

    async fn snapshot(&self) -> Option<CallerSnapshot> {
        if let Some(bound) = self.bound {
            let live = {
                let table = self.connections.read().await;
                let state = table.get(self.conn_id)?;
                if state.first_message
                    || !matches!(state.caller_role.as_str(), "member" | "operator")
                {
                    return None;
                }
                CallerSnapshot::from_state(state)
            };
            // Role remains live for the existing admin gate. The bound user,
            // verified user and device cannot drift within a connection.
            if !live
                .user
                .as_deref()
                .is_some_and(|user| !user.trim().is_empty())
                || live.user != bound.expected.user
                || live.verified_user != bound.expected.verified_user
                || live.device_id != bound.expected.device_id
            {
                return None;
            }
            let role = match &bound.authority {
                BoundAuthority::Web(binding) => binding.current_role()?,
                #[cfg(any(unix, windows))]
                BoundAuthority::Desktop(store) => active_local_owner(store)?,
                #[cfg(test)]
                BoundAuthority::Fixture => return Some(live),
            };
            return Some(CallerSnapshot {
                role: Some(role.to_owned()),
                ..live
            });
        }
        Some(CallerSnapshot::read(self.connections, self.conn_id, self.legacy_loopback).await)
    }

    // Caller must already have passed `validate_live`. Neither loopback nor a
    // Panel project selector establishes the transport of the invocation.
    fn voice_context_after_validation(&self, method: &str) -> Option<VoiceRequestContext> {
        let bound = self.bound?;
        let voice_snapshot = method == aleph_protocol::panel::PANEL_UI_CAPABILITY_SNAPSHOT_METHOD
            && bound.live_events;
        if !voice_snapshot
            && !matches!(
                method,
                VOICE_TURN_TRANSCRIBE_METHOD
                    | VOICE_TURN_SYNTHESIZE_METHOD
                    | VOICE_TURN_CANCEL_METHOD
            )
            && !is_native_capture_method(method)
        {
            return None;
        }
        let (ingress, budget) = match &bound.authority {
            BoundAuthority::Web(_) => (VoiceIngress::WebV1, super::web_v1::MAX_MESSAGE),
            #[cfg(any(unix, windows))]
            BoundAuthority::Desktop(_) => (
                VoiceIngress::DesktopIpc,
                aleph_client::local_ipc::MAX_FRAME_BYTES,
            ),
            #[cfg(test)]
            BoundAuthority::Fixture => return None,
        };
        Some(VoiceRequestContext::new(
            ingress,
            self.conn_id.to_owned(),
            budget as usize,
            bound.cancellation.child_token(),
            bound.turns.clone(),
        ))
    }
}

/// RPC methods that mint/revoke/decide/list per-user browser viewer
/// capabilities and resources. They require a handshake-VERIFIED user, not
/// the stamped (possibly implicit-owner) one.
pub const BROWSER_VIEWER_METHODS: [&str; 4] = [
    "browser.viewer.grant.issue",
    "browser.viewer.grant.revoke",
    "browser.viewer.resource.decide",
    "browser.viewer.resource.list",
];

#[must_use]
pub fn is_browser_viewer_method(method: &str) -> bool {
    BROWSER_VIEWER_METHODS.contains(&method)
}

/// The single viewer-authority predicate (pure). `Some(verified)` iff the role
/// is member/operator, the stamped user is non-empty, and the verified user is
/// non-empty and equal to it. Mirrors
/// `caller_identity::current_caller_verified_user`.
#[must_use]
pub fn viewer_principal(snapshot: &CallerSnapshot) -> Option<String> {
    crate::gateway::caller_identity::verified_caller_user(
        snapshot.role.as_deref(),
        snapshot.user.as_deref(),
        snapshot.verified_user.as_deref(),
    )
}

/// Generic denial -- no credential, user or reason echoed
#[must_use]
pub fn viewer_denied_response(id: Option<serde_json::Value>) -> String {
    serde_json::to_string(&JsonRpcResponse::error(id, PERMISSION_DENIED, "denied"))
        .unwrap_or_default()
}
/// Canonical login/admin denial under the currently scoped caller identity.
fn authorization_error(method: &str, id: Option<serde_json::Value>) -> Option<String> {
    let role = crate::gateway::caller_identity::current_caller_role();
    let message = if !super::auth::wall_admits(role.as_deref(), method) {
        super::auth::LOGIN_WALL_MESSAGE
    } else if crate::gateway::method_admin::method_requires_admin(method)
        && crate::gateway::caller_identity::caller_is_member()
    {
        ADMIN_REQUIRED_MESSAGE
    } else {
        return None;
    };
    Some(
        serde_json::to_string(&JsonRpcResponse::error(id, AUTH_REQUIRED, message))
            .unwrap_or_default(),
    )
}

#[cfg(test)]
#[tokio::test]
async fn v1_channel_agent_binding_respects_admin_authority() {
    use crate::gateway::caller_identity::with_caller_identity;
    use crate::gateway::protocol::JsonRpcRequest;
    use serde_json::json;

    let request = JsonRpcRequest::with_id(
        "channels.set_agent",
        Some(json!({"channel_id": "team.alpha", "agent_id": "trader"})),
        json!(1),
    );
    assert!(super::v1_request_mounted(&request));
    for (role, should_deny) in [("member", true), ("operator", false)] {
        let error = with_caller_identity(Some(role.into()), None, false, None, async {
            authorization_error(&request.method, request.id.clone())
        })
        .await;
        assert_eq!(error.is_some(), should_deny, "role: {role}");
        if let Some(error) = error {
            assert!(error.contains(ADMIN_REQUIRED_MESSAGE));
        }
    }
}

/// Re-validate login, admin authority and identity against LIVE connection state.
/// Used before cached/waiting results return and after a lane permit is granted.
/// Viewer methods additionally require the same handshake-verified principal.
pub async fn revalidate_for_dispatch(
    connections: &RwLock<HashMap<String, ConnectionState>>,
    conn_id: &str,
    client_is_local: bool,
    method: &str,
    start: &CallerSnapshot,
) -> Option<CallerSnapshot> {
    validate_live(
        &PeerView::legacy(connections, conn_id, client_is_local),
        method,
        start,
        None,
    )
    .await
    .ok()
}

pub(super) async fn revalidate_peer(
    peer: &DispatchPeer,
    method: &str,
    start: &CallerSnapshot,
) -> Option<CallerSnapshot> {
    validate_live(&peer.view(), method, start, None).await.ok()
}

async fn validate_live(
    peer: &PeerView<'_>,
    method: &str,
    start: &CallerSnapshot,
    id: Option<serde_json::Value>,
) -> Result<CallerSnapshot, String> {
    let Some(live) = peer.snapshot().await else {
        return Err(viewer_denied_response(id));
    };
    if matches!(
        method,
        aleph_protocol::memory_graph::GRAPH_MUTATE_NOTE_METHOD
            | "memory.delete"
            | "teams.create_from_roster"
    ) && peer.bound.is_none()
    {
        return Err(viewer_denied_response(id));
    }
    let viewer_method = is_browser_viewer_method(method);
    if viewer_method
        && peer.bound.is_some_and(|bound| {
            !matches!(
                &bound.authority,
                BoundAuthority::Web(super::web_v1::WebAuthority::Device(_))
            )
        })
    {
        return Err(viewer_denied_response(id));
    }
    let denial = crate::gateway::caller_identity::with_caller_identity(
        live.role.clone(),
        live.user.clone(),
        peer.legacy_loopback,
        Some(peer.conn_id.to_owned()),
        async { authorization_error(method, id.clone()) },
    )
    .await;
    if let Some(denial) = denial {
        // Viewer denials deliberately do not reveal wall or admin details.
        return Err(if viewer_method {
            viewer_denied_response(id)
        } else {
            denial
        });
    }
    let same_authority = if crate::gateway::handlers::panel_capabilities::is_context_method(method)
    {
        viewer_principal(&live) == viewer_principal(start) && live.device_id == start.device_id
    } else if viewer_method {
        viewer_principal(start)
            .is_some_and(|expected| viewer_principal(&live).as_deref() == Some(expected.as_str()))
    } else {
        true
    };
    if live.user != start.user || !same_authority {
        return Err(viewer_denied_response(id));
    }
    Ok(live)
}

/// UI effects may wait outside the connection loop. Never use the loopback
/// fallback for a missing/closed connection, nor execute under a changed login.
/// The record and its identity are read under one lock after queue/permit waits.
pub(super) async fn live_ui_caller(
    connections: &RwLock<HashMap<String, ConnectionState>>,
    conn_id: &str,
    start: &CallerSnapshot,
) -> Option<CallerSnapshot> {
    let connections = connections.read().await;
    let state = connections.get(conn_id)?;
    if state.first_message
        || !super::auth::wall_admits(Some(&state.caller_role), "capabilities.ui.invoke")
    {
        return None;
    }
    let live = CallerSnapshot::from_state(state);
    (live.user.as_deref().is_some_and(|user| !user.is_empty()) && &live == start).then_some(live)
}

/// Legacy entry point, including the separately scheduled UI effect path.
#[allow(clippy::too_many_arguments)]
pub async fn dispatch_for_connection(
    text: &str,
    mc: &MiddlewareChain,
    connections: &RwLock<HashMap<String, ConnectionState>>,
    conn_id: &str,
    client_is_local: bool,
    method: &str,
    req_id: Option<serde_json::Value>,
    start: &CallerSnapshot,
) -> String {
    if method == "capabilities.ui.invoke" {
        return match live_ui_caller(connections, conn_id, start).await {
            Some(live) => {
                dispatch_snapshot(
                    text,
                    mc,
                    live,
                    client_is_local,
                    Some(conn_id.to_owned()),
                    None,
                    None,
                )
                .await
            }
            None => viewer_denied_response(req_id),
        };
    }
    dispatch_ordinary(
        text,
        mc,
        &PeerView::legacy(connections, conn_id, client_is_local),
        method,
        req_id,
        start,
        None,
    )
    .await
}

tokio::task_local! {
    static FIRST_AI_PEER: (DispatchPeer, CallerSnapshot);
}

pub(crate) fn first_ai_is_local() -> bool {
    FIRST_AI_PEER
        .try_with(
            |(peer, _)| match peer.bound.as_ref().map(|bound| &bound.authority) {
                #[cfg(any(unix, windows))]
                Some(BoundAuthority::Desktop(_)) => true,
                _ => false,
            },
        )
        .unwrap_or(false)
}

pub(crate) async fn first_ai_can_commit() -> bool {
    let Ok((peer, start)) = FIRST_AI_PEER.try_with(Clone::clone) else {
        return false;
    };
    if peer
        .bound
        .as_ref()
        .is_some_and(|bound| bound.cancellation.is_cancelled())
    {
        return false;
    }
    revalidate_peer(&peer, "wizard.connectFirstAI", &start)
        .await
        .is_some_and(|live| live.role.as_deref() == Some("operator"))
}

pub(super) async fn dispatch_for_peer(
    text: &str,
    mc: &MiddlewareChain,
    peer: &DispatchPeer,
    req: &JsonRpcRequest,
    start: &CallerSnapshot,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
) -> String {
    let view = peer.view();
    let dispatch = dispatch_ordinary(text, mc, &view, &req.method, req.id.clone(), start, permit);
    if matches!(
        req.method.as_str(),
        "wizard.firstAIStatus" | "wizard.discoverLocal" | "wizard.connectFirstAI"
    ) {
        return FIRST_AI_PEER
            .scope((peer.clone(), start.clone()), dispatch)
            .await;
    }
    if req.method == "pr.delegation.manage" {
        if let Some(lifetime) = peer.management.clone() {
            return crate::tasks::pr_delegation::control::MANAGEMENT_CONNECTION
                .scope(lifetime, dispatch)
                .await;
        }
    }
    if req.method == "teams.chat.send" {
        return crate::gateway::caller_identity::ROOM_REQUEST_SCOPE
            .scope(peer.room_request_scope, dispatch)
            .await;
    }
    // Preserve the same verified connection and revocation proof until the transaction starts.
    if req.method.starts_with("workbench.") {
        use aleph_protocol::system_hello::Feature;
        let features = start.features(peer.bound.as_ref());
        if !features.contains(&Feature::WorkspaceV1) {
            return viewer_denied_response(req.id.clone());
        }
        let Some(origin) = peer.workbench_origin(start, &req.method).await else {
            return viewer_denied_response(req.id.clone());
        };
        let crate::workbench::SourceAccess {
            sheets,
            documents,
            trade,
        } = origin.source_access();
        let design = features.contains(&Feature::WorkspaceDesignV1);
        let catalog = origin.catalog_access();
        let trade_time = features.contains(&Feature::WorkspaceTradeTimeV1);
        return crate::gateway::handlers::workbench::PANEL
            .scope(
                (
                    origin, sheets, design, documents, trade, trade_time, catalog,
                ),
                dispatch,
            )
            .await;
    }
    if matches!(
        req.method.as_str(),
        "chat.history" | "research.get" | "exec.approvals.pending" | "exec.approval.resolve"
    ) || req.method.starts_with("exec.native.")
    {
        return PANEL_SHELL_ORIGIN
            .scope(peer.chat_origin(start, mc).await, dispatch)
            .await;
    }
    if req.method == "chat.send" {
        let origin = peer.chat_origin(start, mc).await;
        if req
            .params
            .as_ref()
            .is_some_and(|p| p.get("catalog_submission").is_some())
        {
            use aleph_protocol::system_hello::Feature;
            let features = start.features(peer.bound.as_ref());
            let Some(origin) = origin.filter(|_| {
                features.contains(&Feature::WorkspaceV1)
                    && features.contains(&Feature::WorkspaceCatalogV1)
            }) else {
                return viewer_denied_response(req.id.clone());
            };
            return crate::gateway::handlers::workbench::PANEL
                .scope(
                    (
                        origin.clone(),
                        false,
                        false,
                        false,
                        false,
                        false,
                        crate::gateway::panel_project_context::catalog_access(features),
                    ),
                    PANEL_SHELL_ORIGIN.scope(Some(origin), dispatch),
                )
                .await;
        }
        return PANEL_SHELL_ORIGIN.scope(origin, dispatch).await;
    }
    if req.method.starts_with("capabilities.desktop.") {
        use crate::gateway::desktop_capability::{
            PairedDesktopPrincipal, PAIRED_DESKTOP_PRINCIPAL,
        };

        let principal = peer.panel_shell_origin(start).await.and_then(|origin| {
            let PanelProof::Device {
                token_id,
                device_id,
                browser_expiry: None,
            } = origin.proof
            else {
                return None;
            };
            (origin.user.role == crate::gateway::security::store::UserRole::Admin).then(|| {
                PairedDesktopPrincipal {
                    store: origin.store,
                    token_id,
                    device_id,
                    user_id: origin.user.id,
                    connection_id: origin.conn_id,
                }
            })
        });
        return PAIRED_DESKTOP_PRINCIPAL.scope(principal, dispatch).await;
    }
    if req.method == "trace.tool_output" && peer.bound.is_some() {
        return crate::gateway::handlers::tool_output::V1_TOOL_OUTPUT
            .scope(true, dispatch)
            .await;
    }
    dispatch.await
}

async fn dispatch_ordinary(
    text: &str,
    mc: &MiddlewareChain,
    peer: &PeerView<'_>,
    method: &str,
    id: Option<serde_json::Value>,
    start: &CallerSnapshot,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
) -> String {
    match validate_live(peer, method, start, id).await {
        Ok(live) => {
            let mut permit = permit;
            let voice_context = peer.voice_context_after_validation(method).map(|context| {
                if method == VOICE_TURN_TRANSCRIBE_METHOD {
                    context.with_query_permit(permit.take())
                } else {
                    context
                }
            });
            let request = dispatch_snapshot(
                text,
                mc,
                live,
                peer.legacy_loopback,
                Some(peer.conn_id.to_owned()),
                voice_context,
                peer.bound,
            );
            #[cfg(any(unix, windows))]
            if matches!(
                peer.bound.map(|bound| &bound.authority),
                Some(BoundAuthority::Desktop(_))
            ) {
                return crate::gateway::caller_identity::with_local_desktop_owner(request).await;
            }
            request.await
        }
        Err(denial) => denial,
    }
}

/// Idempotency principal. Viewer methods key on the verified user (`v:` prefix,
/// disjoint from any plain user id used by other methods); everything else is
/// unchanged.
#[must_use]
pub fn idempotency_principal(method: &str, snapshot: &CallerSnapshot) -> String {
    if is_browser_viewer_method(method) {
        return match viewer_principal(snapshot) {
            Some(v) => format!("v:{v}"),
            None => "v:<none>".to_string(),
        };
    }
    snapshot.user.as_deref().unwrap_or("<anon>").to_string()
}

/// Process a JSON-RPC request string
pub async fn process_request(text: &str, middleware_chain: &MiddlewareChain) -> String {
    process_request_with_context(text, middleware_chain, None, None).await
}

async fn process_request_with_context(
    text: &str,
    middleware_chain: &MiddlewareChain,
    panel_context: Option<PanelRequestContext>,
    mut voice_context: Option<VoiceRequestContext>,
) -> String {
    // Parse the request
    let request: JsonRpcRequest = match serde_json::from_str(text) {
        Ok(req) => req,
        Err(e) => {
            return serde_json::to_string(&JsonRpcResponse::error(
                None,
                PARSE_ERROR,
                format!("Parse error: {e}"),
            ))
            .unwrap_or_default();
        }
    };

    // Multi-user role gate (spec §4.6): members cannot reach server-global
    // config/credential methods. One chokepoint covers both dispatch paths —
    // CALLER_ROLE is scoped around process_request at both call sites
    // (`do_lane_dispatch` and the idempotency `Proceed` arm). `None`
    // (internal/cron) and `"operator"` pass; `"guest"` never reaches here for
    // non-connect methods (the login wall above refuses it first).
    if crate::gateway::method_admin::method_requires_admin(&request.method)
        && crate::gateway::caller_identity::caller_is_member()
    {
        return serde_json::to_string(&JsonRpcResponse::error(
            request.id.clone(),
            AUTH_REQUIRED,
            // Shared with the Panel through `aleph_protocol` — the wording is
            // not local to this arm, because the cluster page keys its role
            // explanation off these exact words.
            ADMIN_REQUIRED_MESSAGE.to_string(),
        ))
        .unwrap_or_default();
    }

    // Distributed-trace context: honour an inbound W3C `traceparent` (carried
    // in params) or mint a fresh root trace, so every log/span emitted while
    // handling this request is correlatable. See `trace_context` for why this
    // is a lightweight propagation layer rather than a full OTel integration.
    let trace =
        crate::gateway::trace_context::TraceContext::from_request_params(request.params.as_ref());
    let span = tracing::info_span!(
        "rpc",
        trace_id = %trace.trace_id,
        span_id = %trace.span_id,
        method = %request.method,
    );

    const TRACEPARENT_FIELD: &str = "traceparent";
    let trace_header = trace.to_header();
    if let Some(context) = voice_context.as_mut() {
        // Appending one field to the existing object adds the serialized
        // single-field object length minus its braces plus a comma.
        let field = serde_json::json!({ (TRACEPARENT_FIELD): &trace_header });
        context.reserve_response_bytes(field.to_string().len() - 1);
    }

    let response = {
        use tracing::Instrument;
        middleware_chain
            .serve_with_context(request, panel_context, voice_context)
            .instrument(span)
            .await
    };

    // Echo the trace context back so the caller / a downstream hop can continue
    // the trace (naming our span as the parent). `traceparent` is a non-standard
    // sibling of the JSON-RPC envelope fields; serde clients ignore unknown
    // fields, so this stays backward-compatible.
    let mut value = serde_json::to_value(&response).unwrap_or(serde_json::Value::Null);
    if let Some(obj) = value.as_object_mut() {
        obj.insert(
            TRACEPARENT_FIELD.to_owned(),
            serde_json::Value::String(trace_header),
        );
    }
    serde_json::to_string(&value).unwrap_or_default()
}

#[cfg(test)]
#[tokio::test]
async fn model_policy_admin_only_on_both_methods() {
    use crate::gateway::{caller_identity::with_caller_identity, protocol::JsonRpcRequest};
    for method in [
        "providers.model_policy.get",
        "providers.model_policy.update",
    ] {
        let request = JsonRpcRequest::with_id(method, None, serde_json::json!(1));
        for (role, denied) in [("member", true), ("operator", false)] {
            let error = with_caller_identity(Some(role.into()), None, false, None, async {
                authorization_error(method, request.id.clone())
            })
            .await;
            assert_eq!(error.is_some(), denied, "{role} {method}");
        }
        assert!(super::v1_request_mounted(&request), "{method}");
    }
}
