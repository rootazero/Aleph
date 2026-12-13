#![cfg(unix)]

use std::{
    os::unix::fs::{symlink, PermissionsExt},
    path::Path,
    process::Output,
    time::Duration,
};

use aleph_protocol::framing::DEFAULT_MAX_PAYLOAD_BYTES;
use serde_json::{json, Value};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::{TcpListener, UnixListener, UnixStream},
    process::Command,
    time::timeout,
};

async fn run(config: &Path, args: &[&str]) -> Output {
    timeout(
        Duration::from_secs(15),
        Command::new(env!("CARGO_BIN_EXE_aleph"))
            .env("HOME", config.parent().unwrap())
            .env("ALEPH_HOME", config.parent().unwrap())
            .arg("--config")
            .arg(config)
            .args(args)
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("memory delete did not exit")
    .unwrap()
}

async fn fixture() -> (tempfile::TempDir, TcpListener) {
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    std::fs::write(
        dir.path().join("cli.toml"),
        format!("server = \"ws://{}/ws\"\n", listener.local_addr().unwrap()),
    )
    .unwrap();
    (dir, listener)
}

async fn read_frame(stream: &mut UnixStream) -> Value {
    let size = stream.read_u32().await.unwrap();
    assert!((1..=DEFAULT_MAX_PAYLOAD_BYTES).contains(&size));
    let mut payload = vec![0; size as usize];
    stream.read_exact(&mut payload).await.unwrap();
    serde_json::from_slice(&payload).unwrap()
}

async fn request_after_hello(listener: &UnixListener) -> (UnixStream, Value) {
    let (mut stream, _) = listener.accept().await.unwrap();
    let hello = read_frame(&mut stream).await;
    assert_eq!(hello["method"], "system.hello");
    let response = serde_json::to_vec(&json!({
        "jsonrpc": "2.0",
        "id": hello["id"],
        "result": {
            "protocol": {"major": 1, "minor": 0},
            "server": {"name": "fixture", "version": "1"},
            "connection_id": "fixture-connection",
            "features": [],
            "limits": {"max_message_bytes": DEFAULT_MAX_PAYLOAD_BYTES, "max_inflight_requests": 2}
        }
    }))
    .unwrap();
    stream.write_u32(response.len() as u32).await.unwrap();
    stream.write_all(&response).await.unwrap();
    let request = read_frame(&mut stream).await;
    (stream, request)
}

#[tokio::test]
async fn memory_delete_rejects_conflicting_explicit_targets_before_connecting() {
    let (dir, tcp) = fixture().await;
    let endpoint = dir.path().join("ipc");
    let ipc = UnixListener::bind(&endpoint).unwrap();
    let url = format!("ws://{}/ws", tcp.local_addr().unwrap());
    let output = run(
        &dir.path().join("cli.toml"),
        &[
            "--server",
            &url,
            "memory",
            "delete",
            "example",
            "--desktop-ipc",
            endpoint.to_str().unwrap(),
        ],
    )
    .await;
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(
        stderr.contains("--server conflicts with --desktop-ipc"),
        "{stderr}"
    );
    assert!(timeout(Duration::from_millis(100), tcp.accept())
        .await
        .is_err());
    assert!(timeout(Duration::from_millis(100), ipc.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn memory_delete_rejects_missing_and_symlink_ipc_without_fallback() {
    let (dir, tcp) = fixture().await;
    let real_endpoint = dir.path().join("ipc");
    let local = UnixListener::bind(&real_endpoint).unwrap();
    let alias = dir.path().join("alias");
    symlink(&real_endpoint, &alias).unwrap();
    for endpoint in [dir.path().join("missing"), alias] {
        let output = run(
            &dir.path().join("cli.toml"),
            &[
                "memory",
                "delete",
                "example",
                "--desktop-ipc",
                endpoint.to_str().unwrap(),
            ],
        )
        .await;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(!output.status.success());
        assert!(stderr.contains("Connection error:"), "{stderr}");
        assert!(!stderr.contains("outcome unknown"), "{stderr}");
    }
    assert!(timeout(Duration::from_millis(100), local.accept())
        .await
        .is_err());
    assert!(timeout(Duration::from_millis(100), tcp.accept())
        .await
        .is_err());
}

#[tokio::test]
async fn memory_delete_reports_a_lost_reply_and_sends_only_once() {
    let (dir, tcp) = fixture().await;
    let endpoint = dir.path().join("ipc");
    let listener = UnixListener::bind(&endpoint).unwrap();
    let config = dir.path().join("cli.toml");
    let args = [
        "memory",
        "delete",
        "example",
        "--desktop-ipc",
        endpoint.to_str().unwrap(),
    ];
    let peer = async {
        let Ok((mut stream, request)) =
            timeout(Duration::from_secs(5), request_after_hello(&listener)).await
        else {
            return 0;
        };
        assert_eq!(request["method"], "memory.delete");
        assert_eq!(request["params"]["id"], "example");
        let key = request["params"]["idempotency_key"].as_str().unwrap();
        assert!(uuid::Uuid::parse_str(key).is_ok(), "{request}");
        let delete_attempts = 1;
        stream.shutdown().await.unwrap();
        let mut remaining = Vec::new();
        stream.read_to_end(&mut remaining).await.unwrap();
        assert!(remaining.is_empty(), "more requests on the same connection");
        delete_attempts
    };
    let (output, delete_attempts) = tokio::join!(run(&config, &args), peer);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success());
    assert!(stderr.contains("outcome unknown"), "{stderr}");
    assert!(stderr.contains("same instance"), "{stderr}");
    assert_eq!(delete_attempts, 1);
    assert!(timeout(Duration::from_millis(100), listener.accept())
        .await
        .is_err());
    assert!(timeout(Duration::from_millis(100), tcp.accept())
        .await
        .is_err());
}
