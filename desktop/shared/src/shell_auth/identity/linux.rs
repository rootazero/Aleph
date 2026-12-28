use std::fs::{self, File};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::{fs::MetadataExt, net::UnixStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use zbus::blocking::{connection::Builder, Connection, Proxy};
use zbus::zvariant::OwnedObjectPath;

use super::{fingerprint, unix, IdentityError, Observation, PeerRole, VerifiedRelease};

mod broker;
#[cfg(feature = "local-shell-auth")]
pub(crate) mod temporary;
pub(super) use broker::{Key, Scope};

const SO_PEERPIDFD: i32 = 77;

pub(super) const INSTALL_ROOT: &str = "/opt";

pub(crate) fn launch_peer_pid(socket: &UnixStream) -> Result<u32, IdentityError> {
    unix::check_socket(socket)?;
    let credentials: libc::ucred =
        unix::socket_option(socket, libc::SOL_SOCKET, libc::SO_PEERCRED)?;
    u32::try_from(credentials.pid).map_err(|_| IdentityError::EndpointUnverified)
}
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
        initial_namespaces()?;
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
        let (local_process, install_root) = verified_process(release, local, local_pid, uid)?;
        let (peer_process, remote_root) = verified_process(release, remote, remote_pid, uid)?;
        if install_root != remote_root || install_root != Path::new(INSTALL_ROOT) {
            return Err(IdentityError::InstallUntrusted);
        }
        let login = desktop(local_pid, remote_pid, uid)?;
        let (linux, account, session) =
            broker::observe_desktop(release, &self.socket, login, local, remote)?;
        if running_process(local_pid)? != local_process
            || running_process(remote_pid)? != peer_process
        {
            return Err(invalid);
        }
        self.check_connection()?;
        Ok(Observation {
            local_process,
            peer_process,
            install_root,
            account,
            session,
            linux,
        })
    }

    pub(super) fn socket(&self) -> &UnixStream {
        &self.socket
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
) -> Result<([u8; 32], PathBuf), IdentityError> {
    let invalid = IdentityError::ImageUnverified;
    let start = process_id(pid)?;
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
    verify_verity(&installed)?;
    let root = release.check_member(role, &path, &mapped)?;
    if unix::image_id(&File::open(&exe).map_err(|_| invalid)?)? != mapped_id
        || process_id(pid)? != start
    {
        return Err(invalid);
    }
    let identity = process_fingerprint(pid, start, mapped_id);
    Ok((identity, root))
}

fn running_process(pid: u32) -> Result<[u8; 32], IdentityError> {
    let start = process_id(pid)?;
    let mapped =
        File::open(format!("/proc/{pid}/exe")).map_err(|_| IdentityError::EndpointUnverified)?;
    Ok(process_fingerprint(pid, start, unix::image_id(&mapped)?))
}

fn process_fingerprint(pid: u32, start: u64, mapped: (u64, u64)) -> [u8; 32] {
    fingerprint(
        "linux-process",
        &[
            &pid.to_be_bytes(),
            &start.to_be_bytes(),
            &mapped.0.to_be_bytes(),
            &mapped.1.to_be_bytes(),
        ],
    )
}

fn process_id(pid: u32) -> Result<u64, IdentityError> {
    let invalid = IdentityError::EndpointUnverified;
    let status = fs::read_to_string(format!("/proc/{pid}/stat")).map_err(|_| invalid)?;
    // The process name may contain spaces or parentheses, so parse after the final ')'.
    let (_, fields) = status.rsplit_once(") ").ok_or(invalid)?;
    let mut fields = fields.split_ascii_whitespace();
    if matches!(fields.next(), None | Some("Z" | "X" | "x")) {
        return Err(invalid);
    }
    fields
        .nth(18)
        .and_then(|value| value.parse().ok())
        .filter(|value| *value != 0)
        .ok_or(invalid)
}

fn verify_verity(file: &File) -> Result<(), IdentityError> {
    let mut measurement = VerityDigest {
        algorithm: 0,
        size: 64,
        digest: [0; 64],
    };
    // fs-verity verifies pages through the kernel for this pinned executable inode.
    if unsafe { libc::ioctl(file.as_raw_fd(), FS_IOC_MEASURE_VERITY, &mut measurement) } != 0
        || !matches!((measurement.algorithm, measurement.size), (1, 32) | (2, 64))
    {
        return Err(IdentityError::InstallUntrusted);
    }
    Ok(())
}

#[repr(C)]
struct VerityDigest {
    algorithm: u16,
    size: u16,
    digest: [u8; 64],
}

fn initial_namespaces() -> Result<(), IdentityError> {
    // nsfs reserves these inode numbers for the kernel's initial user and PID namespaces.
    const INITIAL: [(&str, u64); 2] = [
        ("/proc/self/ns/user", 0xefff_fffd),
        ("/proc/self/ns/pid", 0xefff_fffc),
    ];
    let unavailable = IdentityError::PlatformUnavailable;
    for (path, inode) in INITIAL {
        let namespace = File::open(path).map_err(|_| unavailable)?;
        let mut statfs = std::mem::MaybeUninit::<libc::statfs>::uninit();
        if unsafe { libc::fstatfs(namespace.as_raw_fd(), statfs.as_mut_ptr()) } != 0
            || unsafe { statfs.assume_init() }.f_type != libc::NSFS_MAGIC
            || namespace.metadata().map_err(|_| unavailable)?.ino() != inode
        {
            return Err(unavailable);
        }
    }
    Ok(())
}

