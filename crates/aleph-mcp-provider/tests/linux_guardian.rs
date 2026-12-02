#![cfg(target_os = "linux")]

use std::{
    fs,
    os::{
        fd::{AsRawFd, FromRawFd, OwnedFd},
        unix::fs::PermissionsExt,
    },
    process::Stdio,
    time::Duration,
};

use aleph_mcp_provider_ipc::{
    ConnectionKey, ConnectionSpec, ConnectionTransport, CoreFrame, Diagnosis, Hello, ProviderFrame,
    Request, Response, WireFailure, decode_frame_body, encode_frame_body, frame_len,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    time::{sleep, timeout},
};

const DEADLINE: Duration = Duration::from_secs(10);
const OBSERVER_FD: &str = "ALEPH_MCP_GUARDIAN_FD";
const OWNER_TOKEN: &str = "ALEPH_MCP_PROVIDER_OWNER_TOKEN";
const GUARDIAN_ROLE: &str = "ALEPH_MCP_PROVIDER_GUARDIAN";

async fn send(provider: &mut Child, id: u64, request: Request) {
    let input = provider.stdin.as_mut().unwrap();
    let body = encode_frame_body(&CoreFrame::Request { id, request }).unwrap();
    timeout(DEADLINE, async {
        input.write_u32_le(body.len() as u32).await.unwrap();
        input.write_all(&body).await.unwrap();
    })
    .await
    .unwrap();
}

async fn next_response(provider: &mut Child) -> (u64, Result<Response, WireFailure>) {
    let output = provider.stdout.as_mut().unwrap();
    timeout(DEADLINE, async {
        loop {
            let mut prefix = [0; 4];
            output.read_exact(&mut prefix).await.unwrap();
            let mut body = vec![0; frame_len(prefix).unwrap()];
            output.read_exact(&mut body).await.unwrap();
            let frame: ProviderFrame = decode_frame_body(&body).unwrap();
            if let ProviderFrame::Response { id, .. } = frame {
                return (id, frame.into_response(id).unwrap());
            }
        }
    })
    .await
    .unwrap()
}

async fn request(provider: &mut Child, id: u64, request: Request) -> Result<Response, WireFailure> {
    send(provider, id, request).await;
    let (received, result) = next_response(provider).await;
    assert_eq!(received, id);
    result
}

fn process_env(pid: u32) -> Vec<u8> {
    fs::read(format!("/proc/{pid}/environ")).unwrap()
}

