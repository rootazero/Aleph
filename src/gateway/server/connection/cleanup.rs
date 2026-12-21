//! Cleanup phase — post-disconnect teardown.
//!
//! The original `handle_connection` inlined its cleanup after the main
//! `tokio::select!` loop fell through (token-rotated close, device-revoked
//! close, idle-timeout close, normal socket end, …). Everything that must
//! run exactly once per connection — deregistering the node, removing
//! presence, releasing subscriptions, freeing the PTY viewport lock,
//! cancelling in-flight reverse-RPC calls — lives in `run_cleanup`.
//!
//! Called from the orchestrator (`connection/mod.rs::handle_connection`)
//! via a single call site after the loop breaks.
//!
//! All items are `pub(super)` so only the orchestrator in
//! `connection/mod.rs` can call into this module; the test module in
//! `handler.rs` does not exercise cleanup directly — its
//! `node_shape_connect_registers_and_disconnect_deregisters` covers the
//! registry half at the `NodeRegistry` seam.

use std::sync::Arc;
use tracing::{debug, info, warn};

use super::ConnectionContext;

/// Await the best-effort SQLite stamp without blocking a runtime worker.
/// Callers release the connections-map lock before entering this boundary.
pub(super) async fn touch_device_last_seen(
    store: Arc<crate::gateway::security::store::SecurityStore>,
    device_id: String,
) {
    let result = tokio::task::spawn_blocking(move || store.touch_device(&device_id)).await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(e)) => debug!("failed to stamp device last_seen: {e}"),
        Err(e) => debug!("device last_seen task failed: {e}"),
    }
}

/// Record a verified V1 peer after its hello reply has been sent.
pub(super) fn join_v1_presence(
    ctx: &ConnectionContext,
    conn_id: &str,
    device_id: Option<String>,
    platform: &str,
) {
    use crate::gateway::{
        event_bus::TopicEvent,
        presence::{ConnectionRole, PresenceEntry},
    };

    let now = chrono::Utc::now();
    ctx.presence.upsert(
        conn_id.to_owned(),
        PresenceEntry {
            conn_id: conn_id.to_owned(),
            device_id,
            device_name: platform.to_owned(),
            platform: platform.to_owned(),
            role: ConnectionRole::User,
            connected_at: now,
            last_heartbeat: now,
        },
    );
    ctx.state_versions.bump_presence();
    if let Err(error) = ctx.event_bus.publish_json(
        &TopicEvent::new("presence.joined", serde_json::json!({"conn_id": conn_id}))
            .with_state_version(ctx.state_versions.snapshot()),
    ) {
        warn!(%error, %conn_id, "failed to publish presence.joined event");
    }
}

pub(super) fn detach_connection(
    connections: &mut std::collections::HashMap<String, super::ConnectionState>,
    id: &str,
) -> Option<super::ConnectionState> {
    let state = connections.remove(id)?;
    state.disconnected.cancel();
    Some(state)
}

/// Disconnect-side cleanup shared by every termination path inside
/// `handle_connection`.
///
/// Order matters here:
///
/// 1. Remove the connection from the shared map so any new traffic on this
///    socket sees `caller_role: "guest"` (fail-closed) and stops being
///    delivered to a `caller_role` this process no longer recognises.
/// 2. Cancel in-flight reverse-RPC calls so node_invoke / node_file /
///    approval callers do not block on their per-call timeout (≤130s)
///    against a node that is already gone — see openclaw
///    `node-registry.unregister()`.
/// 3. Deregister this socket from the cluster node registry AND emit
///    `node.disconnected` if the registration was ours. (The
///    operator-deregister path emits the event itself, so the guard
///    here skips the second publish; see
///    `cluster::enrollment::tests::deregister_publishes_node_disconnected_on_live_eviction`.)
/// 4. Remove presence + bump state-version + emit `presence.left`.
/// 5. Release subscriptions owned by this connection.
/// 6. Release any PTY viewport constraints (`caller_identity::CALLER_CONN_ID`
///    / `PtyManager::note_viewport`) so a crashed tab does not pin a shared
///    terminal's size.
pub(super) async fn run_cleanup(
    conn_id: &str,
    ctx: &ConnectionContext,
    rpc_pending: &Arc<crate::cluster::PendingInvokes>,
) {
    // 1. Shared connection map
    {
        let mut conns = ctx.connections.write().await;
        detach_connection(&mut conns, conn_id);
    }

    if let Some(host) = crate::capability::projection_host::projection_host() {
        host.trade_views.lock().unwrap().disconnect(conn_id);
    }
    // 2. Fail-fast every in-flight reverse-RPC call bound to this socket.
    let cancelled = rpc_pending.cancel_all();
    if cancelled > 0 {
        debug!(
            "Connection {} closed: cancelled {} in-flight reverse-RPC call(s)",
            conn_id, cancelled
        );
    }

    // 3. Cluster node registry: drop this connection's node session if it was a
    //    node, and emit a `node.disconnected` lifecycle event.
    //
    //    The registry hands back the session it actually removed, so the
    //    identity published below comes from the SAME critical section that
    //    removed it. Reading the identity separately first could name a
    //    different session than the one removed (a re-announce on this same
    //    connection between the two reads).
    if let Some(session) = ctx.node_registry.deregister(conn_id) {
        let node_id = session.node_id;
        let name = session.device_name;
        if let Some(store) = ctx.security_store.as_ref() {
            touch_device_last_seen(store.clone(), node_id.clone()).await;
        }
        if let Err(e) = ctx
            .event_bus
            .publish_json(&crate::gateway::event_bus::TopicEvent::new(
                "node.disconnected",
                serde_json::json!({"node_id": node_id, "name": name, "conn_id": conn_id}),
            ))
        {
            warn!(
                error = %e,
                node_id = %node_id,
                conn_id = %conn_id,
                "failed to publish node.disconnected event"
            );
        }
    }

    // 4. Presence + lifecycle event
    if let Some(_entry) = ctx.presence.remove(conn_id) {
        ctx.state_versions.bump_presence();
        if let Err(e) = ctx.event_bus.publish_json(
            &crate::gateway::event_bus::TopicEvent::new(
                "presence.left",
                serde_json::json!({"conn_id": conn_id}),
            )
            .with_state_version(ctx.state_versions.snapshot()),
        ) {
            warn!(
                error = %e,
                conn_id = %conn_id,
                "failed to publish presence.left event"
            );
        }
    }

    // 5. Subscriptions owned by this connection
    ctx.subscription_manager.remove_connection(conn_id).await;

    // 6. PTY viewport lock
    if let Some(manager) = ctx.event_visibility.terminal_manager() {
        manager.release_conn(conn_id);
    }

    info!("Connection closed: {}", conn_id);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gateway::security::store::{DeviceUpsertData, SecurityStore};

    #[tokio::test]
    async fn last_seen_is_persisted_before_the_boundary_returns() {
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        store
            .upsert_device(&DeviceUpsertData {
                device_id: "node-1",
                device_name: "Node",
                device_type: None,
                public_key: b"key",
                fingerprint: "fingerprint",
                role: "node",
                scopes: &[],
                user_id: None,
            })
            .unwrap();
        assert!(store
            .get_device("node-1")
            .unwrap()
            .unwrap()
            .last_seen_at
            .is_none());
        touch_device_last_seen(store.clone(), "node-1".to_string()).await;
        assert!(store
            .get_device("node-1")
            .unwrap()
            .unwrap()
            .last_seen_at
            .is_some());
    }
}
