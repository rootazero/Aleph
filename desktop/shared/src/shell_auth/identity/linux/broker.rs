use std::fs::{self, File};
use std::os::fd::AsFd;
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::UnixStream,
};
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use serde::Serialize;
use zbus::blocking::{Connection, Proxy};
use zbus::fdo::ConnectionCredentials;
use zbus::names::OwnedUniqueName;
use zbus::proxy::CacheProperties;
use zbus::zvariant::{Fd, OwnedObjectPath, Type};

use super::{system_bus_with_timeout, verify_verity};
use crate::shell_auth::enrollment::EnrollmentChallenge;
use crate::shell_auth::identity::{
    fingerprint, unix, IdentityError, Observation, PeerRole, VerifiedRelease,
};

mod process;
use process::Process;

const SERVICE: &str = "ai.aleph.ShellIdentity1";
const OBJECT: &str = "/ai/aleph/ShellIdentity1";
const UNIT: &str = "aleph-shell-identity.service";
const FRAGMENT: &str = "/usr/lib/systemd/system/aleph-shell-identity.service";
const EXECUTABLE: &str = "/opt/Aleph/aleph-shell-identity";
const TPM: &str = "/dev/tpmrm0";
const VERSION: u16 = 1;
const MISSING: IdentityError = IdentityError::PlatformUnavailable;
const INVALID_KEY: IdentityError = IdentityError::KeyUnavailable;

struct BrokerIdentity {
    owner: OwnedUniqueName,
    invocation: [u8; 16],
    process: Process,
    installed: Arc<File>,
    image: (u64, u64),
}

impl BrokerIdentity {
    fn check_current(&self, current: &Self) -> Result<(), IdentityError> {
        if self != current || self.process.check_live().is_err() {
            return Err(IdentityError::Retired);
        }
        Ok(())
    }
}

impl PartialEq for BrokerIdentity {
    fn eq(&self, other: &Self) -> bool {
        self.owner == other.owner
            && self.invocation == other.invocation
            && self.process.pid() == other.process.pid()
            && self.image == other.image
    }
}

impl Eq for BrokerIdentity {}

#[derive(PartialEq, Eq)]
pub(in crate::shell_auth::identity) struct Scope {
    broker: Arc<BrokerIdentity>,
    login: OwnedObjectPath,
    local: PeerRole,
    remote: PeerRole,
}

#[derive(Serialize, Type)]
struct Context<'a> {
    version: u16,
    endpoint: Fd<'a>,
    login: &'a OwnedObjectPath,
    local: &'static str,
    remote: &'static str,
    archive: &'a [u8],
}

struct Broker {
    bus: Connection,
    identity: Arc<BrokerIdentity>,
}

impl Broker {
    fn open(release: &VerifiedRelease, timeout: Duration) -> Result<Self, IdentityError> {
        let file = unix::protected_image(Path::new(EXECUTABLE)).map_err(|_| MISSING)?;
        verify_verity(&file).map_err(|_| MISSING)?;
        let root = release
            .check_member(PeerRole::Helper, Path::new(EXECUTABLE), &file)
            .map_err(|_| MISSING)?;
        if root != Path::new(super::INSTALL_ROOT) || !has_tpm_resource_manager() {
            return Err(MISSING);
        }
        unix::protected_image(Path::new(FRAGMENT)).map_err(|_| MISSING)?;
        let bus = system_bus_with_timeout(timeout)?;
        let identity = Arc::new(broker_identity(&bus, Arc::new(file))?);
        Ok(Self { bus, identity })
    }

    fn proxy(&self) -> Result<Proxy<'_>, IdentityError> {
        Proxy::new(&self.bus, self.identity.owner.as_str(), OBJECT, SERVICE).map_err(|_| MISSING)
    }

    fn revalidate(&self) -> Result<(), IdentityError> {
        let current = broker_identity(&self.bus, self.identity.installed.clone())
            .map_err(|_| IdentityError::Retired)?;
        self.identity.check_current(&current)
    }
}

