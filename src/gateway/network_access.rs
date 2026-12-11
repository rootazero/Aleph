//! Startup policy and the serving observation for Gateway HTTP and WebSocket ingress.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use tokio::sync::watch;

use super::server::GatewayListeners;
use crate::sync_primitives::AtomicBool;

pub(crate) const SETTING_ID: &str = "gateway:network";
pub(crate) const CONFIG_PATH: &str = "gateway.network_enabled";
pub(crate) const LABEL: &str = "Gateway network access";

pub(crate) fn capability_id() -> crate::capability::descriptor::CapabilityId {
    crate::capability::descriptor::CapabilityId {
        namespace: "aleph/gateway".into(),
        name: "network".into(),
    }
}

pub(crate) fn schema() -> &'static serde_json::Value {
    static SCHEMA: std::sync::LazyLock<serde_json::Value> = std::sync::LazyLock::new(|| {
        serde_json::json!({
            "contract_version": 1,
            "setting_id": SETTING_ID,
            "settings": ["capabilities.settings.list", "capabilities.settings.set"],
            "transports": ["http", "websocket"],
            "apply": "live_with_desktop_ipc"
        })
    });
    &SCHEMA
}

pub(crate) fn registration() -> crate::capability::provider_registry::ProviderRegistration {
    use crate::capability::descriptor::{
        CapabilityDescriptor, CapabilityKind, CapabilityRevision, SchemaRef,
    };
    use crate::capability::ownership::{LifetimeScope, OwnerRef};
    use crate::capability::provider::{
        ProviderHandle, ProviderId, ProviderLifecycle, ProviderTransport,
    };
    use crate::capability::provider_registry::ProviderRegistration;

    ProviderRegistration::new(
        CapabilityDescriptor {
            id: capability_id(),
            kind: CapabilityKind::Resource,
            schema: SchemaRef {
                version: 1,
                fingerprint: super::channel_registry::binding::canonical_schema_fingerprint(
                    schema(),
                ),
            },
            revision: CapabilityRevision(0),
            lifetime: LifetimeScope::Runtime,
            owner: OwnerRef::Runtime,
            visibility: Default::default(),
            facets: Default::default(),
            services: Vec::new(),
            metadata: Default::default(),
        },
        ProviderHandle::new(ProviderLifecycle::ready(
            ProviderId::new("aleph/gateway/network").expect("static Gateway network provider id"),
            ProviderTransport::InProcess,
        )),
    )
}

/// The launch entry point determines how an absent setting is interpreted.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GatewayLaunchMode {
    Server,
    NativeLocal,
    DesktopIpcOnly,
}

impl GatewayLaunchMode {
    pub(crate) fn default_network(self) -> bool {
        self == Self::Server
    }

    pub fn listeners(
        self,
        configured: Option<bool>,
        endpoint: Option<&Path>,
    ) -> Result<GatewayListeners<'_>, &'static str> {
        let network = self != Self::DesktopIpcOnly && configured.unwrap_or(self.default_network());
        match (network, endpoint) {
            (true, None) => Ok(GatewayListeners::Network),
            (true, Some(endpoint)) => Ok(GatewayListeners::Dual(endpoint)),
            (false, Some(endpoint)) => Ok(GatewayListeners::DesktopIpc(endpoint)),
            (false, None) => Err(
                "Gateway network access is disabled and this start has no Desktop IPC endpoint. \
                 Open native Local on macOS/Linux, run aleph-server --desktop-ipc <private-endpoint> start \
                 on a supported platform, or set [gateway] network_enabled = true in config.toml.",
            ),
        }
    }
}

/// Persisted intent and observed ingress for a single Core run.
#[derive(Clone)]
pub struct GatewayNetworkAccess {
    launch: GatewayLaunchMode,
    listeners: NetworkPolicy,
    ready: Arc<AtomicBool>,
}

