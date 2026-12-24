//! Unix descriptor handoff. Each packet carries one owned FD.

use crate::ExecutionId;
use std::fs::File;
use std::io;
use std::mem::{size_of, size_of_val};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, OwnedFd};

pub use crate::git_workspace::WorkspaceIdentity;

const PACKET_LEN: usize = 17;
const FD_CAPACITY: usize = 2;

#[derive(Debug, Clone, Copy)]
#[repr(u8)]
pub enum RecordKind {
    Workspace = 1,
    FixedStdin = 2,
    GitReader = 3,
    Spawn = 4,
}

/// Core only transfers the reader. An inherited writer could delay EOF after approval.
#[cfg(target_os = "linux")]
pub fn git_pipe() -> io::Result<(File, File)> {
    let (reader, writer) = io::pipe()?;
    // SAFETY: the newly created writer is live and still exclusively owned.
    if unsafe { libc::fcntl(writer.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((
        File::from(OwnedFd::from(reader)),
        File::from(OwnedFd::from(writer)),
    ))
}

/// Darwin lacks MSG_CMSG_CLOEXEC and pipe2. Open both ends with O_CLOEXEC
/// at creation and remove the private name before admitting any child.
#[cfg(target_os = "macos")]
pub fn git_pipe() -> io::Result<(File, File)> {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{FileTypeExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    let dir = tempfile::Builder::new()
        .permissions(std::fs::Permissions::from_mode(0o700))
        .tempdir()?;
    let path = dir.path().join("input");
    let name = std::ffi::CString::new(path.as_os_str().as_bytes())?;
    // SAFETY: name is a valid NUL-terminated path under our private directory.
    if unsafe { libc::mkfifo(name.as_ptr(), 0o600) } < 0 {
        return Err(io::Error::last_os_error());
    }
    let flags = libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let reader = File::options().read(true).custom_flags(flags).open(&path)?;
    let writer = File::options()
        .write(true)
        .custom_flags(flags)
        .open(&path)?;
    std::fs::remove_file(path)?;
    let r = reader.metadata()?;
    let w = writer.metadata()?;
    if !r.file_type().is_fifo() || (r.dev(), r.ino()) != (w.dev(), w.ino()) || w.nlink() != 0 {
        return Err(invalid("Git pipe identity changed"));
    }
    // SAFETY: the reader is live and has not yet been shared with Git.
    if unsafe { libc::fcntl(reader.as_raw_fd(), libc::F_SETFL, 0) } < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((reader, writer))
}

/// Shared upper bound for the live launch decision, including Core queueing.
pub const SPAWN_CONFIRMATION_TIMEOUT: std::time::Duration = std::time::Duration::from_millis(250);

/// Called once before taking the cancellation fence. The caller also checks
/// the same deadline and endpoint after acquiring the fence.
pub fn request_spawn(
    endpoint: &mut std::os::unix::net::UnixStream,
    limit: std::time::Duration,
) -> bool {
    use std::io::{Read, Write};
    let start = std::time::Instant::now();
    let mut response = [0];
    !limit.is_zero()
        && endpoint.set_read_timeout(Some(limit)).is_ok()
        && endpoint.set_write_timeout(Some(limit)).is_ok()
        && endpoint.write_all(b"R").is_ok()
        && endpoint.read_exact(&mut response).is_ok()
        && response == *b"G"
        && start.elapsed() < limit
}

pub struct DescriptorSocket(OwnedFd);

impl DescriptorSocket {
    pub fn pair() -> io::Result<(Self, Self)> {
        let mut sockets = [-1; 2];
        #[cfg(target_os = "linux")]
        let kind = libc::SOCK_SEQPACKET | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK;
        #[cfg(target_os = "macos")]
        let kind = libc::SOCK_DGRAM;
        // SAFETY: socketpair writes two descriptors to the supplied array on success.
        if unsafe { libc::socketpair(libc::AF_UNIX, kind, 0, sockets.as_mut_ptr()) } < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: both descriptors are now exclusively owned by the caller.
        let (parent, provider) = unsafe {
            (
                Self(OwnedFd::from_raw_fd(sockets[0])),
                Self(OwnedFd::from_raw_fd(sockets[1])),
            )
        };
        #[cfg(target_os = "macos")]
        for socket in [&parent, &provider] {
            set_close_on_exec(socket.as_fd(), true)?;
            // SAFETY: this newly opened socket is exclusively owned here.
            if unsafe { libc::fcntl(socket.0.as_raw_fd(), libc::F_SETFL, libc::O_NONBLOCK) } == -1 {
                return Err(io::Error::last_os_error());
            }
        }
        Ok((parent, provider))
    }

    /// # Safety
    /// `fd` must be the uniquely owned socket inherited from the parent.
    pub unsafe fn from_inherited(fd: i32) -> io::Result<Self> {
        // SAFETY: ownership is guaranteed by the caller.
        let socket = Self(unsafe { OwnedFd::from_raw_fd(fd) });
        set_close_on_exec(socket.as_fd(), true)?;
        Ok(socket)
    }

    pub fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }

    pub fn send(&self, kind: RecordKind, id: ExecutionId, file: &File) -> io::Result<()> {
        self.send_record(kind, id, &[file.as_raw_fd()])
    }

    fn send_record(&self, kind: RecordKind, id: ExecutionId, fds: &[i32]) -> io::Result<()> {
        let mut packet = packet(kind, id);
        let mut iov = libc::iovec {
            iov_base: packet.as_mut_ptr().cast(),
            iov_len: packet.len(),
        };
        let mut ancillary = [0usize; 16];
        // SAFETY: all pointers refer to buffers owned by this call.
        unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut iov;
            message.msg_iovlen = 1;
            if !fds.is_empty() {
                message.msg_control = ancillary.as_mut_ptr().cast();
                let space = libc::CMSG_SPACE(size_of_val(fds) as u32);
                assert!(space as usize <= size_of_val(&ancillary));
                message.msg_controllen = space as _;
                let header = libc::CMSG_FIRSTHDR(&message);
                (*header).cmsg_len = libc::CMSG_LEN(size_of_val(fds) as u32) as _;
                (*header).cmsg_level = libc::SOL_SOCKET;
                (*header).cmsg_type = libc::SCM_RIGHTS;
                std::ptr::copy_nonoverlapping(
                    fds.as_ptr(),
                    libc::CMSG_DATA(header).cast(),
                    fds.len(),
                );
            }
            match libc::sendmsg(self.0.as_raw_fd(), &message, libc::MSG_NOSIGNAL) {
                n if n == PACKET_LEN as isize => Ok(()),
                n if n < 0 => Err(io::Error::last_os_error()),
                _ => Err(invalid("short sandbox descriptor record")),
            }
        }
    }

    pub fn receive(&self, kind: RecordKind, id: ExecutionId) -> io::Result<File> {
        let mut bytes = [0u8; PACKET_LEN];
        let mut iov = libc::iovec {
            iov_base: bytes.as_mut_ptr().cast(),
            iov_len: bytes.len(),
        };
        let mut ancillary = [0usize; 16];
        let mut descriptors = Vec::with_capacity(FD_CAPACITY);
        // SAFETY: both msghdr buffers span the stated lengths and are aligned.
        let (length, flags) = unsafe {
            let mut message: libc::msghdr = std::mem::zeroed();
            message.msg_iov = &mut iov;
            message.msg_iovlen = 1;
            message.msg_control = ancillary.as_mut_ptr().cast();
            message.msg_controllen = libc::CMSG_SPACE((FD_CAPACITY * size_of::<i32>()) as u32) as _;
            #[cfg(target_os = "linux")]
            let flags = libc::MSG_CMSG_CLOEXEC;
            #[cfg(target_os = "macos")]
            let flags = 0;
            let length = libc::recvmsg(self.0.as_raw_fd(), &mut message, flags);
            if length < 0 {
                let error = io::Error::last_os_error();
                #[cfg(target_os = "macos")]
                if error.kind() == io::ErrorKind::ConnectionReset {
                    return Err(peer_disconnected());
                }
                return Err(error);
            }
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::SOL_SOCKET
                    && (*header).cmsg_type == libc::SCM_RIGHTS
                {
                    let count = ((*header).cmsg_len as usize - libc::CMSG_LEN(0) as usize)
                        / size_of::<i32>();
                    let data = libc::CMSG_DATA(header).cast::<i32>();
                    for index in 0..count {
                        // recvmsg transfers ownership even if the record is later rejected.
                        descriptors.push(OwnedFd::from_raw_fd(data.add(index).read()));
                    }
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
            (length, message.msg_flags)
        };
        // Darwin does not support setting close-on-exec in recvmsg.
        #[cfg(target_os = "macos")]
        for descriptor in &descriptors {
            set_close_on_exec(descriptor.as_fd(), true)?;
        }
        if length == 0 {
            return Err(peer_disconnected());
        }
        if length != PACKET_LEN as isize
            || flags & (libc::MSG_TRUNC | libc::MSG_CTRUNC) != 0
            || bytes != packet(kind, id)
            || descriptors.len() != 1
        {
            return Err(invalid("invalid sandbox descriptor record"));
        }
        Ok(File::from(
            descriptors.pop().expect("checked descriptor count"),
        ))
    }
}

pub fn set_close_on_exec(fd: BorrowedFd<'_>, close_on_exec: bool) -> io::Result<()> {
    let flags = if close_on_exec { libc::FD_CLOEXEC } else { 0 };
    // SAFETY: the borrowed descriptor is valid until fcntl returns.
    if unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, flags) } == -1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn packet(kind: RecordKind, id: ExecutionId) -> [u8; PACKET_LEN] {
    let mut packet = [0; PACKET_LEN];
    packet[0] = kind as u8;
    packet[1..9].copy_from_slice(&id.generation.to_be_bytes());
    packet[9..17].copy_from_slice(&id.sequence.to_be_bytes());
    packet
}

fn peer_disconnected() -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        "sandbox descriptor peer disconnected",
    )
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fixed_workspace_fd_matches_approved_inode() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("workspace");
        std::fs::create_dir(&path).unwrap();
        let directory = File::open(&path).unwrap();
        let identity = WorkspaceIdentity::from_file(&directory).unwrap();
        let id = ExecutionId {
            generation: 4,
            sequence: 1,
        };
        let (parent, provider) = DescriptorSocket::pair().unwrap();
        let check_cloexec = |fd: BorrowedFd<'_>| {
            // SAFETY: the descriptor stays borrowed through fcntl.
            assert_eq!(
                unsafe { libc::fcntl(fd.as_raw_fd(), libc::F_GETFD) },
                libc::FD_CLOEXEC
            );
        };
        check_cloexec(parent.as_fd());
        check_cloexec(provider.as_fd());
        parent.send(RecordKind::Workspace, id, &directory).unwrap();
        let received = provider.receive(RecordKind::Workspace, id).unwrap();
        check_cloexec(received.as_fd());
        identity.verify(&received, &path).unwrap();
        assert_eq!(
            provider
                .receive(RecordKind::Workspace, id)
                .unwrap_err()
                .kind(),
            io::ErrorKind::WouldBlock
        );
        std::fs::rename(&path, temp.path().join("original")).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(identity.verify(&received, &path).is_err());
        assert!(identity.verify(&File::open(&path).unwrap(), &path).is_err());
        for fds in [
            vec![],
            vec![directory.as_raw_fd(); 2],
            vec![directory.as_raw_fd(); 3],
        ] {
            parent.send_record(RecordKind::Workspace, id, &fds).unwrap();
            assert_eq!(
                provider
                    .receive(RecordKind::Workspace, id)
                    .unwrap_err()
                    .kind(),
                io::ErrorKind::InvalidData
            );
        }
        parent.send(RecordKind::Workspace, id, &directory).unwrap();
        assert!(provider
            .receive(
                RecordKind::Workspace,
                ExecutionId {
                    generation: 5,
                    ..id
                }
            )
            .is_err());
        drop(parent);
        assert_eq!(
            provider
                .receive(RecordKind::Workspace, id)
                .unwrap_err()
                .kind(),
            io::ErrorKind::UnexpectedEof
        );
    }
}