fn has_tpm_resource_manager() -> bool {
    let Ok(node) = fs::symlink_metadata(TPM) else {
        return false;
    };
    if !node.file_type().is_char_device() || node.uid() != 0 || node.mode() & 0o007 != 0 {
        return false;
    }
    let device = format!("{}:{}", libc::major(node.rdev()), libc::minor(node.rdev()));
    fs::read_to_string("/sys/class/tpmrm/tpmrm0/dev").is_ok_and(|id| id.trim() == device)
        && fs::read_to_string("/sys/class/tpm/tpm0/tpm_version_major")
            .is_ok_and(|version| version.trim() == "2")
}

fn bus_daemon(bus: &Connection) -> Result<Proxy<'_>, IdentityError> {
    Proxy::new(
        bus,
        "org.freedesktop.DBus",
        "/org/freedesktop/DBus",
        "org.freedesktop.DBus",
    )
    .map_err(|_| MISSING)
}

fn name_owner(dbus: &Proxy<'_>, service: &str) -> Result<OwnedUniqueName, IdentityError> {
    dbus.call("GetNameOwner", &(service,)).map_err(|_| MISSING)
}

/// Require a real root-owned name on the fixed kernel-authenticated system bus.
pub(super) fn root_bus_owner(
    bus: &Connection,
    service: &str,
) -> Result<(OwnedUniqueName, u32), IdentityError> {
    let dbus = bus_daemon(bus)?;
    let name = name_owner(&dbus, service)?;
    let uid: u32 = dbus
        .call("GetConnectionUnixUser", &(name.as_str(),))
        .map_err(|_| MISSING)?;
    let pid: u32 = dbus
        .call("GetConnectionUnixProcessID", &(name.as_str(),))
        .map_err(|_| MISSING)?;
    if uid != 0 || pid == 0 {
        return Err(MISSING);
    }
    Ok((name, pid))
}

fn broker_identity(
    bus: &Connection,
    installed: Arc<File>,
) -> Result<BrokerIdentity, IdentityError> {
    let dbus = bus_daemon(bus)?;
    let owner = name_owner(&dbus, SERVICE)?;
    let credentials: ConnectionCredentials = dbus
        .call("GetConnectionCredentials", &(owner.as_str(),))
        .map_err(|_| MISSING)?;
    let process = Process::from_credentials(&credentials)?;
    let (systemd, systemd_pid) = root_bus_owner(bus, "org.freedesktop.systemd1")?;
    if systemd_pid != 1 {
        return Err(MISSING);
    }
    let manager = Proxy::new(
        bus,
        systemd.as_str(),
        "/org/freedesktop/systemd1",
        "org.freedesktop.systemd1.Manager",
    )
    .map_err(|_| MISSING)?;
    let path: OwnedObjectPath = manager.call("GetUnit", &(UNIT,)).map_err(|_| MISSING)?;
    let dead = |_| MISSING;
    let proxy = |interface: &'static str| -> Result<Proxy<'_>, IdentityError> {
        zbus::blocking::proxy::Builder::<Proxy<'_>>::new(bus)
            .destination(systemd.as_str())
            .map_err(dead)?
            .path(path.as_str())
            .map_err(dead)?
            .interface(interface)
            .map_err(dead)?
            .cache_properties(CacheProperties::No)
            .build()
            .map_err(dead)
    };
    let unit = proxy("org.freedesktop.systemd1.Unit")?;
    let active: String = unit.get_property("ActiveState").map_err(dead)?;
    let fragment: String = unit.get_property("FragmentPath").map_err(dead)?;
    let dropins: Vec<String> = unit.get_property("DropInPaths").map_err(dead)?;
    let service = proxy("org.freedesktop.systemd1.Service")?;
    let main_pid: u32 = service.get_property("MainPID").map_err(dead)?;
    let commands: Vec<Exec> = service.get_property("ExecStart").map_err(dead)?;
    let invocation: Vec<u8> = unit.get_property("InvocationID").map_err(dead)?;
    let invocation = nonzero_array(invocation).ok_or(MISSING)?;
    if any_untrusted_unit_field(
        &active,
        &fragment,
        &dropins,
        main_pid,
        process.pid(),
        &commands,
    ) || name_owner(&dbus, SERVICE)? != owner
    {
        return Err(MISSING);
    }
    let path = Path::new(EXECUTABLE);
    let image = unix::image_id(&installed).map_err(|_| MISSING)?;
    let current = unix::protected_image(path).map_err(|_| MISSING)?;
    if unix::image_id(&current).map_err(|_| MISSING)? != image {
        return Err(MISSING);
    }
    process.check_image(path, &installed)?;
    Ok(BrokerIdentity {
        owner,
        invocation,
        process,
        installed,
        image,
    })
}

