use super::*;
use crate::local_ipc::{read_frame, write_frame, MAX_FRAME_BYTES};
use crate::CliConfig;
use futures_util::{SinkExt, StreamExt};
use serde_json::{json, Value};
use std::os::unix::fs::PermissionsExt;
use tokio::net::{TcpListener, UnixListener};
use tokio_tungstenite::tungstenite::Message;

struct Fixture {
    _dir: tempfile::TempDir,
    status: Value,
    gateway: AlephClient,
    ipc: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = tempfile::tempdir_in("/tmp").unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let socket = dir.path().join("ipc");
        let listener = UnixListener::bind(&socket).unwrap();
        let ipc = tokio::spawn(async move {
            // Keep a second handshake available to test a fresh proof after reconnect.
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().await.unwrap();
                let Some(text) = read_frame(&mut stream).await.unwrap() else {
                    return;
                };
                let hello: Value = serde_json::from_str(&text).unwrap();
                assert_eq!(hello["method"], "system.hello");
                let reply = json!({"jsonrpc":"2.0", "id":hello["id"], "result":{
                    "protocol":{"major":1,"minor":0}, "server":{"name":"aleph-server","version":"1"},
                    "connection_id":"ipc-id", "features":[],
                    "limits":{"max_message_bytes":MAX_FRAME_BYTES,"max_inflight_requests":2}
                }});
                write_frame(&mut stream, &reply.to_string()).await.unwrap();
                assert!(read_frame(&mut stream).await.unwrap().is_none());
            }
        });
        let tcp = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = tcp.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (stream, _) = tcp.accept().await.unwrap();
                let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let req: Value = serde_json::from_str(&text).unwrap();
                    let result = match req["method"].as_str().unwrap() {
                        "connect" => json!({"role":"operator"}),
                        "gateway.identity.get" => json!({"instance_id":"live-instance"}),
                        _ => panic!("unexpected method"),
                    };
                    let reply = json!({"jsonrpc":"2.0", "id":req["id"], "result":result});
                    ws.send(Message::Text(reply.to_string().into()))
                        .await
                        .unwrap();
                }
            }
        });
        let (gateway, _) = AlephClient::connect(&format!("ws://{addr}/ws"), &CliConfig::default())
            .await
            .unwrap();
        let status = json!({
            "pid":std::process::id(), "endpoint_verified":true, "url":format!("http://{addr}"),
            "desktop_ipc":{"instance_id":"live-instance", "path":socket}
        });
        Self {
            _dir: dir,
            status,
            gateway,
            ipc,
        }
    }

    fn verify(&self) -> impl std::future::Future<Output = Option<LocalGatewayProof>> + '_ {
        // Executing a freshly written script races parallel forks (ETXTBSY).
        let mut server = Command::new("/bin/sh");
        server
            .args([
                "-c",
                r#"[ "$*" = 'status --json' ] || exit 1; printf '%s' "$STATUS""#,
                "aleph-server",
            ])
            .env("STATUS", self.status.to_string());
        let hello = serde_json::from_value(json!({
            "protocol":{"major":1,"minor":0}, "features":[],
            "client":{"name":"aleph-tui","version":"1","platform":"linux","ui_runtime":"tui"}
        }))
        .unwrap();
        self.gateway.verify_local_gateway_at(hello, Some(server))
    }
}

#[tokio::test]
async fn same_user_ipc_and_live_gateway_grant_until_ipc_retires() {
    let fixture = Fixture::new().await;
    let proof = fixture.verify().await.unwrap();
    assert!(proof.is_current());
    fixture.ipc.abort();
    let _ = fixture.ipc.await;
    tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while proof.is_current() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert!(fixture.gateway.is_connected());
}

#[tokio::test]
async fn pending_or_granted_proof_cannot_follow_reconnect_at_same_address() {
    let fixture = Fixture::new().await;
    let proof = fixture.verify().await.unwrap();
    let pending = fixture.verify();
    fixture.gateway.close().await.unwrap();
    assert!(!proof.is_current());
    fixture
        .gateway
        .reconnect(&CliConfig::default())
        .await
        .unwrap();
    assert!(fixture.gateway.is_connected());
    assert!(!proof.is_current());
    drop(proof);
    assert!(pending.await.is_none());
    let fresh = fixture.verify().await.unwrap();
    assert!(fresh.is_current());
    drop(fresh);
    tokio::time::timeout(std::time::Duration::from_secs(2), fixture.ipc)
        .await
        .unwrap()
        .unwrap();
}

#[tokio::test]
async fn proof_does_not_keep_gateway_alive() {
    let fixture = Fixture::new().await;
    let proof = fixture.verify().await.unwrap();
    drop(fixture.gateway);
    assert!(!proof.is_current());
}

#[tokio::test]
async fn loopback_with_another_instance_or_unverified_writer_is_denied() {
    let mut fixture = Fixture::new().await;
    fixture.status["endpoint_verified"] = json!(false);
    assert!(fixture.verify().await.is_none());
    fixture.status["endpoint_verified"] = json!(true);
    fixture.status["desktop_ipc"]["instance_id"] = json!("other-instance");
    assert!(fixture.verify().await.is_none());
}

#[tokio::test]
async fn local_endpoint_must_match_the_pid_reported_by_status() {
    let mut fixture = Fixture::new().await;
    fixture.status["pid"] = json!(std::process::id() + 1);
    assert!(fixture.verify().await.is_none());
}

#[test]
fn gateway_must_match_actual_loopback_peer_and_advertised_transport() {
    let peer = "127.0.0.1:18790".parse().unwrap();
    let advertised = "http://127.0.0.1:18790";
    assert!(matches_gateway("ws://localhost:18790/ws", peer, advertised));
    assert!(!matches_gateway(
        "ws://remote.example:18790/ws",
        peer,
        advertised
    ));
    assert!(!matches_gateway(
        "ws://localhost:18790/ws",
        "192.0.2.1:18790".parse().unwrap(),
        advertised
    ));
    assert!(!matches_gateway(
        "ws://127.0.0.1:18790/ws",
        peer,
        "http://127.0.0.1:19000"
    ));
    assert!(!matches_gateway(
        "wss://127.0.0.1:18790/ws",
        peer,
        advertised
    ));
}
