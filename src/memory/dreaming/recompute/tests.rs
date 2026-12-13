use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use aleph_graph_provider_ipc::{encode_frame, Response, PROTOCOL_VERSION, RESPONSE_LIMIT};
use sha2::{Digest, Sha256};

use super::*;

fn fixture() -> (tempfile::TempDir, PathBuf) {
    let root = tempfile::tempdir().unwrap();
    let server = root.path().join("aleph-server");
    fs::write(&server, "fixture anchor").unwrap();
    (root, server)
}

fn install_fixture(root: &Path, revision: &str, body: &str) -> PathBuf {
    let directory = root.join("aleph-providers/graph").join(revision);
    fs::create_dir_all(&directory).unwrap();
    let script = format!("#!/bin/sh\n{body}\n");
    let executable = directory.join("aleph-graph-provider");
    fs::write(&executable, &script).unwrap();
    fs::set_permissions(executable, fs::Permissions::from_mode(0o755)).unwrap();
    let metadata = serde_json::json!({
        "revision": revision,
        "platform": format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH),
        "protocol": PROTOCOL_VERSION,
        "sha256": hex::encode(Sha256::digest(script.as_bytes())),
    });
    fs::write(directory.join("manifest.json"), metadata.to_string()).unwrap();
    directory
}

fn handshake() -> String {
    let frame = encode_frame(Response::Handshake, RESPONSE_LIMIT).unwrap();
    let octal: String = frame.iter().map(|byte| format!("\\0{byte:03o}")).collect();
    format!("/bin/cat >/dev/null\nprintf '%b' '{octal}'")
}

fn enabled(revision: &str) -> GraphRecomputeConfig {
    GraphRecomputeConfig {
        enabled: true,
        provider_revision: revision.into(),
    }
}

async fn start(root: &Path, server: &Path) -> Arc<GraphRecomputeOwner> {
    install_fixture(root, "healthy", &handshake());
    let owner = GraphRecomputeOwner::new(GraphRecomputeConfig {
        enabled: false,
        ..Default::default()
    });
    owner
        .reconcile_at(&enabled("healthy"), Some(server.into()))
        .await
        .unwrap();
    owner
}

#[tokio::test]
async fn graph_provider_failed_preflight_preserves_incumbent() {
    let (root, server) = fixture();
    let owner = start(root.path(), &server).await;
    let before = owner.status();
    owner
        .reconcile_at(&enabled("healthy"), Some(server.clone()))
        .await
        .unwrap();
    assert_eq!(owner.status(), before);
    let candidate = install_fixture(root.path(), "invalid", "/bin/cat >/dev/null\nprintf x");
    assert!(candidate.exists());
    assert!(owner
        .reconcile_at(&enabled("invalid"), Some(server))
        .await
        .is_err());
    let after = owner.status();
    assert_eq!(after.desired_revision, "invalid");
    assert_eq!(after.effective_revision, before.effective_revision);
    assert_eq!(after.owner_generation, before.owner_generation);
    assert_eq!(after.failure_reason.as_deref(), Some("preflight_failed"));
    assert_eq!(after.state, ProviderLifecycleState::Idle);
}

#[tokio::test]
async fn graph_provider_rejects_invalid_response_and_recovers() {
    let (root, server) = fixture();
    let healthy = start(root.path(), &server).await;
    for (revision, script, deadline) in [
        (
            "invalid",
            "/bin/cat >/dev/null\nprintf '\\377\\377\\377\\377'".to_owned(),
            CONTROL_TIMEOUT,
        ),
        (
            "nonzero",
            format!("{}\nexit 23", handshake()),
            CONTROL_TIMEOUT,
        ),
        (
            "stalled",
            "exec /bin/sleep 60".into(),
            Duration::from_millis(100),
        ),
    ] {
        install_fixture(root.path(), revision, &script);
        let artifact = install::resolve(revision.into(), Some(server.clone()))
            .await
            .unwrap();
        let result = process::exchange(
            &artifact,
            &Request::Handshake,
            &CancellationToken::new(),
            deadline,
        )
        .await;
        match revision {
            "nonzero" => assert!(
                matches!(result, Err(ProviderError::Exit(status)) if status.code() == Some(23)),
                "{result:?}"
            ),
            "stalled" => assert!(matches!(result, Err(ProviderError::Timeout)), "{result:?}"),
            _ => assert!(matches!(result, Err(ProviderError::Io(_))), "{result:?}"),
        }
    }
    let (job, _) = healthy.admit("main".into()).unwrap();
    assert_eq!(job.identity.partition, "main");
    let result = process::exchange(
        &job.artifact,
        &Request::Handshake,
        &CancellationToken::new(),
        CONTROL_TIMEOUT,
    )
    .await;
    assert!(matches!(result, Ok(Response::Handshake)), "{result:?}");
}

#[tokio::test]
async fn graph_provider_retire_waits_for_child() {
    let (root, server) = fixture();
    let directory = install_fixture(root.path(), "sleeping", &format!(
        "/bin/cat > \"${{0%/*}}/request\"\nif /usr/bin/grep -q recompute \"${{0%/*}}/request\"; then\nprintf '%s' $$ > \"${{0%/*}}/pid\"\nexec /bin/sleep 60\nfi\n{}",
        handshake().lines().last().unwrap(),
    ));
    let owner = GraphRecomputeOwner::new(GraphRecomputeConfig {
        enabled: false,
        ..Default::default()
    });
    owner
        .reconcile_at(&enabled("sleeping"), Some(server))
        .await
        .unwrap();
    let (job, waiter) = owner.admit("main".into()).unwrap();
    let worker = tokio::spawn(async move {
        let request = Request::Recompute(RecomputeRequest {
            identity: job.identity.clone(),
            graph: Default::default(),
            documents: Vec::new(),
        });
        process::exchange(&job.artifact, &request, &job.job.cancel, JOB_TIMEOUT).await
    });
    let pid = tokio::time::timeout(CONTROL_TIMEOUT, async {
        loop {
            if let Ok(pid) = fs::read_to_string(directory.join("pid")) {
                if let Ok(pid) = pid.parse::<i32>() {
                    break pid;
                }
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        owner.admit("project".into()),
        Err(RecomputeSkip::Busy)
    ));
    drop(waiter);
    owner
        .reconcile(&GraphRecomputeConfig {
            enabled: false,
            ..enabled("sleeping")
        })
        .await
        .unwrap();
    assert!(matches!(
        worker.await.unwrap(),
        Err(ProviderError::Cancelled)
    ));
    assert!(!std::process::Command::new("/bin/kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success());
    assert!(matches!(
        owner.admit("project".into()),
        Err(RecomputeSkip::Disabled)
    ));
}