type Exec = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);

fn any_untrusted_unit_field(
    active: &str,
    fragment: &str,
    dropins: &[String],
    main_pid: u32,
    owner_pid: u32,
    commands: &[Exec],
) -> bool {
    active != "active"
        || fragment != FRAGMENT
        || !dropins.is_empty()
        || main_pid != owner_pid
        || !matches!(commands, [(program, args, false, _, _, _, _, launched, _, _)]
            if program == EXECUTABLE && args == &[EXECUTABLE] && (*launched == main_pid || *launched == 0))
}

fn nonzero_array<const N: usize>(bytes: Vec<u8>) -> Option<[u8; N]> {
    let bytes: [u8; N] = bytes.try_into().ok()?;
    (bytes != [0; N]).then_some(bytes)
}

fn role(role: PeerRole) -> &'static str {
    match role {
        PeerRole::Core => "core",
        PeerRole::Host => "host",
        PeerRole::Provider => "provider",
        PeerRole::Helper => "helper",
        PeerRole::Installer => "installer",
        PeerRole::Payload => "payload",
    }
}

impl Scope {
    fn context<'a>(&'a self, endpoint: &'a UnixStream, archive: &'a [u8; 32]) -> Context<'a> {
        Context {
            version: VERSION,
            endpoint: Fd::from(endpoint.as_fd()),
            login: &self.login,
            local: role(self.local),
            remote: role(self.remote),
            archive,
        }
    }

    fn broker(
        &self,
        release: &VerifiedRelease,
        timeout: Duration,
    ) -> Result<Broker, IdentityError> {
        let broker = Broker::open(release, timeout).map_err(|_| IdentityError::Retired)?;
        self.broker.check_current(&broker.identity)?;
        Ok(broker)
    }
}

pub(super) fn observe_desktop(
    release: &VerifiedRelease,
    endpoint: &UnixStream,
    login: OwnedObjectPath,
    local: PeerRole,
    remote: PeerRole,
) -> Result<(Scope, [u8; 32], [u8; 32]), IdentityError> {
    let broker = Broker::open(release, Duration::from_secs(2))?;
    let scope = Scope {
        broker: broker.identity.clone(),
        login,
        local,
        remote,
    };
    let (version, unlocked, account, session): (u16, bool, Vec<u8>, Vec<u8>) = broker
        .proxy()?
        .call(
            "ObserveDesktop",
            &(scope.context(endpoint, &release.archive_fingerprint()),),
        )
        .map_err(|_| MISSING)?;
    broker.revalidate()?;
    if version != VERSION || !unlocked {
        return Err(IdentityError::DesktopUnavailable);
    }
    let account: [u8; 32] = nonzero_array(account).ok_or(IdentityError::AccountUnverified)?;
    let session: [u8; 32] = nonzero_array(session).ok_or(IdentityError::DesktopUnavailable)?;
    let account = fingerprint("linux-account", &[&account]);
    let session = fingerprint(
        "linux-session",
        &[
            &account,
            &session,
            scope.login.as_bytes(),
            &scope.broker.invocation,
        ],
    );
    Ok((scope, account, session))
}

#[derive(PartialEq, Eq)]
pub(in crate::shell_auth::identity) struct Key {
    generation: [u8; 32],
    public: [u8; 65],
}

