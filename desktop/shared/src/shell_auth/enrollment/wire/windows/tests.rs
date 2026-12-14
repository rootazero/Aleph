use super::*;
use crate::shell_auth::enrollment::wire::Wire;
use std::process;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;
use tokio_util::sync::CancellationToken;
use windows::{
    core::HSTRING,
    Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE},
        Storage::FileSystem::{
            CreateFileW, FILE_FLAGS_AND_ATTRIBUTES, FILE_FLAG_FIRST_PIPE_INSTANCE,
            FILE_FLAG_OVERLAPPED, FILE_SHARE_MODE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, NAMED_PIPE_MODE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE,
            },
            Threading::{OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE},
        },
    },
};

fn connected_pair(
    access: FILE_FLAGS_AND_ATTRIBUTES,
    mode: NAMED_PIPE_MODE,
) -> (EnrollmentEndpoint, EnrollmentEndpoint) {
    static NEXT: AtomicUsize = AtomicUsize::new(0);
    let pid = process::id();
    let name = HSTRING::from(format!(
        r"\\.\pipe\aleph-enrollment-test-{pid}-{}",
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let server = unsafe {
        CreateNamedPipeW(
            &name,
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE | access,
            mode | PIPE_REJECT_REMOTE_CLIENTS,
            1,
            1024,
            1024,
            0,
            None,
        )
    };
    assert!(!server.is_invalid());
    let server = unsafe { OwnedHandle::from_raw_handle(server.0) };
    let client = unsafe {
        CreateFileW(
            &name,
            (GENERIC_READ | GENERIC_WRITE).0,
            FILE_SHARE_MODE(0),
            None,
            OPEN_EXISTING,
            access,
            None,
        )
    }
    .unwrap();
    let client = unsafe { OwnedHandle::from_raw_handle(client.0) };
    let mut request = OVERLAPPED::default();
    let connected = unsafe {
        ConnectNamedPipe(
            HANDLE(server.as_raw_handle()),
            (access == FILE_FLAG_OVERLAPPED).then_some(&raw mut request),
        )
    };
    assert_eq!(
        connected.unwrap_err().code(),
        HRESULT::from_win32(ERROR_PIPE_CONNECTED.0)
    );
    let endpoint = |pipe| {
        let process = unsafe {
            OpenProcess(
                PROCESS_QUERY_LIMITED_INFORMATION | PROCESS_SYNCHRONIZE,
                false,
                pid,
            )
        }
        .unwrap();
        EnrollmentEndpoint::from_connected_pipe(pipe, unsafe {
            OwnedHandle::from_raw_handle(process.0)
        })
    };
    (endpoint(server), endpoint(client))
}

#[test]
fn enrollment_windows_transfers_v2_frames_on_the_connected_pipe() {
    let (server, client) = connected_pair(FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE);
    assert!(matches!(
        identity_endpoint(&server),
        Ok(LocalEndpoint::Server { .. })
    ));
    assert!(matches!(
        identity_endpoint(&client),
        Ok(LocalEndpoint::Client { .. })
    ));
    let deadline = Instant::now() + Duration::from_secs(2);
    let wire = |stream| Wire {
        stream,
        retired: CancellationToken::new(),
        deadline,
    };
    let server = wire(server);
    let client = wire(client);
    let mut frame = [0; 5];
    client.send(b"v2!", &|| false).unwrap();
    let mut offset = 0;
    server
        .transfer(frame.len(), &|| false, || {
            let count = read(&server.stream, &mut frame[offset..], || {
                server.check(&|| false)
            })?;
            offset += count;
            Ok(count)
        })
        .unwrap();
    assert_eq!(frame, *b"\0\x03v2!");
    server.send(b"ok", &|| false).unwrap();
    let mut payload = [0; 2];
    assert_eq!(client.receive(&mut payload, &|| false), Ok(2));
    assert_eq!(&payload, b"ok");
}

#[test]
fn enrollment_windows_retires_an_incomplete_frame() {
    let (server, client) = connected_pair(FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE);
    let wire = Wire {
        stream: server,
        retired: CancellationToken::new(),
        deadline: Instant::now() + Duration::from_secs(2),
    };
    let retired = CancellationToken::new();
    assert_eq!(
        write(&client, &[0, 4, 1, 2], || wire.check(&|| false)),
        Ok(4)
    );
    std::thread::scope(|scope| {
        let received = scope.spawn(|| wire.receive(&mut [0; 4], &|| retired.is_cancelled()));
        std::thread::sleep(Duration::from_millis(20));
        retired.cancel();
        assert_eq!(received.join().unwrap(), Err(IdentityError::Retired));
    });
    assert!(Instant::now() < wire.deadline);
}

#[test]
fn enrollment_windows_refuses_incompatible_pipe_modes() {
    for (access, mode) in [
        (FILE_FLAGS_AND_ATTRIBUTES(0), PIPE_TYPE_BYTE),
        (FILE_FLAG_OVERLAPPED, PIPE_TYPE_MESSAGE),
        (FILE_FLAG_OVERLAPPED, PIPE_TYPE_BYTE | PIPE_NOWAIT),
    ] {
        let (server, _) = connected_pair(access, mode);
        assert!(matches!(
            identity_endpoint(&server),
            Err(IdentityError::EndpointUnverified)
        ));
    }
}