async fn launch_provider(configure: impl FnOnce(&mut Command)) -> (Child, tokio::fs::File) {
    let mut fds = [-1; 2];
    assert_eq!(unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) }, 0);
    let read_end = unsafe { OwnedFd::from_raw_fd(fds[0]) };
    let write_end = unsafe { OwnedFd::from_raw_fd(fds[1]) };
    let raw_write = write_end.as_raw_fd();
    let mut command = Command::new(env!("CARGO_BIN_EXE_aleph-mcp-provider"));
    command
        .process_group(0)
        .env(OBSERVER_FD, raw_write.to_string())
        .env(OWNER_TOKEN, "fixture-owner")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true);
    unsafe {
        command.pre_exec(move || {
            if libc::fcntl(write_end.as_raw_fd(), libc::F_SETFD, 0) == -1 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    configure(&mut command);
    let mut provider = command.spawn().unwrap();
    drop(command);
    let hello = Hello::new(7);
    assert!(matches!(
        request(&mut provider, 1, Request::Hello { hello })
            .await
            .unwrap(),
        Response::Hello { .. }
    ));
    (
        provider,
        tokio::fs::File::from_std(fs::File::from(read_end)),
    )
}

fn fixture_spec(mode: &str, marker: &std::path::Path, runtime: Option<&str>) -> ConnectionSpec {
    ConnectionSpec {
        key: ConnectionKey {
            provider_generation: 7,
            connection_generation: 1,
            scope_token: "fixture-scope".into(),
            owner_token: "fixture-binding-owner".into(),
            server_id: "fixture".into(),
        },
        transport: ConnectionTransport::Stdio {
            command: "python3".into(),
            args: vec![
                concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/server.py").into(),
                "stdio".into(),
                mode.into(),
                marker.to_str().unwrap().into(),
            ],
            env: Default::default(),
            cwd: None,
            requires_runtime: runtime.map(str::to_owned),
        },
        timeout_seconds: Some(3),
        sampling_enabled: false,
    }
}

#[tokio::test]
async fn guardian_survives_provider_group_kill_and_receipts_adopted_descendant_cleanup() {
    let (mut provider, mut observer) = launch_provider(|_| {}).await;
    let provider_pid = provider.id().unwrap();
    let paths = tempfile::tempdir().unwrap();
    let marker = paths.path().join("pids");
    let spec = fixture_spec("orphan-tree", &marker, None);
    assert!(matches!(
        request(&mut provider, 2, Request::Connect { spec })
            .await
            .unwrap(),
        Response::Connect { .. }
    ));
    let [leader, orphan]: [u32; 2] = fs::read_to_string(marker)
        .unwrap()
        .split_whitespace()
        .map(|pid| pid.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let mut prior = [0; 10];
    timeout(DEADLINE, observer.read_exact(&mut prior))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(prior[0], 0);
    assert_eq!(
        u32::from_le_bytes(prior[1..5].try_into().unwrap()),
        provider_pid
    );
    assert_eq!(prior[5], 1);
    let guardian = u32::from_le_bytes(prior[6..10].try_into().unwrap());
    assert_eq!(unsafe { libc::getpgid(guardian as i32) }, guardian as i32);
    assert_eq!(unsafe { libc::getpgid(leader as i32) }, provider_pid as i32);
    assert_eq!(unsafe { libc::getpgid(orphan as i32) }, orphan as i32);
    let guardian_env = process_env(guardian);
    assert!(
        guardian_env
            .split(|byte| *byte == 0)
            .any(|var| var == b"ALEPH_MCP_PROVIDER_OWNER_TOKEN=fixture-owner")
    );
    assert!(
        guardian_env
            .split(|byte| *byte == 0)
            .any(|var| var == b"ALEPH_MCP_PROVIDER_GUARDIAN=1")
    );
    let leader_env = process_env(leader);
    assert!(leader_env.split(|byte| *byte == 0).all(|var| {
        [OBSERVER_FD, OWNER_TOKEN, GUARDIAN_ROLE]
            .iter()
            .all(|name| !var.starts_with(name.as_bytes()))
    }));
    assert_eq!(
        unsafe { libc::kill(-(provider_pid as i32), libc::SIGKILL) },
        0
    );
    assert!(
        !timeout(DEADLINE, provider.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    let mut remaining = Vec::new();
    timeout(DEADLINE, observer.read_to_end(&mut remaining))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(remaining.len(), 5);
    assert_eq!(remaining[0], 2);
    assert_eq!(
        u32::from_le_bytes(remaining[1..].try_into().unwrap()),
        guardian
    );
    assert!(!std::path::Path::new(&format!("/proc/{leader}")).exists());
    assert!(!std::path::Path::new(&format!("/proc/{orphan}")).exists());
}

async fn launch_with_runtime_probe(
    paths: &std::path::Path,
    mode: &str,
) -> (Child, tokio::fs::File, std::path::PathBuf) {
    let runtime = paths.join("node");
    fs::write(&runtime, include_bytes!("fixtures/runtime_probe.py")).unwrap();
    fs::set_permissions(runtime, fs::Permissions::from_mode(0o700)).unwrap();
    let marker = paths.join("runtime-pids");
    let path = std::env::join_paths(
        std::iter::once(paths.to_owned())
            .chain(std::env::split_paths(&std::env::var_os("PATH").unwrap())),
    )
    .unwrap();
    let (provider, observer) = launch_provider(|command| {
        command
            .env("PATH", path)
            .env("ALEPH_FIXTURE_RUNTIME_MARKER", &marker)
            .env("ALEPH_FIXTURE_RUNTIME_MODE", mode);
    })
    .await;
    (provider, observer, marker)
}

async fn probe_pids(marker: &std::path::Path) -> (u32, u32) {
    timeout(DEADLINE, async {
        loop {
            if let Ok(pids) = fs::read_to_string(marker) {
                let (leader, orphan) = pids.split_once(' ').unwrap();
                return (leader.parse().unwrap(), orphan.parse().unwrap());
            }
            sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .unwrap()
}

async fn assert_probe_cleanup(
    mut observer: tokio::fs::File,
    provider_pid: u32,
    pids: (u32, u32),
    server_started: bool,
) {
    let mut records = Vec::new();
    timeout(DEADLINE, observer.read_to_end(&mut records))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(records.len(), if server_started { 25 } else { 15 });
    let records: Vec<_> = records
        .chunks_exact(5)
        .map(|record| {
            (
                record[0],
                u32::from_le_bytes(record[1..].try_into().unwrap()),
            )
        })
        .collect();
    assert_eq!(records[0], (0, provider_pid));
    assert_eq!(records[1].0, 1);
    assert_eq!(records[2], (2, records[1].1));
    if server_started {
        assert_eq!(records[3].0, 1);
        assert_eq!(records[4], (2, records[3].1));
    }
    assert!(!std::path::Path::new(&format!("/proc/{}", pids.0)).exists());
    assert!(!std::path::Path::new(&format!("/proc/{}", pids.1)).exists());
}

#[tokio::test]
async fn runtime_probe_checks_exit_status_and_cleans_detached_children_before_server_launch() {
    for (mode, success) in [("success", true), ("failure", false)] {
        let paths = tempfile::tempdir().unwrap();
        let (mut provider, observer, marker) = launch_with_runtime_probe(paths.path(), mode).await;
        let pid = provider.id().unwrap();
        let server_marker = paths.path().join("server-pids");
        let spec = fixture_spec("normal", &server_marker, Some("node"));
        let result = request(&mut provider, 2, Request::Connect { spec }).await;
        if success {
            assert!(matches!(result.unwrap(), Response::Connect { .. }));
        } else {
            assert_eq!(
                result.unwrap_err(),
                WireFailure::NotDispatched {
                    diagnosis: Diagnosis::ConnectionUnavailable
                }
            );
        }
        assert_eq!(server_marker.exists(), success);
        let pids = probe_pids(&marker).await;
        assert!(!std::path::Path::new(&format!("/proc/{}", pids.1)).exists());
        request(&mut provider, 3, Request::Shutdown).await.unwrap();
        assert!(
            timeout(DEADLINE, provider.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
        assert_probe_cleanup(observer, pid, pids, success).await;
    }
}

#[tokio::test]
async fn runtime_probe_cancellation_reaps_before_connect_reply() {
    let paths = tempfile::tempdir().unwrap();
    let (mut provider, observer, marker) = launch_with_runtime_probe(paths.path(), "wait").await;
    let pid = provider.id().unwrap();
    let server_marker = paths.path().join("server-pids");
    let spec = fixture_spec("normal", &server_marker, Some("node"));
    send(&mut provider, 2, Request::Connect { spec }).await;
    let pids = probe_pids(&marker).await;
    send(&mut provider, 3, Request::Cancel { request_id: 2 }).await;
    let mut replies = [
        next_response(&mut provider).await,
        next_response(&mut provider).await,
    ];
    replies.sort_by_key(|(id, _)| *id);
    let [(2, connect), (3, cancel)] = replies else {
        panic!("unexpected response IDs")
    };
    assert_eq!(
        connect.unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::Cancelled
        }
    );
    assert!(matches!(cancel.unwrap(), Response::Cancel { .. }));
    assert!(!std::path::Path::new(&format!("/proc/{}", pids.1)).exists());
    assert!(!server_marker.exists());
    request(&mut provider, 4, Request::Shutdown).await.unwrap();
    assert!(
        timeout(DEADLINE, provider.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert_probe_cleanup(observer, pid, pids, false).await;
}

#[tokio::test]
async fn runtime_probe_guardian_receipts_detached_cleanup_after_provider_group_kill() {
    let paths = tempfile::tempdir().unwrap();
    let (mut provider, observer, marker) = launch_with_runtime_probe(paths.path(), "wait").await;
    let pid = provider.id().unwrap();
    let server_marker = paths.path().join("server-pids");
    let spec = fixture_spec("normal", &server_marker, Some("node"));
    send(&mut provider, 2, Request::Connect { spec }).await;
    let pids = probe_pids(&marker).await;
    assert_eq!(unsafe { libc::getpgid(pids.0 as i32) }, pid as i32);
    assert_eq!(unsafe { libc::getpgid(pids.1 as i32) }, pids.1 as i32);
    assert_eq!(unsafe { libc::kill(-(pid as i32), libc::SIGKILL) }, 0);
    assert!(
        !timeout(DEADLINE, provider.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert!(!server_marker.exists());
    assert_probe_cleanup(observer, pid, pids, false).await;
}

#[tokio::test]
async fn runtime_probe_timeout_reaps_before_connect_reply() {
    let paths = tempfile::tempdir().unwrap();
    let (mut provider, observer, marker) = launch_with_runtime_probe(paths.path(), "wait").await;
    let pid = provider.id().unwrap();
    let server_marker = paths.path().join("server-pids");
    let mut spec = fixture_spec("normal", &server_marker, Some("node"));
    spec.timeout_seconds = Some(1);
    send(&mut provider, 2, Request::Connect { spec }).await;
    let pids = probe_pids(&marker).await;
    let (id, result) = next_response(&mut provider).await;
    assert_eq!(id, 2);
    assert_eq!(
        result.unwrap_err(),
        WireFailure::NotDispatched {
            diagnosis: Diagnosis::ConnectionUnavailable
        }
    );
    assert!(!std::path::Path::new(&format!("/proc/{}", pids.1)).exists());
    assert!(!server_marker.exists());
    request(&mut provider, 3, Request::Shutdown).await.unwrap();
    assert!(
        timeout(DEADLINE, provider.wait())
            .await
            .unwrap()
            .unwrap()
            .success()
    );
    assert_probe_cleanup(observer, pid, pids, false).await;
}
