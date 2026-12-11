use std::io;

use axum::{http::StatusCode, middleware, Extension};
use tokio::{net::TcpListener, sync::watch};
use tokio_util::task::TaskTracker;

use super::{Arc, CancellationToken, GatewayError, GatewayServer, GatewaySharedState, SocketAddr};
use crate::cli::endpoint::{
    build_endpoint_url, remove_endpoint_if_matches, write_endpoint, IpcEndpoint,
};
use crate::gateway::network_access::{NetworkIntent, NetworkSnapshot, NetworkStatus};
use crate::gateway::MdnsBroadcaster;

pub(super) struct NetworkSocket {
    listener: TcpListener,
    tls: Option<(axum_server::tls_rustls::RustlsConfig, String)>,
}

impl NetworkSocket {
    pub(super) async fn bind(server: &GatewayServer) -> Result<Self, GatewayError> {
        let addr = server.addr.ok_or_else(|| {
            GatewayError::ConnectionError("No Gateway bind address configured".into())
        })?;
        server.check_network_exposure(addr)?;
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|source| GatewayError::BindFailed { addr, source })?;
        let tls = server.prepare_network_tls().await?;
        Ok(Self { listener, tls })
    }

    pub(super) fn local_addr(&self) -> Result<SocketAddr, GatewayError> {
        self.listener.local_addr().map_err(|error| {
            GatewayError::ConnectionError(format!("Gateway bound address: {error}"))
        })
    }

    pub(super) async fn serve(
        self,
        server: &GatewayServer,
        state: Arc<GatewaySharedState>,
        lifetime: NetworkConnections,
        handle: axum_server::Handle<SocketAddr>,
    ) -> Result<(), GatewayError> {
        let addr = self.local_addr()?;
        let router = server.network_router(state, lifetime.stop.clone(), self.tls.is_some(), addr);
        let router = router
            .layer(middleware::from_fn({
                let stop = lifetime.stop.clone();
                move |req, next: middleware::Next| {
                    let stop = stop.clone();
                    async move {
                        if stop.is_cancelled() {
                            return axum::response::IntoResponse::into_response(
                                StatusCode::SERVICE_UNAVAILABLE,
                            );
                        }
                        next.run(req).await
                    }
                }
            }))
            .layer(Extension(lifetime));
        let router = router.into_make_service_with_connect_info::<SocketAddr>();
        let server = axum_server::Server::<SocketAddr>::from_listener(self.listener).handle(handle);
        match self.tls {
            Some((config, _)) => {
                server
                    .acceptor(axum_server::tls_rustls::RustlsAcceptor::new(config))
                    .serve(router)
                    .await
            }
            None => server.serve(router).await,
        }
        .map_err(|error| GatewayError::ConnectionError(error.to_string()))
    }

    pub(super) fn announce(&self, addr: SocketAddr) {
        if let Some((_, fingerprint)) = &self.tls {
            tracing::info!(%addr, %fingerprint, "Aleph listening with TLS");
        } else {
            tracing::info!(%addr, "Aleph listening on HTTP and WebSocket");
        }
    }
}

#[derive(Clone, Default)]
pub(crate) struct NetworkConnections {
    pub stop: CancellationToken,
    pub upgrades: TaskTracker,
}

impl NetworkConnections {
    pub fn stop(&self) {
        self.stop.cancel();
        self.upgrades.close();
    }
}

pub(super) struct DesktopDiscovery {
    dir: std::path::PathBuf,
    published: IpcEndpoint,
    tls: bool,
}

impl DesktopDiscovery {
    pub(super) fn publish_ipc(
        dir: std::path::PathBuf,
        path: &std::path::Path,
        instance_id: &str,
        tls: bool,
    ) -> io::Result<Self> {
        let desktop = aleph_protocol::gateway_probe::DesktopIpcEndpoint {
            instance_id: instance_id.into(),
            path: path.into(),
        };
        let published = IpcEndpoint::for_listeners(None, Some(desktop));
        write_endpoint(&dir, &published)?;
        Ok(Self {
            dir,
            published,
            tls,
        })
    }

    fn publish(&mut self, address: Option<SocketAddr>) -> io::Result<()> {
        let mut next = self.published.clone();
        next.set_network_url(address.map(|addr| build_endpoint_url(addr, self.tls)));
        write_endpoint(&self.dir, &next)?;
        self.published = next;
        Ok(())
    }
}

impl Drop for DesktopDiscovery {
    fn drop(&mut self) {
        if let Err(error) = remove_endpoint_if_matches(&self.dir, &self.published) {
            tracing::warn!(%error, "Could not withdraw Gateway discovery");
        }
    }
}

