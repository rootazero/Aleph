use std::ffi::{CStr, CString};
use std::fs::File;
use std::mem::{size_of, MaybeUninit};
use std::os::fd::{AsRawFd, FromRawFd, RawFd};
use std::os::unix::{ffi::OsStrExt, fs::MetadataExt, net::UnixStream};
use std::path::{Component, Path};

use super::IdentityError;

pub(super) fn socket_option<T: Copy>(
    socket: &UnixStream,
    level: i32,
    name: i32,
) -> Result<T, IdentityError> {
    let mut value = MaybeUninit::<T>::uninit();
    let mut len = size_of::<T>() as libc::socklen_t;
    // Only fixed-width kernel ABI types are used by the platform callers.
    let status = unsafe {
        libc::getsockopt(
            socket.as_raw_fd(),
            level,
            name,
            value.as_mut_ptr().cast(),
            &mut len,
        )
    };
    if status != 0 || len as usize != size_of::<T>() {
        return Err(IdentityError::EndpointUnverified);
    }
    Ok(unsafe { value.assume_init() })
}

pub(in crate::shell_auth) fn check_socket(socket: &UnixStream) -> Result<(), IdentityError> {
    let invalid = IdentityError::EndpointUnverified;
    if socket_option::<i32>(socket, libc::SOL_SOCKET, libc::SO_TYPE)? != libc::SOCK_STREAM {
        return Err(invalid);
    }
    let closing = libc::POLLERR | libc::POLLHUP | libc::POLLNVAL;
    #[cfg(target_os = "linux")]
    let closing = closing | libc::POLLRDHUP;
    let mut fd = libc::pollfd {
        fd: socket.as_raw_fd(),
        events: libc::POLLIN | closing,
        revents: 0,
    };
    if unsafe { libc::poll(&mut fd, 1, 0) } < 0
        || fd.revents & (libc::POLLERR | libc::POLLNVAL) != 0
    {
        return Err(invalid);
    }
    if fd.revents & (libc::POLLIN | closing) != 0 && peer_eof(socket)? {
        return Err(IdentityError::PeerClosed);
    }
    if fd.revents & closing != 0 {
        return Err(invalid);
    }
    socket.peer_addr().map(|_| ()).map_err(|_| invalid)
}

// EOF can appear as readable before POLLHUP, including a half-closed peer.
fn peer_eof(socket: &UnixStream) -> Result<bool, IdentityError> {
    let mut byte = 0u8;
    let read = unsafe {
        libc::recv(
            socket.as_raw_fd(),
            std::ptr::addr_of_mut!(byte).cast(),
            1,
            libc::MSG_PEEK | libc::MSG_DONTWAIT,
        )
    };
    if read < 0 && std::io::Error::last_os_error().kind() != std::io::ErrorKind::WouldBlock {
        return Err(IdentityError::EndpointUnverified);
    }
    Ok(read == 0)
}

/// Walk every component without traversing symlinks or accepting writable ancestors.
pub(super) fn protected_image(path: &Path) -> Result<File, IdentityError> {
    let invalid = IdentityError::InstallUntrusted;
    let mut components = path.components().peekable();
    if components.next() != Some(Component::RootDir) {
        return Err(invalid);
    }
    let mut parent = open_at(libc::AT_FDCWD, c"/", true)?;
    check_protection(&parent, true)?;
    while let Some(Component::Normal(component)) = components.next() {
        let name = CString::new(component.as_bytes()).map_err(|_| invalid)?;
        let directory = components.peek().is_some();
        let file = open_at(parent.as_raw_fd(), &name, directory)?;
        check_protection(&file, directory)?;
        if !directory {
            return Ok(file);
        }
        parent = file;
    }
    Err(invalid)
}

fn open_at(dir: RawFd, name: &CStr, directory: bool) -> Result<File, IdentityError> {
    let flags = libc::O_RDONLY | libc::O_CLOEXEC | libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let flags = if directory {
        flags | libc::O_DIRECTORY
    } else {
        flags
    };
    let fd = unsafe { libc::openat(dir, name.as_ptr(), flags) };
    if fd < 0 {
        return Err(IdentityError::InstallUntrusted);
    }
    Ok(unsafe { File::from_raw_fd(fd) })
}

fn check_protection(file: &File, directory: bool) -> Result<(), IdentityError> {
    let invalid = IdentityError::InstallUntrusted;
    let info = file.metadata().map_err(|_| invalid)?;
    if info.uid() != 0
        || info.mode() & 0o022 != 0
        || (directory && !info.is_dir())
        || (!directory && !info.is_file())
    {
        return Err(invalid);
    }
    #[cfg(target_os = "macos")]
    super::macos::check_acl(file)?;
    Ok(())
}

pub(super) fn image_id(file: &File) -> Result<(u64, u64), IdentityError> {
    let info = file
        .metadata()
        .map_err(|_| IdentityError::ImageUnverified)?;
    Ok((info.dev(), info.ino()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "macos")]
    #[test]
    fn shell_auth_identity_protected_image_rejects_writable_install_and_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("image");
        std::fs::write(&image, b"unsigned").unwrap();
        let alias = dir.path().join("alias");
        std::os::unix::fs::symlink("/bin/ls", &alias).unwrap();
        assert!(protected_image(Path::new("/bin/ls")).is_ok());
        for path in [image, alias] {
            assert_eq!(
                protected_image(&path).err(),
                Some(IdentityError::InstallUntrusted)
            );
        }
    }

    #[test]
    fn shell_auth_identity_kernel_socket_rejects_disconnected_peer() {
        let (server, client) = UnixStream::pair().unwrap();
        assert!(check_socket(&server).is_ok());
        drop(client);
        assert_eq!(check_socket(&server), Err(IdentityError::PeerClosed));
    }

    #[test]
    fn shell_auth_identity_kernel_socket_rejects_peer_write_shutdown() {
        use std::io::{Read, Write};
        let (mut server, mut client) = UnixStream::pair().unwrap();
        client.write_all(b"a").unwrap();
        assert!(check_socket(&server).is_ok());
        assert_eq!(server.read(&mut [0]).unwrap(), 1);
        client.shutdown(std::net::Shutdown::Write).unwrap();
        assert_eq!(check_socket(&server), Err(IdentityError::PeerClosed));
    }
}
