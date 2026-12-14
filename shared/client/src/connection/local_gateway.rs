//! Bind a short-lived local IPC proof to one established Gateway socket.

use super::{AlephClient, Socket};
use aleph_protocol::{gateway_probe::DesktopIpcEndpoint, system_hello::HelloParams};
use serde::Deserialize;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::{Arc, Weak};
use tokio::process::Command;
use url::{Host, Url};

#[cfg(all(test, unix))]
mod appearance_scope;

/// A live, same-account Desktop IPC connection to the current Gateway.
/// Drop this after the operation. It never keeps the TUI connection alive.
pub struct LocalGatewayProof {
    gateway: Weak<Socket>,
    desktop: AlephClient,
}

impl LocalGatewayProof {
    /// Recheck after waiting for a lock and immediately before committing.
    pub fn is_current(&self) -> bool {
        // Reconnect retires the original socket before installing a replacement.
        self.gateway
            .upgrade()
            .is_some_and(|socket| socket.requests.is_ready())
            && self.desktop.is_connected()
    }
}

#[derive(Deserialize)]
struct Status {
    endpoint_verified: bool,
    pid: u32,
    url: String,
    desktop_ipc: DesktopIpcEndpoint,
}

#[derive(Deserialize)]
struct GatewayIdentity {
    instance_id: String,
}

impl AlephClient {
    /// Capture the current connection immediately, even if the future is queued.
    /// Only the adjacent server binary can supply the verified discovery record.
    pub fn verify_local_gateway(
        &self,
        hello: HelloParams,
    ) -> impl Future<Output = Option<LocalGatewayProof>> + '_ {
        let server = std::env::current_exe()
            .ok()
            .map(|exe| Command::new(exe.with_file_name("aleph-server")));
        self.verify_local_gateway_at(hello, server)
    }

    fn verify_local_gateway_at(
        &self,
        hello: HelloParams,
        server: Option<Command>,
    ) -> impl Future<Output = Option<LocalGatewayProof>> + '_ {
        let socket = self.socket();
        let ready = socket.requests.is_ready();
        async move {
            let peer = socket.peer?;
            if !crate::local_ipc::AVAILABLE
                || !ready
                || !peer.ip().is_loopback()
                || !socket.requests.is_ready()
            {
                return None;
            }
            let timeout = crate::local_ipc::HELLO_TIMEOUT;
            tokio::time::timeout(timeout, async {
                let output = server?
                    .args(["status", "--json"])
                    .kill_on_drop(true)
                    .output()
                    .await
                    .ok()?;
                if !output.status.success() {
                    return None;
                }
                let status: Status = serde_json::from_slice(&output.stdout).ok()?;
                let endpoint = status.desktop_ipc;
                if !status.endpoint_verified
                    || status.pid == 0
                    || endpoint.instance_id.trim().is_empty()
                    || !matches_gateway(self.url.as_deref()?, peer, &status.url)
                {
                    return None;
                }
                let (desktop, _) = Self::connect_local_for_pid(&endpoint.path, status.pid, &hello)
                    .await
                    .ok()?;
                // A normal call could follow a reconnect. Query only the pinned socket.
                let identity: GatewayIdentity = self
                    .request(&socket, "gateway.identity.get", None::<()>, timeout, false)
                    .await
                    .ok()?;
                let proof = LocalGatewayProof {
                    gateway: Arc::downgrade(&socket),
                    desktop,
                };
                (identity.instance_id == endpoint.instance_id && proof.is_current())
                    .then_some(proof)
            })
            .await
            .ok()
            .flatten()
        }
    }
}

fn matches_gateway(target: &str, peer: SocketAddr, advertised: &str) -> bool {
    let Ok(url) = Url::parse(target) else {
        return false;
    };
    let scheme = match url.scheme() {
        "ws" => "http",
        "wss" => "https",
        _ => return false,
    };
    let local_host = match url.host() {
        Some(Host::Domain("localhost")) => true,
        Some(Host::Ipv4(ip)) => peer.ip() == ip,
        Some(Host::Ipv6(ip)) => peer.ip() == ip,
        _ => false,
    };
    // The endpoint writer advertises a concrete HTTP(S) socket address.
    local_host
        && peer.ip().is_loopback()
        && url.port_or_known_default() == Some(peer.port())
        && url.path() == "/ws"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && advertised == format!("{scheme}://{peer}")
}
