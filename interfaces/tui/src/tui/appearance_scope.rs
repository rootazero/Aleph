//! Native cross-target access for a single TUI appearance operation.

use aleph_client::{AlephClient, LocalGatewayProof};
use aleph_protocol::system_hello::{ClientHello, HelloParams, ProtocolVersion};
use std::future::Future;

/// The current terminal is always in scope, including while disconnected.
#[derive(Default)]
pub(super) struct AppearanceScope(Option<LocalGatewayProof>);

impl AppearanceScope {
    /// Capture the Gateway before queuing work. Keep the proof until the last
    /// scope check, then drop it to close the dedicated IPC connection.
    pub(super) fn verify_desktop(client: &AlephClient) -> impl Future<Output = Self> + '_ {
        let verification = client.verify_local_gateway(verification_hello());
        async move { Self(verification.await) }
    }

    pub(super) fn allows_desktop(&self) -> bool {
        self.0.as_ref().is_some_and(LocalGatewayProof::is_current)
    }
}

fn verification_hello() -> HelloParams {
    HelloParams {
        protocol: ProtocolVersion { major: 1, minor: 0 },
        client: ClientHello {
            name: "aleph-tui".into(),
            version: env!("CARGO_PKG_VERSION").into(),
            platform: std::env::consts::OS.into(),
            ui_runtime: "tui".into(),
        },
        features: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disconnected_scope_never_grants_desktop_access() {
        assert!(!AppearanceScope::default().allows_desktop());
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn a_desktop_ipc_handshake_alone_cannot_stand_in_for_the_tui_gateway() {
        use aleph_client::local_ipc::{read_frame, write_frame, MAX_FRAME_BYTES};
        use serde_json::{json, Value};
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let endpoint = dir.path().join("ipc");
        let listener = tokio::net::UnixListener::bind(&endpoint).unwrap();
        let server = tokio::spawn(async move {
            let (mut stream, _) = listener.accept().await.unwrap();
            let hello: Value =
                serde_json::from_str(&read_frame(&mut stream).await.unwrap().unwrap()).unwrap();
            let reply = json!({"jsonrpc":"2.0", "id":hello["id"], "result":{
                "protocol":{"major":1,"minor":0}, "server":{"name":"aleph-server","version":"1"},
                "connection_id":"ipc-id", "features":[],
                "limits":{"max_message_bytes":MAX_FRAME_BYTES,"max_inflight_requests":2}
            }});
            write_frame(&mut stream, &reply.to_string()).await.unwrap();
            assert!(read_frame(&mut stream).await.unwrap().is_none());
        });
        let (client, _) = AlephClient::connect_local_for_pid(
            &endpoint,
            std::process::id(),
            &verification_hello(),
        )
        .await
        .unwrap();
        let scope = AppearanceScope::verify_desktop(&client).await;
        assert!(client.is_connected());
        assert!(!scope.allows_desktop());
        drop(client);
        server.await.unwrap();
    }

    #[test]
    fn verification_does_not_subscribe_to_desktop_events() {
        let hello = verification_hello();
        assert_eq!(hello.client.name, "aleph-tui");
        assert!(hello.features.is_empty());
    }
}
