use super::*;
use crate::sandbox::community::tests::process::peer_binary;
use std::fs;
use tokio::io::{AsyncBufReadExt, BufReader};
use windows_sys::Win32::{
    Foundation::{
        CompareObjectHandles, DuplicateHandle, DUPLICATE_SAME_ACCESS, ERROR_INVALID_HANDLE,
        ERROR_INVALID_PARAMETER,
    },
    System::{
        JobObjects::IsProcessInJob,
        Threading::{GetCurrentProcess, OpenProcess, PROCESS_SYNCHRONIZE},
    },
};

pub(in crate::sandbox::community) fn assert_reaped(pid: u32) {
    let raw = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
    if raw.is_null() {
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(ERROR_INVALID_PARAMETER as i32)
        );
    } else {
        let process = unsafe { OwnedHandle::from_raw_handle(raw) };
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_OBJECT_0
        );
    }
}

#[tokio::test]
async fn community_process_requires_an_explicit_windows_handle_list() {
    let binary = peer_binary();
    let dir = tempfile::tempdir_in(binary.parent().unwrap()).unwrap();
    let entry = dir.path().join("test adapter.exe");
    fs::copy(binary, &entry).unwrap();
    fs::write(
        dir.path().join("control"),
        format!("wait\n{}", dir.path().display()),
    )
    .unwrap();
    fs::write(
        dir.path().join("adapter.json"),
        r#"{"entry":"program.exe"}"#,
    )
    .unwrap();
    let sentinel = File::open(dir.path().join("control")).unwrap();
    inherit(&sentinel).unwrap();
    let mut child = launch(&entry).unwrap();
    let process = child.process.as_raw_handle();
    let mut contained = 0;
    assert_ne!(
        unsafe { IsProcessInJob(process, child.job.as_raw_handle(), &mut contained) },
        0
    );
    assert_ne!(contained, 0);
    // The child may reuse the numeric slot. Check object identity if it did.
    let mut copy = null_mut();
    let sentinel = sentinel.as_raw_handle();
    if unsafe {
        DuplicateHandle(
            process,
            sentinel,
            GetCurrentProcess(),
            &mut copy,
            0,
            0,
            DUPLICATE_SAME_ACCESS,
        )
    } != 0
    {
        let copy = unsafe { OwnedHandle::from_raw_handle(copy) };
        assert_eq!(
            unsafe { CompareObjectHandles(copy.as_raw_handle(), sentinel) },
            0
        );
    } else {
        assert_eq!(
            io::Error::last_os_error().raw_os_error(),
            Some(ERROR_INVALID_HANDLE as i32)
        );
    }
    let hello = b"{\"type\":\"hello\",\"protocol\":\"aleph.sandbox.v1\",\"id\":\"demo\"}\n";
    assert_eq!(
        try_write(child.stdin.as_mut().unwrap(), hello).unwrap(),
        hello.len()
    );
    let mut output = BufReader::new(child.stdout.take().unwrap()).lines();
    // The peer checks its environment and working directory before replying.
    let ready = tokio::time::timeout(Duration::from_secs(5), output.next_line())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ready.as_deref(), Some(r#"{"type":"ready"}"#));
    let pid = child.id().unwrap();
    let process = child.process.try_clone().unwrap();
    // Close the last job handle while the peer is still waiting for execute.
    let _keep_open = child.stdin.take().unwrap();
    drop(child);
    assert_eq!(
        unsafe { WaitForSingleObject(process.as_raw_handle(), 2000) },
        WAIT_OBJECT_0
    );
    assert_reaped(pid);
}

#[tokio::test]
async fn refused_creation_leaves_an_empty_job() {
    let job = new_job().unwrap();
    let dir = tempfile::tempdir_in(peer_binary().parent().unwrap()).unwrap();
    let entry = dir.path().join("invalid.exe");
    fs::write(&entry, b"invalid").unwrap();
    assert!(spawn(&entry, &job).is_err());
    assert_eq!(active_processes(&job).unwrap(), 0);
    assert!(!dir.path().join("pid").exists());
}

#[test]
fn full_stdin_returns_would_block_without_queueing_the_first_byte() {
    use std::io::Read;
    let (mut input, mut reader) = stdin_pipe().unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    // Dropping the reader on timeout also releases a regressed blocking writer.
    let writer = std::thread::spawn(move || {
        let mut sent = 0;
        loop {
            match try_write(&mut input, &[1; 4096]) {
                Ok(n) => {
                    assert!(n > 0);
                    sent += n;
                    assert!(sent < 1024 * 1024);
                }
                Err(e) => {
                    assert_eq!(e.kind(), io::ErrorKind::WouldBlock);
                    break;
                }
            }
        }
        assert_eq!(
            try_write(&mut input, &[2]).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        tx.send((input, sent)).unwrap();
    });
    let (mut input, sent) = rx.recv_timeout(Duration::from_secs(2)).unwrap();
    writer.join().unwrap();
    let mut bytes = vec![0; sent];
    reader.read_exact(&mut bytes).unwrap();
    assert!(bytes.iter().all(|&b| b == 1));
    assert_eq!(try_write(&mut input, &[3]).unwrap(), 1);
    reader.read_exact(&mut bytes[..1]).unwrap();
    assert_eq!(bytes[0], 3);
}