pub fn polkit_available() -> bool {
    system_bus()
        .and_then(|bus| broker::root_bus_owner(&bus, "org.freedesktop.PolicyKit1"))
        .is_ok()
}

fn system_bus() -> Result<Connection, IdentityError> {
    system_bus_with_timeout(Duration::from_secs(2))
}

fn system_bus_with_timeout(timeout: Duration) -> Result<Connection, IdentityError> {
    let invalid = IdentityError::DesktopUnavailable;
    let stream = UnixStream::connect("/run/dbus/system_bus_socket").map_err(|_| invalid)?;
    let peer: libc::ucred = unix::socket_option(&stream, libc::SOL_SOCKET, libc::SO_PEERCRED)?;
    if peer.uid != 0 || peer.pid <= 0 {
        return Err(invalid);
    }
    Builder::async_io_unix_stream(stream)
        .method_timeout(timeout)
        .build()
        .map_err(|_| invalid)
}

#[cfg(feature = "local-shell-auth")]
fn development_desktop(remote: bool, seat: &str, service: &str) -> bool {
    // The Debian test host also admits the explicitly supported XRDP login service.
    (!remote && !seat.is_empty()) || service == "xrdp-sesman"
}

#[cfg(all(test, feature = "local-shell-auth"))]
#[test]
fn development_desktop_requires_a_local_seat_or_the_test_host_xrdp_service() {
    assert!(development_desktop(false, "seat0", "lightdm"));
    assert!(development_desktop(true, "", "xrdp-sesman"));
    assert!(!development_desktop(true, "seat0", "sshd"));
    assert!(!development_desktop(false, "", "sshd"));
}

#[cfg(feature = "local-shell-auth")]
pub(crate) fn local_operator() -> Result<(String, String, String), IdentityError> {
    initial_namespaces()?;
    let uid = unsafe { libc::getuid() };
    let pid = std::process::id();
    let invalid = IdentityError::DesktopUnavailable;
    if uid == 0 || uid != unsafe { libc::geteuid() } {
        return Err(invalid);
    }
    let session = desktop(pid, pid, uid)?;
    let bus = system_bus()?;
    let (owner, _) = broker::root_bus_owner(&bus, "org.freedesktop.login1")?;
    let login = Proxy::new(
        &bus,
        owner.as_str(),
        session.as_str(),
        "org.freedesktop.login1.Session",
    )
    .map_err(|_| invalid)?;
    let service: String = login.get_property("Service").map_err(|_| invalid)?;
    let remote: bool = login.get_property("Remote").map_err(|_| invalid)?;
    let (seat, _): (String, OwnedObjectPath) = login.get_property("Seat").map_err(|_| invalid)?;
    if !development_desktop(remote, &seat, &service) {
        return Err(invalid);
    }
    let passwd = fs::read_to_string("/etc/passwd").map_err(|_| invalid)?;
    let mut records = passwd
        .lines()
        .filter(|line| line.split(':').nth(2).and_then(|id| id.parse::<u32>().ok()) == Some(uid));
    let record = records.next().ok_or(invalid)?;
    if records.next().is_some() {
        return Err(invalid);
    }
    let account = super::label("account", &[record.as_bytes()]);
    let subject = format!("{pid},{},{uid}", process_id(pid)?);
    Ok((
        account,
        super::label(
            "session",
            &[
                session.as_str().as_bytes(),
                service.as_bytes(),
                seat.as_bytes(),
                &[remote as u8],
            ],
        ),
        subject,
    ))
}

fn desktop(local_pid: u32, remote_pid: u32, uid: u32) -> Result<OwnedObjectPath, IdentityError> {
    let invalid = IdentityError::DesktopUnavailable;
    let bus = system_bus()?;
    let (owner, _) = broker::root_bus_owner(&bus, "org.freedesktop.login1")?;
    let name = owner.as_str();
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
        if class == "user" && matches!(kind.as_str(), "wayland" | "x11") && active {
            // A user-controlled lock hint may veto its own session, never hide a second session.
            if path == &local
                && session
                    .get_property::<bool>("LockedHint")
                    .map_err(|_| invalid)?
            {
                return Err(invalid);
            }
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
    Ok(local)
}

pub(in crate::shell_auth) fn install_peer(
    release: &VerifiedRelease,
    socket: &UnixStream,
    child: Option<u32>,
) -> Result<(), IdentityError> {
    let cred: libc::ucred = unix::socket_option(socket, libc::SOL_SOCKET, libc::SO_PEERCRED)?;
    let pid = launch_peer_pid(socket)?;
    let valid = if let Some(expected) = child {
        pid == expected && cred.uid == 0
    } else {
        cred.uid != 0
            && verified_process(release, PeerRole::Core, pid, cred.uid)?.1
                == std::path::Path::new(INSTALL_ROOT)
    };
    valid.then_some(()).ok_or(IdentityError::EndpointUnverified)
}
