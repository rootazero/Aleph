//! Startup policy and the serving observation for Gateway HTTP and WebSocket ingress.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;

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
            "apply": "restart"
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

/// A boot's selected listener plan, observed through its existing readiness gate.
#[derive(Clone)]
pub struct GatewayNetworkAccess {
    launch: GatewayLaunchMode,
    network_selected: bool,
    ready: Arc<AtomicBool>,
}

impl GatewayNetworkAccess {
    pub fn new(
        launch: GatewayLaunchMode,
        listeners: GatewayListeners<'_>,
        ready: Arc<AtomicBool>,
    ) -> Self {
        Self {
            launch,
            network_selected: listeners.has_network(),
            ready,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.network_selected && self.ready.load(Ordering::Acquire)
    }

    pub(crate) fn configured_enabled(&self, configured: Option<bool>) -> bool {
        configured.unwrap_or(self.launch.default_network())
    }

    pub(crate) fn project(
        &self,
        configured: Option<bool>,
    ) -> (bool, &'static str, Option<&'static str>) {
        let desired = self.configured_enabled(configured);
        if !self.ready.load(Ordering::Acquire) {
            return (false, "unavailable", None);
        }
        if self.launch == GatewayLaunchMode::DesktopIpcOnly && desired {
            return (false, "disabled", Some("This launch forces Desktop IPC only. Restart without --desktop-ipc-only to allow network access."));
        }
        if desired != self.network_selected {
            return (self.network_selected, "restart_required", None);
        }
        if self.network_selected {
            (true, "ready", None)
        } else {
            (false, "disabled", None)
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
    fn observed_state_uses_readiness_and_the_selected_listener() {
        let ready = Arc::new(AtomicBool::new(false));
        let access = GatewayNetworkAccess::new(
            Server,
            GatewayListeners::Dual(Path::new("/private/desktop.sock")),
            ready.clone(),
        );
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