#[derive(Clone)]
enum NetworkPolicy {
    Fixed(bool),
    Managed(watch::Sender<NetworkSnapshot>),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) struct NetworkIntent {
    pub generation: u64,
    pub enabled: bool,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum NetworkStatus {
    Disabled,
    Binding,
    Serving(SocketAddr),
    Draining,
    Failed(String),
}

#[derive(Clone, Debug)]
pub(super) struct NetworkSnapshot {
    pub intent: NetworkIntent,
    pub status: NetworkStatus,
    pub status_generation: u64,
}

impl GatewayNetworkAccess {
    pub fn new(
        launch: GatewayLaunchMode,
        listeners: GatewayListeners<'_>,
        ready: Arc<AtomicBool>,
    ) -> Self {
        let enabled = listeners.has_network();
        let listeners = if launch != GatewayLaunchMode::DesktopIpcOnly
            && !matches!(listeners, GatewayListeners::Network)
        {
            NetworkPolicy::Managed(watch::Sender::new(NetworkSnapshot {
                intent: NetworkIntent {
                    generation: 0,
                    enabled,
                },
                status_generation: 0,
                status: if enabled {
                    NetworkStatus::Binding
                } else {
                    NetworkStatus::Disabled
                },
            }))
        } else {
            NetworkPolicy::Fixed(enabled)
        };
        Self {
            launch,
            listeners,
            ready,
        }
    }

    pub(super) fn managed(&self) -> Option<watch::Sender<NetworkSnapshot>> {
        match &self.listeners {
            NetworkPolicy::Managed(owner) => Some(owner.clone()),
            NetworkPolicy::Fixed(_) => None,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.ready.load(Ordering::Acquire)
            && match &self.listeners {
                NetworkPolicy::Managed(_) => self.bound_address().is_some(),
                NetworkPolicy::Fixed(enabled) => *enabled,
            }
    }

    pub fn bound_address(&self) -> Option<SocketAddr> {
        let NetworkPolicy::Managed(owner) = &self.listeners else {
            return None;
        };
        let snapshot = owner.borrow();
        match snapshot.status {
            NetworkStatus::Serving(addr)
                if snapshot.status_generation == snapshot.intent.generation =>
            {
                Some(addr)
            }
            _ => None,
        }
    }

    pub(crate) fn configured_enabled(&self, configured: Option<bool>) -> bool {
        configured.unwrap_or(self.launch.default_network())
    }

    /// Submit under the config write lock so a delayed writer cannot replay earlier intent.
    pub(crate) fn set_committed_intent(&self, enabled: bool) {
        let NetworkPolicy::Managed(owner) = &self.listeners else {
            return;
        };
        owner.send_if_modified(|snapshot| {
            if snapshot.intent.enabled == enabled
                && !(enabled && matches!(snapshot.status, NetworkStatus::Failed(_)))
            {
                return false;
            }
            snapshot.intent = NetworkIntent {
                generation: snapshot.intent.generation + 1,
                enabled,
            };
            if enabled
                && matches!(
                    snapshot.status,
                    NetworkStatus::Disabled | NetworkStatus::Failed(_)
                )
            {
                snapshot.status = NetworkStatus::Binding;
            } else if !enabled && matches!(snapshot.status, NetworkStatus::Failed(_)) {
                snapshot.status = NetworkStatus::Disabled;
            }
            true
        });
    }

    pub(crate) async fn wait_for_intent(&self, enabled: bool) {
        let NetworkPolicy::Managed(owner) = &self.listeners else {
            return;
        };
        let mut updates = owner.subscribe();
        let _ = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            updates.wait_for(|snapshot| {
                if snapshot.intent.enabled != enabled {
                    return true;
                }
                match &snapshot.status {
                    NetworkStatus::Serving(_) | NetworkStatus::Failed(_) => {
                        enabled && snapshot.status_generation == snapshot.intent.generation
                    }
                    NetworkStatus::Disabled | NetworkStatus::Draining => !enabled,
                    NetworkStatus::Binding => false,
                }
            }),
        )
        .await;
    }

    pub(crate) fn project(&self, configured: Option<bool>) -> (bool, &'static str, Option<String>) {
        let desired = self.configured_enabled(configured);
        if !self.ready.load(Ordering::Acquire) {
            return (false, "unavailable", None);
        }
        match &self.listeners {
            NetworkPolicy::Managed(owner) => {
                let snapshot = owner.borrow();
                match &snapshot.status {
                    NetworkStatus::Disabled => (false, if desired { "starting" } else { "disabled" }, None),
                    NetworkStatus::Binding => (false, "starting", None),
                    NetworkStatus::Serving(_) if !desired => (true, "stopping", None),
                    NetworkStatus::Serving(_) if snapshot.status_generation == snapshot.intent.generation => (true, "ready", None),
                    NetworkStatus::Serving(_) => (true, "starting", None),
                    NetworkStatus::Draining => (false, "stopping", None),
                    NetworkStatus::Failed(message) => (false, "retryable_error", Some(message.clone())),
                }
            }
            NetworkPolicy::Fixed(_) if self.launch == GatewayLaunchMode::DesktopIpcOnly && desired => (
                false,
                "disabled",
                Some("This launch forces Desktop IPC only. Restart without --desktop-ipc-only to allow network access.".into()),
            ),
            NetworkPolicy::Fixed(enabled) if *enabled != desired => (*enabled, "restart_required", None),
            NetworkPolicy::Fixed(true) => (true, "ready", None),
            NetworkPolicy::Fixed(false) => (false, "disabled", None),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use GatewayLaunchMode::{DesktopIpcOnly, NativeLocal, Server};

    #[test]
    fn startup_matrix() {
        let endpoint = Some(Path::new("/private/desktop.sock"));
        for (mode, configured, expected) in [
            (Server, None, true),
            (Server, Some(true), true),
            (Server, Some(false), false),
            (NativeLocal, None, false),
            (NativeLocal, Some(true), true),
            (NativeLocal, Some(false), false),
            (DesktopIpcOnly, None, false),
            (DesktopIpcOnly, Some(true), false),
            (DesktopIpcOnly, Some(false), false),
        ] {
            assert_eq!(
                mode.listeners(configured, endpoint).unwrap().has_network(),
                expected
            );
        }
        assert!(matches!(
            Server.listeners(None, None),
            Ok(GatewayListeners::Network)
        ));
        assert!(Server.listeners(Some(false), None).is_err());
    }

    #[test]
    fn fixed_network_uses_readiness_and_requires_restart() {
        let ready = Arc::new(AtomicBool::new(false));
        let access = GatewayNetworkAccess::new(Server, GatewayListeners::Network, ready.clone());
        assert_eq!(access.project(None), (false, "unavailable", None));
        ready.store(true, Ordering::Release);
        assert_eq!(access.project(None), (true, "ready", None));
        assert_eq!(
            access.project(Some(false)),
            (true, "restart_required", None)
        );
        ready.store(false, Ordering::Release);
        assert_eq!(access.project(None), (false, "unavailable", None));
    }
}