impl Key {
    pub(in crate::shell_auth::identity) fn open(
        release: &VerifiedRelease,
        observation: &Observation,
        endpoint: &UnixStream,
        create: bool,
    ) -> Result<Self, IdentityError> {
        let scope = &observation.linux;
        let broker = scope.broker(release, Duration::from_secs(2))?;
        let (version, protected, generation, public): (u16, bool, Vec<u8>, Vec<u8>) = broker
            .proxy()?
            .call(
                "OpenEnrollmentKey",
                &(
                    scope.context(endpoint, &release.archive_fingerprint()),
                    create,
                ),
            )
            .map_err(|_| INVALID_KEY)?;
        broker.revalidate()?;
        if version != VERSION || !protected {
            return Err(INVALID_KEY);
        }
        let generation = nonzero_array(generation).ok_or(INVALID_KEY)?;
        let public = nonzero_array::<65>(public)
            .filter(|key| key[0] == 4)
            .ok_or(INVALID_KEY)?;
        Ok(Self { generation, public })
    }

    pub(in crate::shell_auth::identity) fn public_key(&self) -> [u8; 65] {
        self.public
    }

    pub(in crate::shell_auth::identity) fn sign(
        &self,
        release: &VerifiedRelease,
        observation: &Observation,
        endpoint: &UnixStream,
        challenge: &EnrollmentChallenge,
    ) -> Result<Vec<u8>, IdentityError> {
        let scope = &observation.linux;
        let broker = scope.broker(release, Duration::from_secs(55))?;
        let request = serde_json::to_vec(challenge).map_err(|_| IdentityError::InvalidProof)?;
        let signature: Vec<u8> = broker
            .proxy()?
            .call(
                "SignEnrollment",
                &(
                    scope.context(endpoint, &release.archive_fingerprint()),
                    self.generation.as_slice(),
                    request,
                ),
            )
            .map_err(|_| INVALID_KEY)?;
        broker.revalidate()?;
        if !(8..=72).contains(&signature.len()) {
            return Err(INVALID_KEY);
        }
        Ok(signature)
    }

    pub(in crate::shell_auth::identity) fn invalidate(
        self,
        release: &VerifiedRelease,
        observation: &Observation,
        endpoint: &UnixStream,
    ) -> Result<(), IdentityError> {
        let scope = &observation.linux;
        let broker = scope.broker(release, Duration::from_secs(2))?;
        let deleted: bool = broker
            .proxy()?
            .call(
                "InvalidateEnrollmentKey",
                &(
                    scope.context(endpoint, &release.archive_fingerprint()),
                    self.generation.as_slice(),
                ),
            )
            .map_err(|_| INVALID_KEY)?;
        broker.revalidate()?;
        if deleted {
            Ok(())
        } else {
            Err(INVALID_KEY)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shell_auth_identity_linux_broker_requires_the_fixed_running_systemd_unit() {
        let mut command = (
            EXECUTABLE.into(),
            vec![EXECUTABLE.into()],
            false,
            0,
            0,
            0,
            0,
            14,
            0,
            0,
        );
        assert!(!any_untrusted_unit_field(
            "active",
            FRAGMENT,
            &[],
            14,
            14,
            std::slice::from_ref(&command)
        ));
        assert!(any_untrusted_unit_field(
            "active",
            FRAGMENT,
            &[],
            14,
            15,
            std::slice::from_ref(&command)
        ));
        assert!(any_untrusted_unit_field(
            "active",
            "/tmp/unit",
            &[],
            14,
            14,
            std::slice::from_ref(&command)
        ));
        assert!(any_untrusted_unit_field(
            "active",
            FRAGMENT,
            &["/etc/override.conf".into()],
            14,
            14,
            std::slice::from_ref(&command)
        ));
        command.1.push("--ignore-protection".into());
        assert!(any_untrusted_unit_field(
            "active",
            FRAGMENT,
            &[],
            14,
            14,
            &[command]
        ));
    }
}
