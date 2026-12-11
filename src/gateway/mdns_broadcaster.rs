//! DNS-SD advertisement for a bound Gateway listener.

use std::net::SocketAddr;

use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};

/// Publishes an `_aleph._tcp.local.` service while its listener is available.
pub struct MdnsBroadcaster {
    daemon: ServiceDaemon,
    fullname: String,
}

impl MdnsBroadcaster {
    pub fn new(address: SocketAddr, instance: &str) -> Result<Self, mdns_sd::Error> {
        let ip = address.ip();
        let addresses = if ip.is_unspecified() {
            String::new()
        } else {
            ip.to_string()
        };
        let mut service = ServiceInfo::new(
            aleph_protocol::GATEWAY_MDNS_SERVICE,
            instance,
            &format!("{instance}.local."),
            addresses,
            address.port(),
            None,
        )?;
        let broadcaster = Self {
            daemon: ServiceDaemon::new()?,
            fullname: service.get_fullname().to_owned(),
        };
        if ip.is_unspecified() {
            broadcaster.daemon.disable_interface(if address.is_ipv4() {
                IfKind::IPv6
            } else {
                IfKind::IPv4
            })?;
            service = service.enable_addr_auto();
        }
        broadcaster.daemon.register(service)?;
        Ok(broadcaster)
    }
}

impl Drop for MdnsBroadcaster {
    fn drop(&mut self) {
        if let Err(error) = self.daemon.unregister(&self.fullname) {
            tracing::warn!(%error, service = %self.fullname, "mDNS advertisement withdrawal failed");
        }
        if let Err(error) = self.daemon.shutdown() {
            tracing::warn!(%error, "mDNS daemon shutdown failed");
        }
    }
}
