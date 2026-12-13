use super::*;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::time::Duration;

#[test]
fn shell_channel_cancel_while_waiting_for_core_prevents_creation() {
    let control = Arc::new(ShellLifecycle::default());
    let (mut core, endpoint) = UnixStream::pair().unwrap();
    core.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    control.require_spawn_confirmation(endpoint);
    let worker = control.clone();
    let thread = std::thread::spawn(move || worker.spawn(|| Ok(())));
    let mut byte = [0];
    core.read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"R");
    assert!(
        control.spawn_fence.try_lock().is_ok(),
        "cancellation must not wait for Core"
    );
    control.request_cancel();
    core.write_all(b"G").unwrap();
    core.read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"D");
    assert!(thread.join().unwrap().is_err());
    assert!(!control.was_spawned());
}

#[test]
fn shell_channel_lost_core_after_grant_cannot_launch() {
    let control = Arc::new(ShellLifecycle::default());
    let (mut core, endpoint) = UnixStream::pair().unwrap();
    core.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
    control.require_spawn_confirmation(endpoint);
    let fence = control.spawn_fence.lock().unwrap();
    let worker = control.clone();
    let thread = std::thread::spawn(move || worker.spawn(|| Ok(())));
    let mut byte = [0];
    core.read_exact(&mut byte).unwrap();
    assert_eq!(byte, *b"R");
    core.write_all(b"G").unwrap();
    core.shutdown(std::net::Shutdown::Write).unwrap();
    drop(fence);
    assert!(thread.join().unwrap().is_err());
    assert!(!control.was_spawned());
}

#[test]
fn shell_channel_timeout_consumes_endpoint_and_never_replays() {
    let control = ShellLifecycle::default();
    let (_core, endpoint) = UnixStream::pair().unwrap();
    control.require_spawn_confirmation(endpoint);
    for _ in 0..2 {
        assert!(control
            .spawn(|| -> Result<(), SandboxError> { panic!("unconfirmed launch") })
            .is_err());
    }
    assert!(!control.was_spawned());
}
