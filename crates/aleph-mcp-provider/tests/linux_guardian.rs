#![cfg(target_os = "linux")]

use std::{
    fs,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    process::Stdio,
    time::Duration,
};

use aleph_mcp_provider_ipc::{
    ConnectionKey, ConnectionSpec, ConnectionTransport, CoreFrame, Hello, ProviderFrame, Request,
    Response, decode_frame_body, encode_frame_body, frame_len,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    process::{Child, Command},
    time::timeout,
};

const DEADLINE: Duration = Duration::from_secs(10);
const OBSERVER_FD: &str = "ALEPH_MCP_GUARDIAN_FD";
const OWNER_TOKEN: &str = "ALEPH_MCP_PROVIDER_OWNER_TOKEN";
const GUARDIAN_ROLE: &str = "ALEPH_MCP_PROVIDER_GUARDIAN";

async fn request(provider: &mut Child, id: u64, request: Request) -> Response {
    timeout(DEADLINE, async {
        let input = provider.stdin.as_mut().unwrap();
        let body = encode_frame_body(&CoreFrame::Request { id, request }).unwrap();
        input.write_u32_le(body.len() as u32).await.unwrap();
        input.write_all(&body).await.unwrap();
        let output = provider.stdout.as_mut().unwrap();
        loop {
            let mut prefix = [0; 4];
            output.read_exact(&mut prefix).await.unwrap();
            let mut body = vec![0; frame_len(prefix).unwrap()];
            output.read_exact(&mut body).await.unwrap();
            let frame: ProviderFrame = decode_frame_body(&body).unwrap();
            if matches!(frame, ProviderFrame::Response { id: received, .. } if received == id) {
                return frame.into_response(id).unwrap().unwrap();
            }
        }
    })
    .await
    .unwrap()
}

fn process_env(pid: u32) -> Vec<u8> {
    fs::read(format!("/proc/{pid}/environ")).unwrap()
}

#[tokio::test]
async fn guardian_survives_provider_group_kill_and_receipts_adopted_descendant_cleanup() {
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
    let mut provider = command.spawn().unwrap();
    drop(command);
    let provider_pid = provider.id().unwrap();
    let hello = Hello::new(7);
    assert!(matches!(
        request(&mut provider, 1, Request::Hello { hello }).await,
        Response::Hello { .. }
    ));
    let paths = tempfile::tempdir().unwrap();
    let marker = paths.path().join("pids");
    let spec = ConnectionSpec {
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
                "orphan-tree".into(),
                marker.to_str().unwrap().into(),
            ],
            env: Default::default(),
            cwd: None,
            requires_runtime: None,
        },
        timeout_seconds: Some(3),
        sampling_enabled: false,
    };
    assert!(matches!(
        request(&mut provider, 2, Request::Connect { spec }).await,
        Response::Connect { .. }
    ));
    let [leader, orphan]: [u32; 2] = fs::read_to_string(marker)
        .unwrap()
        .split_whitespace()
        .map(|pid| pid.parse().unwrap())
        .collect::<Vec<_>>()
        .try_into()
        .unwrap();
    let mut observer = tokio::fs::File::from_std(fs::File::from(read_end));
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
