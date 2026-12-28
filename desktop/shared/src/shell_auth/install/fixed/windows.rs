use super::*;
use crate::shell_auth::identity::install_peer;
use ::windows::{
    core::PCWSTR,
    Win32::{
        Foundation::{ERROR_PIPE_CONNECTED, HANDLE},
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
            SECURITY_SQOS_PRESENT,
        },
        System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, PeekNamedPipe, PIPE_NOWAIT,
            PIPE_REJECT_REMOTE_CLIENTS,
        },
    },
};
use std::os::windows::{
    fs::OpenOptionsExt,
    io::{AsRawHandle, FromRawHandle},
};
fn path(nonce: &str) -> String {
    format!(r"\\.\pipe\Aleph.Install.{nonce}")
}
pub struct Stream(fs::File, Instant);
impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while Instant::now() < self.1 {
            let mut n = 0;
            unsafe {
                PeekNamedPipe(
                    HANDLE(self.0.as_raw_handle()),
                    None,
                    0,
                    None,
                    Some(&mut n),
                    None,
                )
            }
            .map_err(std::io::Error::other)?;
            if n > 0 {
                return self.0.read(buf);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        Err(std::io::ErrorKind::TimedOut.into())
    }
}
impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
pub struct Listener(fs::File);
impl Listener {
    pub fn open(nonce: &str) -> Result<Self, IdentityError> {
        let name: Vec<_> = path(nonce).encode_utf16().chain([0]).collect();
        let pipe = unsafe {
            CreateNamedPipeW(
                PCWSTR(name.as_ptr()),
                PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
                PIPE_NOWAIT | PIPE_REJECT_REMOTE_CLIENTS,
                1,
                128,
                128,
                0,
                None,
            )
        };
        if pipe.is_invalid() {
            return Err(INVALID);
        }
        Ok(Self(unsafe { fs::File::from_raw_handle(pipe.0) }))
    }
    pub fn accept(
        self,
        release: &VerifiedRelease,
        pid: Option<u32>,
        deadline: Instant,
    ) -> Result<Stream, Authentication> {
        let handle = HANDLE(self.0.as_raw_handle());
        while Instant::now() < deadline {
            let connected = unsafe { ConnectNamedPipe(handle, None) };
            if connected.is_ok()
                || connected.is_err_and(|e| e.code() == ERROR_PIPE_CONNECTED.to_hresult())
            {
                if pid.is_none() || install_peer(release, handle, pid).is_err() {
                    return Err(Authentication::Lost);
                }
                return Ok(Stream(self.0, deadline));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(Authentication::Lost)
    }
}
pub fn connect(
    release: &VerifiedRelease,
    nonce: &str,
    deadline: Instant,
) -> Result<Stream, IdentityError> {
    let pipe = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags((SECURITY_IDENTIFICATION | SECURITY_SQOS_PRESENT).0)
        .open(path(nonce))
        .map_err(|_| INVALID)?;
    install_peer(release, HANDLE(pipe.as_raw_handle()), None)?;
    Ok(Stream(pipe, deadline))
}
