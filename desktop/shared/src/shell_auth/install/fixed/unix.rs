use super::*;
use crate::shell_auth::identity::install_peer;
use std::os::unix::net::{UnixListener, UnixStream};
pub type Stream = UnixStream;
fn path(nonce: &str) -> PathBuf {
    PathBuf::from(format!("/tmp/aleph-install-{nonce}"))
}
fn configure(stream: Stream, deadline: Instant) -> Result<Stream, IdentityError> {
    let timeout = deadline
        .checked_duration_since(Instant::now())
        .ok_or(INVALID)?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|_| INVALID)?;
    stream
        .set_write_timeout(Some(timeout))
        .map_err(|_| INVALID)?;
    Ok(stream)
}
pub struct Listener(UnixListener, PathBuf);
impl Drop for Listener {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.1);
    }
}
impl Listener {
    pub fn open(nonce: &str) -> Result<Self, IdentityError> {
        let path = path(nonce);
        let listener = Self(UnixListener::bind(&path).map_err(|_| INVALID)?, path);
        listener.0.set_nonblocking(true).map_err(|_| INVALID)?;
        Ok(listener)
    }
    pub fn accept(
        self,
        release: &VerifiedRelease,
        pid: Option<u32>,
        deadline: Instant,
    ) -> Result<Stream, Authentication> {
        while Instant::now() < deadline {
            if let Ok((stream, _)) = self.0.accept() {
                install_peer(release, &stream, pid).map_err(|_| Authentication::Lost)?;
                return configure(stream, deadline).map_err(|_| Authentication::Lost);
            }
            #[cfg(target_os = "linux")]
            if let Some(pid) = pid {
                let mut status = 0;
                if unsafe { libc::waitpid(pid as i32, &mut status, libc::WNOHANG) } != 0 {
                    return Err(
                        if libc::WIFEXITED(status) && libc::WEXITSTATUS(status) == 126 {
                            Authentication::Refused
                        } else {
                            Authentication::Lost
                        },
                    );
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        Err(Authentication::Lost)
    }
}
pub fn connect(
    release: &VerifiedRelease,
    nonce: &str,
    deadline: Instant,
) -> Result<Stream, IdentityError> {
    if unsafe { libc::geteuid() } != 0 {
        return Err(INVALID);
    }
    let stream = UnixStream::connect(path(nonce)).map_err(|_| INVALID)?;
    install_peer(release, &stream, None)?;
    configure(stream, deadline)
}