pub(super) async fn run(
    server: &GatewayServer,
    state: Arc<GatewaySharedState>,
    stop: &CancellationToken,
    owner: watch::Sender<NetworkSnapshot>,
    mut discovery: DesktopDiscovery,
) {
    let mut revisions = owner.subscribe();
    loop {
        let intent = revisions.borrow_and_update().intent;
        if stop.is_cancelled() {
            break;
        }
        if intent.enabled {
            update(&owner, intent, NetworkStatus::Binding);
            if let Err(error) = serve_generation(
                server,
                state.clone(),
                stop,
                &owner,
                &mut revisions,
                intent,
                &mut discovery,
            )
            .await
            {
                tracing::warn!(%error, "Gateway network listener unavailable");
                if update(&owner, intent, NetworkStatus::Failed(error.to_string())) {
                    notify(server);
                }
            }
        } else {
            if update(&owner, intent, NetworkStatus::Disabled) {
                notify(server);
            }
        }
        tokio::select! {
            _ = stop.cancelled() => break,
            _ = changed(&mut revisions, intent) => {},
        }
    }
}

async fn serve_generation(
    server: &GatewayServer,
    state: Arc<GatewaySharedState>,
    stop: &CancellationToken,
    owner: &watch::Sender<NetworkSnapshot>,
    revisions: &mut watch::Receiver<NetworkSnapshot>,
    intent: NetworkIntent,
    discovery: &mut DesktopDiscovery,
) -> Result<(), GatewayError> {
    let socket = tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(()),
        _ = changed(revisions, intent) => return Ok(()),
        result = NetworkSocket::bind(server) => result?,
    };
    let address = socket.local_addr()?;
    let connections = NetworkConnections::default();
    let handle = axum_server::Handle::new();
    let serving = socket.serve(server, state, connections.clone(), handle.clone());
    tokio::pin!(serving);
    tokio::select! {
        biased;
        _ = stop.cancelled() => return Ok(()),
        _ = changed(revisions, intent) => return Ok(()),
        result = &mut serving => return result.and_then(|()| Err(listener_ended())),
        address = handle.listening() => {
            if address.is_none() {
                return serving.await.and_then(|()| Err(listener_ended()));
            }
        },
    }
    let mut publication = Ok(false);
    owner.send_if_modified(|snapshot| {
        if snapshot.intent != intent || stop.is_cancelled() {
            return false;
        }
        publication = discovery.publish(Some(address)).map(|()| true);
        if publication.is_ok() {
            snapshot.status = NetworkStatus::Serving(address);
            snapshot.status_generation = intent.generation;
        }
        publication.is_ok()
    });
    let published = publication.map_err(|error| {
        GatewayError::ConnectionError(format!("Network discovery publication: {error}"))
    })?;
    if !published {
        return Ok(());
    }
    let mdns = advertise(address);
    notify(server);
    tracing::info!(%address, "Gateway network listener ready");
    let exited = tokio::select! {
        biased;
        _ = stop.cancelled() => None,
        _ = changed(revisions, intent) => None,
        result = &mut serving => Some(result),
    };
    connections.stop();
    let withdrawal = discovery.publish(None);
    drop(mdns);
    owner.send_modify(|snapshot| snapshot.status = NetworkStatus::Draining);
    handle.graceful_shutdown(Some(super::NETWORK_DRAIN_TIMEOUT));
    let (network, _) = tokio::join!(
        async {
            match exited {
                Some(result) => result.and_then(|()| Err(listener_ended())),
                None => serving.await,
            }
        },
        tokio::time::timeout(super::NETWORK_DRAIN_TIMEOUT, connections.upgrades.wait()),
    );
    network.and(withdrawal.map_err(|error| {
        GatewayError::ConnectionError(format!("Network discovery withdrawal: {error}"))
    }))
}

fn listener_ended() -> GatewayError {
    GatewayError::ConnectionError("Network listener stopped unexpectedly".into())
}

pub(super) fn advertise(address: SocketAddr) -> Option<MdnsBroadcaster> {
    MdnsBroadcaster::new(address, "aleph")
        .map_err(|error| {
            tracing::warn!(%error, "mDNS network announcement failed");
        })
        .ok()
}

fn update(
    owner: &watch::Sender<NetworkSnapshot>,
    intent: NetworkIntent,
    status: NetworkStatus,
) -> bool {
    owner.send_if_modified(|snapshot| {
        if snapshot.intent != intent || snapshot.status == status {
            return false;
        }
        snapshot.status = status;
        snapshot.status_generation = intent.generation;
        true
    })
}

fn notify(server: &GatewayServer) {
    let event = crate::gateway::event_bus::TopicEvent::new(
        "gateway.network.changed",
        serde_json::Value::Null,
    );
    let _ = server.event_bus().publish_json(&event);
}

async fn changed(receiver: &mut watch::Receiver<NetworkSnapshot>, intent: NetworkIntent) {
    let _ = receiver
        .wait_for(|snapshot| snapshot.intent != intent)
        .await;
}
