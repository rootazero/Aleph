//! Gateway credential authority shared by the network transports.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use serde::Deserialize;
use tokio::time::Instant;
use uuid::Uuid;

use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::events::GatewayEventFrame;
use crate::gateway::handlers::connect::ConnectAuthOutcome;
use crate::gateway::server::ConnectionState;
use crate::sync_primitives::Arc;

use super::{DeviceTokenManager, SecurityStore, SharedTokenManager};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct PanelHttpIdentity {
    #[cfg(test)]
    pub(crate) user: String,
    pub(crate) device_id: Option<String>,
    pub(crate) verified_user: Option<String>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum PanelHttpAuthError {
    MissingCredential,
    InvalidCredential,
    Walled,
}

pub(crate) const BROWSER_SESSION_TTL: Duration = Duration::from_secs(300);
const MAX_BROWSER_SESSIONS: usize = 256;

pub(crate) fn capability_id() -> crate::capability::descriptor::CapabilityId {
    crate::capability::descriptor::CapabilityId {
        namespace: "aleph/gateway".into(),
        name: "authorization".into(),
    }
}

pub(crate) fn schema() -> &'static serde_json::Value {
    static SCHEMA: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        serde_json::json!({
            "contract_version": 1,
            "operator_methods": [
                "gateway.devices.list", "gateway.devices.revoke",
                "gateway.ticket.create", "gateway.ticket.list", "gateway.ticket.revoke",
                "gateway.token.current", "gateway.token.rotate",
            ],
        })
    });
    &SCHEMA
}

pub(crate) fn registration() -> crate::capability::owned_resource::OwnedResource {
    use crate::capability::owned_resource::{
        OwnedResource, ResourceContract, ResourceOrder, ResourceSource,
    };
    static CONTRACT: std::sync::LazyLock<ResourceContract> = std::sync::LazyLock::new(|| {
        ResourceContract::operator(schema(), ResourceOrder::Authorization)
    });
    OwnedResource::new(capability_id(), &CONTRACT, ResourceSource::Static)
}

#[derive(Clone, Default)]
pub struct GatewayAuthorization {
    pub(crate) shared_token: Option<Arc<SharedTokenManager>>,
    pub(crate) devices: Option<Arc<DeviceTokenManager>>,
    pub(crate) store: Option<Arc<SecurityStore>>,
    sessions: Arc<Mutex<HashMap<Uuid, BrowserBinding>>>,
    rotation: Arc<tokio::sync::Mutex<()>>,
}

impl GatewayAuthorization {
    pub fn from_local_store(store: Arc<SecurityStore>) -> Self {
        Self::from_device_manager(Arc::new(DeviceTokenManager::new(store)))
    }

    pub(crate) fn from_device_manager(devices: Arc<DeviceTokenManager>) -> Self {
        Self {
            store: Some(devices.store().clone()),
            devices: Some(devices),
            ..Self::default()
        }
    }

    pub(crate) fn list_devices(
        &self,
    ) -> Result<Vec<super::store::DeviceRow>, super::DeviceTokenError> {
        self.prune_pairing_credentials();
        self.device_credentials()?.list_panel_devices()
    }

    pub(crate) async fn revoke_device(
        &self,
        connections: &Arc<tokio::sync::RwLock<HashMap<String, ConnectionState>>>,
        events: &GatewayEventBus,
        device_id: &str,
    ) -> Result<bool, super::DeviceTokenError> {
        crate::gateway::handlers::gateway_devices::revoke_device_and_kick(
            self.device_credentials()?,
            connections,
            events,
            device_id,
        )
        .await
    }

    pub(crate) fn device_credentials(
        &self,
    ) -> Result<&DeviceTokenManager, super::DeviceTokenError> {
        self.devices.as_deref().ok_or_else(|| {
            super::DeviceTokenError::Storage("Gateway device credentials are unavailable".into())
        })
    }

