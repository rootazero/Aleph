use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;

use aleph_a2a_wire::{A2ATask, TaskState};
use aleph_protocol::a2a_provider::{
    EndpointProfile, ProviderProtocol, TransportContext, TransportPolicy, A2A_PROVIDER_PROTOCOL,
};
use axum::{routing::post, Json, Router};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::mpsc::unbounded_channel;
use tokio::time::timeout;

use super::*;

fn install_test_provider() -> (tempfile::TempDir, PathBuf) {
    let provider = std::env::var_os("ALEPH_TEST_A2A_PROVIDER")
        .expect("set ALEPH_TEST_A2A_PROVIDER to the Cargo-built companion executable");
    let root = tempfile::tempdir().unwrap();
    let release = env!("ALEPH_VERSION");
    let server = root.path().join("aleph-server");
    fs::write(&server, "test server installation").unwrap();
    let directory = root.path().join("aleph-providers/a2a").join(release);
    fs::create_dir_all(&directory).unwrap();
    let executable = directory.join("aleph-a2a-provider");
    fs::copy(provider, &executable).unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
    let digest = hex::encode(Sha256::digest(fs::read(executable).unwrap()));
    let manifest = json!({
        "revision": release,
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "protocol": A2A_PROVIDER_PROTOCOL,
        "sha256": digest,
    });
    fs::write(directory.join("manifest.json"), manifest.to_string()).unwrap();
    (root, server)
}

#[tokio::test]
#[ignore = "requires the separately built, real aleph-a2a-provider executable"]
async fn real_provider_cold_start_cancel_stop_and_restart() {
    let (_installation, server) = install_test_provider();
    let runtime = A2AProviderRuntime::new(server);
    let (seen_tx, mut seen_rx) = unbounded_channel();
    let router = Router::new().route(
        "/",
        post(move |Json(request): Json<Value>| {
            let seen = seen_tx.clone();
            async move {
                let method = request["method"].as_str().unwrap().to_owned();
                seen.send(method.clone()).unwrap();
                let message_id = request["params"]["message"]["messageId"].as_str();
                if message_id == Some("no-reply") {
                    return std::future::pending::<Json<Value>>().await;
                }
                let mut task = A2ATask::new("remote-task", "test-context");
                task.status.state = match (method.as_str(), message_id) {
                    ("tasks/cancel", _) => {
                        assert_eq!(request["params"]["id"], "remote-task");
                        TaskState::Canceled
                    }
                    (_, Some("input-required")) => TaskState::InputRequired,
                    (_, Some("auth-required")) => TaskState::AuthRequired,
                    (_, Some("quick")) => TaskState::Completed,
                    _ => TaskState::Working,
                };
                Json(json!({"jsonrpc": "2.0", "id": request["id"], "result": task}))
            }
        }),
    );
    let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
    let endpoint = format!("http://{}/", listener.local_addr().unwrap());
    let peer = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let request = |message_id| OutboundRequest::Delegate {
        context: TransportContext {
            peer_id: "test-peer".into(),
            policy: TransportPolicy {
                // The real peer is a test-only listener on the loopback interface.
                enabled: false,
                ..TransportPolicy::default()
            },
            ..TransportContext::default()
        },
        base_url: endpoint.clone(),
        profile: EndpointProfile {
            url: endpoint.clone(),
            protocol: ProviderProtocol::Legacy,
            streaming: false,
        },
        task_id: "local-task".into(),
        message: json!({"role":"user", "messageId":message_id, "parts":[{"type":"text", "text":"hello"}]}),
        pinned_rpc_url: Some(endpoint.clone()),
    };
    assert!(matches!(runtime.status().await, ProviderStatus::Dormant));
    assert!(runtime.current().await.is_none());
    runtime.stop().await;
    assert!(seen_rx.try_recv().is_err());

    let (first, same) = tokio::join!(runtime.ensure_ready(), runtime.ensure_ready());
    let first = first.unwrap();
    assert_eq!(first.0.generation, same.unwrap().0.generation);
    let mut call = first.try_submit(request("can-cancel")).unwrap();
    let first_method = timeout(Duration::from_secs(3), async {
        tokio::select! {
            method = seen_rx.recv() => method.unwrap(),
            outcome = &mut call.terminal => panic!("provider completed before contacting the peer: {outcome:?}"),
        }
    })
    .await
    .expect("provider did not contact the peer");
    assert_eq!(first_method, "message/send");
    call.cancel();
    let completed: A2ATask = serde_json::from_value(
        timeout(Duration::from_secs(3), call.outcome())
            .await
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(completed.status.state, TaskState::Canceled);
    assert_eq!(seen_rx.try_recv().unwrap(), "tasks/cancel");

    for (message_id, expected) in [
        ("input-required", TaskState::InputRequired),
        ("auth-required", TaskState::AuthRequired),
    ] {
        let call = first.try_submit(request(message_id)).unwrap();
        let task: A2ATask = serde_json::from_value(
            timeout(Duration::from_secs(3), call.outcome())
                .await
                .unwrap()
                .unwrap(),
        )
        .unwrap();
        assert_eq!(task.status.state, expected);
        assert_eq!(seen_rx.try_recv().unwrap(), "message/send");
    }

    let mut pending = std::collections::VecDeque::new();
    for _ in 0..MAX_PENDING {
        pending.push_back(first.try_submit(request("quick")).unwrap());
    }
    for _ in 0..MAX_PENDING {
        let outcome = pending.pop_front().unwrap().outcome();
        timeout(Duration::from_secs(3), outcome)
            .await
            .unwrap()
            .unwrap();
        pending.push_back(first.try_submit(request("quick")).unwrap());
    }
    for call in pending {
        timeout(Duration::from_secs(3), call.outcome())
            .await
            .unwrap()
            .unwrap();
    }
    for _ in 0..2 * MAX_PENDING {
        assert_eq!(seen_rx.try_recv().unwrap(), "message/send");
    }

    let call = first.try_submit(request("no-reply")).unwrap();
    assert_eq!(
        timeout(Duration::from_secs(3), seen_rx.recv())
            .await
            .unwrap()
            .unwrap(),
        "message/send"
    );
    call.cancel();
    let error = timeout(Duration::from_secs(3), call.outcome())
        .await
        .unwrap()
        .unwrap_err();
    assert_eq!(error.delivery, ProviderDeliveryStatus::Unknown);
    runtime.stop().await;
    assert!(matches!(runtime.status().await, ProviderStatus::Dormant));
    assert!(seen_rx.try_recv().is_err());
    assert_eq!(
        first.try_submit(request("stale")).err().unwrap().delivery,
        ProviderDeliveryStatus::NotSent
    );
    let next = runtime.ensure_ready().await.unwrap();
    assert!(next.0.generation > first.0.generation);
    runtime.close().await;
    assert!(matches!(runtime.status().await, ProviderStatus::Closed));
    assert!(runtime.ensure_ready().await.is_err());
    peer.abort();
}
