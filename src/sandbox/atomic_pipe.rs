//! A supervised process has exactly one input writer. No queue or async retry.
use super::shell_lifecycle::ShellEffectDenied as Denied;
use std::fs::File;
use std::io::{self, Write};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileTypeExt;

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Delivery {
    Written(usize),
    Closed,
    AlreadyClosed,
    Ambiguous,
}

pub(super) struct AtomicPipe {
    writer: Option<File>,
    atomic_limit: usize,
}

impl AtomicPipe {
    /// The driver must supply its sole writer for a pipe whose only reader is
    /// the supervised consumer. Duplicated writer/read handles are not allowed.
    pub(super) fn new(writer: File) -> io::Result<Self> {
        let fd = writer.as_raw_fd();
        // SAFETY: the owned descriptor stays open throughout these queries.
        let flags = unsafe { libc::fcntl(fd, libc::F_GETFL) };
        let native_limit = unsafe { libc::fpathconf(fd, libc::_PC_PIPE_BUF) };
        if flags < 0
            || flags & libc::O_ACCMODE != libc::O_WRONLY
            || flags & libc::O_NONBLOCK == 0
            || native_limit <= 0
            || !writer.metadata()?.file_type().is_fifo()
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "expected a nonblocking pipe writer",
            ));
        }
        Ok(Self {
            writer: Some(writer),
            atomic_limit: native_limit as usize,
        })
    }
    #[cfg(target_os = "linux")]
    pub(super) fn is_closed(&self) -> bool {
        self.writer.is_none()
    }

    pub(super) fn apply(&mut self, frame: Option<&[u8]>) -> Result<Delivery, Denied> {
        let Some(frame) = frame else {
            return Ok(if self.writer.take().is_some() {
                Delivery::Closed
            } else {
                Delivery::AlreadyClosed
            });
        };
        if frame.is_empty() || frame.len() > self.atomic_limit {
            return Err(Denied::TooLarge);
        }
        let writer = self.writer.as_mut().ok_or(Denied::NotWritable)?;
        match writer.write(frame) {
            Ok(n) if n == frame.len() => Ok(Delivery::Written(n)),
            Err(error) if error.kind() == io::ErrorKind::WouldBlock => Err(Denied::Backpressure),
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Err(Denied::ReaderGone),
            _ => {
                // Do not add an uncertain frame to the authorized prefix or
                // keep serving a stream that may now contain a partial record.
                self.writer.take();
                Ok(Delivery::Ambiguous)
            }
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use std::io::Read;
    use std::os::fd::OwnedFd;
    pub(crate) async fn assert_revocation_blocks_pipe(
        origin: &crate::gateway::server::connection::dispatch::PairedShellOrigin,
        revoke: impl std::future::Future<Output = ()>,
    ) {
        let (mut reader, writer) = io::pipe().unwrap();
        let file = File::from(OwnedFd::from(writer));
        for fd in [reader.as_raw_fd(), file.as_raw_fd()] {
            // SAFETY: both pipe ends remain owned throughout this call.
            assert_eq!(
                unsafe { libc::fcntl(fd, libc::F_SETFL, libc::O_NONBLOCK) },
                0
            );
        }
        let mut pipe = AtomicPipe::new(file).unwrap();
        let mut buf = [0; 64];
        let mut attempt = |bytes| {
            let _account = origin.try_effect_guard()?;
            pipe.apply(bytes)
        };
        assert_eq!(
            attempt(Some(b"line\n".as_slice())),
            Ok(Delivery::Written(5))
        );
        assert_eq!(reader.read(&mut buf).unwrap(), 5);
        revoke.await;
        for bytes in [Some(b"line\n".as_slice()), None] {
            assert_eq!(attempt(bytes), Err(Denied::Stale));
            assert_eq!(
                reader.read(&mut buf).unwrap_err().kind(),
                io::ErrorKind::WouldBlock
            );
        }
        // Only explicit fixture cleanup can produce EOF after revocation.
        assert_eq!(pipe.apply(None), Ok(Delivery::Closed));
        assert_eq!(reader.read(&mut buf).unwrap(), 0);
        assert_eq!(pipe.apply(None), Ok(Delivery::AlreadyClosed));
        assert_eq!(pipe.apply(Some(b"line\n")), Err(Denied::NotWritable));
    }
}
