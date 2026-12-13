use std::fs::{self, File};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};

use zbus::blocking::{Connection, Proxy, connection::Builder};
use zbus::zvariant::OwnedObjectPath;

use super::{IdentityError, Observation, PeerRole, VerifiedRelease, unix};

const SO_PEERPIDFD: i32 = 77;
const FS_IOC_MEASURE_VERITY: libc::c_ulong = 0xc004_6686;

pub(super) struct Endpoint {
    socket: UnixStream,
    peer: OwnedFd,
}

impl Endpoint {
    pub(super) fn new(socket: &UnixStream) -> Result<Self, IdentityError> {
        let invalid = IdentityError::EndpointUnverified;
        unix::check_socket(socket)?;
        let fd: i32 = unix::socket_option(socket, libc::SOL_SOCKET, SO_PEERPIDFD)?;
        if fd < 0 {
            return Err(invalid);
        }
        let peer = unsafe { OwnedFd::from_raw_fd(fd) };
        let socket = socket.try_clone().map_err(|_| invalid)?;
        Ok(Self { socket, peer })
    }

    pub(super) fn observe(
        &self,
        release: &VerifiedRelease,
        local: PeerRole,
        remote: PeerRole,
    ) -> Result<Observation, IdentityError> {
        let invalid = IdentityError::EndpointUnverified;
        self.check_connection()?;
        let uid = unsafe { libc::getuid() };
        let credentials: libc::ucred =
            unix::socket_option(&self.socket, libc::SOL_SOCKET, libc::SO_PEERCRED)?;
        let local_pid = std::process::id();
        let remote_pid = u32::try_from(credentials.pid).map_err(|_| invalid)?;
        if uid == 0
            || uid != unsafe { libc::geteuid() }
            || credentials.uid != uid
            || remote_pid == 0
            || local_pid == remote_pid
        {
            return Err(invalid);
        }
        let install_root = verified_process(release, local, local_pid, uid)?;
        let remote_root = verified_process(release, remote, remote_pid, uid)?;
        if install_root != remote_root || install_root != Path::new("/opt") {
            return Err(IdentityError::InstallUntrusted);
        }
        desktop(local_pid, remote_pid, uid)?;
        self.check_connection()?;
        // logind's LockedHint is writable by the graphical session owner. The installed,
        // independently authenticated lock/account and polkit broker must establish these facts.
        Err(IdentityError::PlatformUnavailable)
    }

    fn check_connection(&self) -> Result<(), IdentityError> {
        unix::check_socket(&self.socket)?;
        let mut poll = libc::pollfd {
            fd: self.peer.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        if unsafe { libc::poll(&mut poll, 1, 0) } != 0 {
            return Err(IdentityError::EndpointUnverified);
        }
        Ok(())
    }
}

fn verified_process(
    release: &VerifiedRelease,
    role: PeerRole,
    pid: u32,
    uid: u32,
) -> Result<PathBuf, IdentityError> {
    let invalid = IdentityError::ImageUnverified;
    let proc = PathBuf::from(format!("/proc/{pid}"));
    let exe = proc.join("exe");
    let status = fs::read_to_string(proc.join("status")).map_err(|_| invalid)?;
    let uids = status
        .lines()
        .find_map(|line| line.strip_prefix("Uid:"))
        .ok_or(invalid)?;
    let ids: Vec<_> = uids
        .split_ascii_whitespace()
        .map(str::parse::<u32>)
        .collect::<Result<_, _>>()
        .map_err(|_| invalid)?;
    if ids != [uid; 4] {
        return Err(invalid);
    }
    let mapped = File::open(&exe).map_err(|_| invalid)?;
    let path = fs::read_link(&exe).map_err(|_| invalid)?;
    let installed = unix::protected_image(&path)?;
    let mapped_id = unix::image_id(&mapped)?;
    if unix::image_id(&installed)? != mapped_id {
        return Err(invalid);
    }
    let mut measurement = VerityDigest {
        algorithm: 0,
        size: 64,
        digest: [0; 64],
    };
    // fs-verity verifies pages through the kernel for this pinned executable inode.
    if unsafe {
        libc::ioctl(
            installed.as_raw_fd(),
            FS_IOC_MEASURE_VERITY,
            &mut measurement,
        )
    } != 0
        || !matches!((measurement.algorithm, measurement.size), (1, 32) | (2, 64))
    {
        return Err(IdentityError::InstallUntrusted);
    }
    let root = release.check_member(role, &path, &mapped)?;
    if unix::image_id(&File::open(&exe).map_err(|_| invalid)?)? != mapped_id {
        return Err(invalid);
    }
    Ok(root)
}

#[repr(C)]
struct VerityDigest {
    algorithm: u16,
    size: u16,
    digest: [u8; 64],
}

fn system_bus() -> Result<Connection, IdentityError> {
    let invalid = IdentityError::DesktopUnavailable;
    let stream = UnixStream::connect("/run/dbus/system_bus_socket").map_err(|_| invalid)?;
    let peer: libc::ucred = unix::socket_option(&stream, libc::SOL_SOCKET, libc::SO_PEERCRED)?;
    if peer.uid != 0 || peer.pid <= 0 {
        return Err(invalid);
    }
    Builder::async_io_unix_stream(stream)
        .method_timeout(std::time::Duration::from_secs(2))
        .build()
        .map_err(|_| invalid)
}

fn desktop(local_pid: u32, remote_pid: u32, uid: u32) -> Result<(), IdentityError> {
    let invalid = IdentityError::DesktopUnavailable;
    let bus = system_bus()?;
    let name = "org.freedesktop.login1";
    let manager = Proxy::new(
        &bus,
        name,
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .map_err(|_| invalid)?;
    let local: OwnedObjectPath = manager
        .call("GetSessionByPID", &local_pid)
        .map_err(|_| invalid)?;
    let remote: OwnedObjectPath = manager
        .call("GetSessionByPID", &remote_pid)
        .map_err(|_| invalid)?;
    if local != remote {
        return Err(invalid);
    }
    type Session = (String, u32, String, String, OwnedObjectPath);
    let sessions: Vec<Session> = manager.call("ListSessions", &()).map_err(|_| invalid)?;
    let mut candidates = Vec::new();
    for (_, _, _, _, path) in &sessions {
        let session = Proxy::new(&bus, name, path.as_str(), "org.freedesktop.login1.Session")
            .map_err(|_| invalid)?;
        let class: String = session.get_property("Class").map_err(|_| invalid)?;
        let kind: String = session.get_property("Type").map_err(|_| invalid)?;
        let active: bool = session.get_property("Active").map_err(|_| invalid)?;
        let locked: bool = session.get_property("LockedHint").map_err(|_| invalid)?;
        if class == "user" && matches!(kind.as_str(), "wayland" | "x11") && active && !locked {
            candidates.push(path);
        }
    }
    if candidates.as_slice() != [&local]
        || !sessions
            .iter()
            .any(|entry| entry.1 == uid && entry.4 == local)
    {
        return Err(invalid);
    }
    Ok(())
}

pub(super) enum Key {}

impl Key {
    pub(super) fn load_or_create(_: [u8; 32]) -> Result<Self, IdentityError> {
        Err(IdentityError::PlatformUnavailable)
    }

    pub(super) fn public_key(&self) -> Result<[u8; 65], IdentityError> {
        match *self {}
    }
    pub(super) fn sign(&self, _: &[u8]) -> Result<Vec<u8>, IdentityError> {
        match *self {}
    }
    pub(super) fn invalidate(self) -> Result<(), IdentityError> {
        match self {}
    }
}
