//! Integration coverage for the gateway HTTP probes (Spec 2 / G2).
//!
//! Unlike `src/gateway/server/probe.rs`'s unit tests, which call the
//! handlers directly, these spawn a real `GatewayServer` and hit the
//! routes over HTTP — verifying the routes are actually mounted in
//! `build_router`.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use alephcore::gateway::server::{
    GatewayConfig, GatewayListeners, GatewayRunControl, GatewayShutdown,
};
use alephcore::gateway::GatewayServer;
use reqwest::StatusCode;

async fn spawn() -> (String, Arc<AtomicBool>, GatewayShutdown) {
    let addr = "127.0.0.1:0".parse().unwrap();
    let server = GatewayServer::with_config(addr, GatewayConfig::default());
    let ready = server.ready.clone();
    let (shutdown, control, receipt) = GatewayRunControl::channel();
    tokio::spawn(async move {
        server
            .serve_listeners(control, GatewayListeners::Network)
            .await
            .unwrap();
    });
    let started = tokio::time::timeout(Duration::from_secs(5), receipt)
        .await
        .expect("Gateway startup timed out")
        .expect("Gateway stopped before readiness");
    assert!(ready.load(Ordering::Acquire));
    let bound = started.network_addr().expect("network listener");
    (format!("http://{bound}"), ready, shutdown)
}

#[tokio::test]
async fn health_returns_200_with_identity_fields() {
    let (origin, _ready, _guard) = spawn().await;

    let resp = reqwest::get(format!("{origin}/health"))
        .await
        .expect("GET /health");
    assert_eq!(resp.status(), StatusCode::OK);

    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["status"], "ok");
    assert!(body["instance_id"].is_string());
    assert!(body["version"].is_string());
    assert!(body["uptime_secs"].is_number());
    assert!(body["started_at_unix"].is_number());
}

#[tokio::test]
async fn ready_reflects_the_flag_on_a_running_gateway() {
    let (origin, ready, _guard) = spawn().await;

    // The listener has already committed readiness. Exercise both probe states.
    ready.store(false, Ordering::Release);
    let resp = reqwest::get(format!("{origin}/ready"))
        .await
        .expect("GET /ready (booting)");
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ready"], false);
    assert_eq!(body["phase"], "booting");

    ready.store(true, Ordering::Release);
    let resp = reqwest::get(format!("{origin}/ready"))
        .await
        .expect("GET /ready (complete)");
    assert_eq!(resp.status(), StatusCode::OK);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ready"], true);
    assert_eq!(body["phase"], "complete");
}