    pub fn issue_pairing_ticket(
        &self,
        ttl_ms: Option<i64>,
        user: Option<&str>,
    ) -> Result<String, super::DeviceTokenError> {
        self.device_credentials()?
            .create_bootstrap_ticket(ttl_ms, user)
    }

    pub fn list_pairing_tickets(
        &self,
    ) -> Result<Vec<super::store::OutstandingBootstrapTicket>, super::DeviceTokenError> {
        self.prune_pairing_credentials();
        self.store
            .as_ref()
            .ok_or_else(|| {
                super::DeviceTokenError::Storage("Gateway security store unavailable".into())
            })?
            .list_bootstrap_tickets()
            .map_err(|error| super::DeviceTokenError::Storage(error.to_string()))
    }

    pub fn revoke_pairing_ticket(&self, ticket_id: &str) -> Result<bool, super::DeviceTokenError> {
        self.store
            .as_ref()
            .ok_or_else(|| {
                super::DeviceTokenError::Storage("Gateway security store unavailable".into())
            })?
            .revoke_bootstrap_ticket(ticket_id)
            .map_err(|error| super::DeviceTokenError::Storage(error.to_string()))
    }

    pub fn prune_pairing_credentials(&self) {
        if let Some(devices) = &self.devices {
            if let Err(error) = devices.prune_now() {
                tracing::debug!(%error, "Could not prune expired Gateway credentials");
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn for_shared_token(shared_token: Arc<SharedTokenManager>) -> Self {
        Self {
            shared_token: Some(shared_token),
            ..Self::default()
        }
    }

    pub fn current_token(&self) -> Option<String> {
        self.shared_token.as_ref()?.get_current_token()
    }

    pub(crate) fn accepts_shared_token(&self, token: &str) -> bool {
        self.shared_token
            .as_ref()
            .is_some_and(|manager| manager.validate(token).unwrap_or(false))
    }

    pub(crate) fn mcp_identity(
        &self,
        headers: &axum::http::HeaderMap,
        client: crate::gateway::trusted_proxy::ResolvedClient,
    ) -> Result<crate::gateway::mcp_face::McpCaller, crate::gateway::mcp_face::auth::AuthRefusal>
    {
        use crate::gateway::mcp_face::auth::{authorize, AuthRefusal};

        let devices = self.devices.as_deref().ok_or(AuthRefusal::Walled)?;
        let store = self.store.as_deref().ok_or(AuthRefusal::Walled)?;
        authorize(headers, client, devices, store, &|token| {
            self.accepts_shared_token(token)
        })
    }

    pub(crate) fn panel_http_identity(
        &self,
        token: &str,
        local: bool,
    ) -> Result<PanelHttpIdentity, PanelHttpAuthError> {
        let devices = self.devices.as_deref().ok_or(PanelHttpAuthError::Walled)?;
        Self::resolve_panel_http_identity(token, local, devices, devices.store(), &|token| {
            self.accepts_shared_token(token)
        })
    }

    pub(crate) fn resolve_panel_http_identity(
        token: &str,
        local: bool,
        devices: &DeviceTokenManager,
        store: &SecurityStore,
        accepts_shared: &dyn Fn(&str) -> bool,
    ) -> Result<PanelHttpIdentity, PanelHttpAuthError> {
        use crate::gateway::handlers::connect::resolve_connection_identity;
        use crate::gateway::server::connection::auth::wall_admits;

        let device_id = match devices.validate_device_token(token) {
            Ok(Some(row)) => Some(row.device_id),
            Ok(None) if accepts_shared(token) => None,
            _ => return Err(PanelHttpAuthError::InvalidCredential),
        };
        let (user, role) = resolve_connection_identity(local, device_id.as_deref(), store);
        let user = user
            .filter(|_| wall_admits(Some(role), ""))
            .ok_or(PanelHttpAuthError::Walled)?;
        let verified_user = match device_id.as_deref() {
            Some(id) => store
                .get_device(id)
                .map_err(|_| PanelHttpAuthError::Walled)?
                .and_then(|device| device.user_id)
                .filter(|bound| bound == &user),
            None => None,
        };
        Ok(PanelHttpIdentity {
            #[cfg(test)]
            user,
            device_id,
            verified_user,
        })
    }

    pub(crate) fn revalidate_connect(
        &self,
        outcome: &ConnectAuthOutcome,
        params: Option<&serde_json::Value>,
        presented_token: Option<&str>,
        local: bool,
    ) -> (
        bool,
        Option<crate::gateway::server::connection::auth::VerifiedDeviceCredential>,
    ) {
        let (valid, device) =
            crate::gateway::server::connection::auth::revalidate_connect_credential(
                outcome,
                params,
                self.devices.as_deref(),
            );
        let shared_ok = local
            || device.is_some()
            || presented_token.is_some_and(|token| self.accepts_shared_token(token));
        (valid && shared_ok, device)
    }

    pub(crate) fn attachment_identity(
        &self,
        token: &str,
        local: bool,
    ) -> Option<(String, &'static str)> {
        use crate::gateway::handlers::connect::resolve_connection_identity;

        if self.accepts_shared_token(token) {
            return Some((super::store::OWNER_USER_ID.to_string(), "operator"));
        }
        let devices = self.devices.as_ref()?;
        let row = devices.validate_device_token(token).ok().flatten()?;
        let (user, role) =
            resolve_connection_identity(local, Some(&row.device_id), devices.store());
        Some((user?, role))
    }

    pub(crate) async fn rotate(
        &self,
        connections: &Arc<tokio::sync::RwLock<HashMap<String, ConnectionState>>>,
        events: &GatewayEventBus,
    ) -> Result<(String, usize), String> {
        let _rotation = self.rotation.lock().await;
        let manager = self
            .shared_token
            .as_ref()
            .ok_or("Shared Gateway token is unavailable")?;
        let devices = self
            .devices
            .as_ref()
            .ok_or("Gateway device credentials are unavailable")?;
        let token = manager
            .reset_token()
            .map_err(|error| format!("token rotation failed: {error}"))?;
        let revoked = crate::gateway::handlers::gateway_devices::revoke_all_panel_devices_and_kick(
            devices,
            connections,
            events,
        )
        .await;
        let _ = events.publish_frame(&GatewayEventFrame::TokenRotated);
        let outcome = match &revoked {
            Ok(count) => format!("revoked {count} paired device(s)"),
            Err(error) => format!("paired device revocation failed: {error}"),
        };
        if let Some(log) = crate::security::audit::global() {
            log.log(crate::security::audit::AuditEntry::authority_change(
                crate::gateway::caller_identity::current_caller_user(),
                format!("gateway.token.rotate: rotated shared token; {outcome}"),
            ))
            .await;
        }
        revoked
            .map(|count| (token, count))
            .map_err(|error| format!("Shared token rotated, but device revocation failed: {error}"))
    }

    pub(crate) fn connect(
        &self,
        local: bool,
        credential: HandshakeCredentials<'_>,
    ) -> ConnectAuthOutcome {
        use crate::gateway::handlers::connect::{connect_authorized, resolve_connect_auth};
        match self.devices.as_deref() {
            Some(devices) => resolve_connect_auth(
                local,
                credential.shared_token,
                credential.device_token,
                credential.bootstrap_ticket,
                credential.device_id,
                credential.device_name,
                |token| self.accepts_shared_token(token),
                devices,
            ),
            None => crate::gateway::server::connection::auth::connect_auth_without_device_manager(
                credential.device_token,
                credential.bootstrap_ticket,
                || {
                    connect_authorized(local, credential.shared_token, |token| {
                        self.accepts_shared_token(token)
                    })
                },
            ),
        }
    }

    pub(crate) fn exchange_browser_credentials(
        &self,
        credentials: BrowserCredential,
        origin: String,
        previous_session: Option<Uuid>,
    ) -> Result<Uuid, BrowserSessionError> {
        let store = self
            .store
            .as_ref()
            .ok_or(BrowserSessionError::Unavailable)?;
        let devices = self
            .devices
            .as_ref()
            .ok_or(BrowserSessionError::Unavailable)?;
        let mut sessions = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        sessions.retain(|_, binding| binding.expires > now);
        if credentials.is_legacy()
            && previous_session
                .and_then(|handle| sessions.get(&handle))
                .is_some_and(|binding| binding.origin == origin && binding.current_role().is_some())
        {
            return Err(BrowserSessionError::ActiveSession);
        }
        if sessions.len() >= MAX_BROWSER_SESSIONS {
            return Err(BrowserSessionError::Unavailable);
        }
        let token = credentials.redeem(devices)?;
        let (user, _) = store
            .active_device_principal(&token.token_id, &token.device_id)
            .ok()
            .flatten()
            .ok_or(BrowserSessionError::InvalidCredential)?;
        let handle = Uuid::new_v4();
        sessions.insert(
            handle,
            BrowserBinding {
                store: store.clone(),
                origin,
                token_id: token.token_id,
                device_id: token.device_id,
                user,
                expires: Instant::now() + BROWSER_SESSION_TTL,
            },
        );
        Ok(handle)
    }

    pub(crate) fn browser_session(&self, handle: Uuid, origin: &str) -> Option<BrowserBinding> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&handle)
            .filter(|binding| binding.origin == origin)
            .cloned()
    }
}

pub(crate) struct HandshakeCredentials<'a> {
    pub shared_token: Option<&'a str>,
    pub device_token: Option<&'a str>,
    pub bootstrap_ticket: Option<&'a str>,
    pub device_id: Option<&'a str>,
    pub device_name: Option<&'a str>,
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BrowserSessionError {
    MalformedCredential,
    InvalidCredential,
    ActiveSession,
    Unavailable,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum BrowserCredential {
    DeviceToken(String),
    LegacyDeviceToken(String),
    LegacyBootstrapTicket(String),
    BootstrapTicket(String),
}

impl BrowserCredential {
    fn is_legacy(&self) -> bool {
        matches!(
            self,
            Self::LegacyDeviceToken(_) | Self::LegacyBootstrapTicket(_)
        )
    }

    fn redeem(
        self,
        devices: &DeviceTokenManager,
    ) -> Result<super::store::DeviceTokenRow, BrowserSessionError> {
        let token = match self {
            Self::DeviceToken(token) | Self::LegacyDeviceToken(token) if !token.is_empty() => token,
            Self::BootstrapTicket(ticket) | Self::LegacyBootstrapTicket(ticket)
                if !ticket.is_empty() =>
            {
                devices
                    .exchange_principal_bound_bootstrap_ticket(&ticket)
                    .map_err(|_| BrowserSessionError::InvalidCredential)?
                    .device_token
            }
            _ => return Err(BrowserSessionError::MalformedCredential),
        };
        devices
            .validate_device_token(&token)
            .ok()
            .flatten()
            .ok_or(BrowserSessionError::InvalidCredential)
    }
}

#[derive(Clone)]
pub(crate) struct BrowserBinding {
    pub(crate) store: Arc<SecurityStore>,
    pub(crate) origin: String,
    pub(crate) token_id: String,
    pub(crate) device_id: String,
    pub(crate) user: String,
    pub(crate) expires: Instant,
}

impl BrowserBinding {
    pub(crate) fn current_role(&self) -> Option<&'static str> {
        if self.expires <= Instant::now() {
            return None;
        }
        let (user, role) = self
            .store
            .active_device_principal(&self.token_id, &self.device_id)
            .ok()??;
        (self.user == user).then_some(role.wire_role())
    }
}
