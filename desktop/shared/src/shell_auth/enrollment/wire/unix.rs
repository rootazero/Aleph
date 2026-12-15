use super::IdentityError;
use crate::shell_auth::identity::LocalEndpoint;
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::time::Duration;

pub use std::os::unix::net::UnixStream as EnrollmentEndpoint;

pub(super) fn identity_endpoint(
    stream: &EnrollmentEndpoint,
) -> Result<LocalEndpoint<'_>, IdentityError> {
    stream
        .set_nonblocking(false)
        .map_err(|_| IdentityError::EndpointUnverified)?;
    Ok(stream)
}

pub(super) fn shutdown(stream: &EnrollmentEndpoint) {
    let _ = stream.shutdown(Shutdown::Both);
}

#[cfg(any(test, target_os = "macos"))]
pub(super) fn watch_signing(
    stream: &EnrollmentEndpoint,
    surface: std::sync::Arc<crate::platform::EnrollmentSurface>,
) -> Result<std::sync::mpsc::Sender<()>, IdentityError> {
    let mut peer = stream
        .try_clone()
        .map_err(|_| IdentityError::EndpointUnverified)?;
    let (owner, done) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("shell-signing".into())
        .spawn(move || {
            // Never compete with the protocol reader. Late bytes cannot complete a cancelled exchange.
            let _ = done.recv();
            let _ = peer.set_read_timeout(None);
            let mut discard = [0; 256];
            loop {
                match peer.read(&mut discard) {
                    Ok(0) => break,
                    Ok(_) => (),
                    Err(e)
                        if matches!(
                            e.kind(),
                            io::ErrorKind::Interrupted
                                | io::ErrorKind::WouldBlock
                                | io::ErrorKind::TimedOut
                        ) =>
                    {
                        ()
                    }
                    Err(_) => break,
                }
            }
            drop(surface);
        })
        .map_err(|_| IdentityError::EndpointUnverified)?;
    Ok(owner)
}

pub(super) fn read(
    mut stream: &EnrollmentEndpoint,
    output: &mut [u8],
    check: impl Fn() -> Result<Duration, IdentityError>,
) -> Result<usize, IdentityError> {
    bounded(check, |timeout| {
        stream.set_read_timeout(Some(timeout))?;
        stream.read(output)
    })
}

pub(super) fn write(
    mut stream: &EnrollmentEndpoint,
    input: &[u8],
    check: impl Fn() -> Result<Duration, IdentityError>,
) -> Result<usize, IdentityError> {
    bounded(check, |timeout| {
        stream.set_write_timeout(Some(timeout))?;
        stream.write(input)
    })
}

fn bounded(
    check: impl Fn() -> Result<Duration, IdentityError>,
    mut io: impl FnMut(Duration) -> io::Result<usize>,
) -> Result<usize, IdentityError> {
    loop {
        match io(check()?) {
            Ok(count) => return Ok(count),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::WouldBlock
                        | io::ErrorKind::TimedOut
                ) => {}
            Err(_) => return Err(IdentityError::EndpointUnverified),
        }
    }
}
