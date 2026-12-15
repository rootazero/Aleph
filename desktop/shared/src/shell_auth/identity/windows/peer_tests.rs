use super::*;
use std::os::windows::io::{AsHandle, BorrowedHandle};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::windows::named_pipe::{ClientOptions, ServerOptions};
use tokio::process::Command;

const PARENT: &str = "ALEPH_PEER_TEST_PARENT";
const TEST: &str = "shell_auth::identity::windows::peer_tests::shell_policy_windows_live_peer";

impl AsHandle for Handle {
    fn as_handle(&self) -> BorrowedHandle<'_> {
        let Handle(HANDLE(raw)) = self;
        // SAFETY: Handle owns this process object for the entire borrow.
        unsafe { BorrowedHandle::borrow_raw(*raw) }
    }
}

fn verify(endpoint: LocalEndpoint<'_>, pid: u32) {
    let peer = Endpoint::new(endpoint).expect("connected local peer");
    assert_eq!(peer.peer_pid, pid);
    let pipe = HANDLE(peer.pipe.as_raw_handle());
    assert!(pipe_peer(pipe, !peer.server).is_err());
    let mut session = 0;
    unsafe { ProcessIdToSessionId(pid, &mut session) }.unwrap();
    if session == 0 {
        assert!(account(&peer.peer).is_err());
        assert!(pipe_session(pipe, peer.server).is_err());
    } else {
        let local = account(&open_process(std::process::id()).unwrap()).unwrap();
        assert!(local == account(&peer.peer).unwrap());
        assert_eq!(pipe_session(pipe, peer.server).unwrap(), local.session_id);
    }
}

#[tokio::test]
async fn shell_policy_windows_live_peer() {
    tokio::time::timeout(Duration::from_secs(15), exchange())
        .await
        .expect("private peer probe timed out");
}

async fn exchange() {
    let parent = std::env::var(PARENT)
        .ok()
        .map(|v| v.parse::<u32>().unwrap());
    let pid = parent.unwrap_or_else(std::process::id);
    let name = format!(r"\\.\pipe\aleph-shell-peer-test-{pid}");
    if parent.is_some() {
        let mut client = ClientOptions::new().open(name).unwrap();
        let server = open_process(pid).unwrap();
        let expected_peer = server.as_handle();
        verify(
            LocalEndpoint::Client {
                pipe: client.as_handle(),
                expected_peer,
            },
            pid,
        );
        client.write_u8(1).await.unwrap();
        assert_eq!(client.read_u8().await.unwrap(), 2);
        return;
    }
    let mut server = ServerOptions::new()
        .reject_remote_clients(true)
        .first_pipe_instance(true)
        .max_instances(1)
        .create(name)
        .unwrap();
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", TEST, "--nocapture"])
        .env(PARENT, pid.to_string())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let child_pid = child.id().unwrap();
    let process = open_process(child_pid).unwrap();
    let expected_peer = process.as_handle();
    server.connect().await.unwrap();
    assert_eq!(server.read_u8().await.unwrap(), 1);
    let pipe = server.as_handle().try_clone_to_owned().unwrap();
    let endpoint = LocalEndpoint::Server {
        pipe: pipe.as_handle(),
        expected_peer,
    };
    verify(endpoint, child_pid);
    let wrong = open_process(pid).unwrap();
    let wrong_peer = wrong.as_handle();
    assert!(Endpoint::new(LocalEndpoint::Server {
        pipe: pipe.as_handle(),
        expected_peer: wrong_peer
    })
    .is_err());
    server.write_u8(2).await.unwrap();
    assert!(child.wait().await.unwrap().success());
    assert!(Endpoint::new(endpoint).is_err());
}
