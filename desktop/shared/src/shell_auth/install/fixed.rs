//! Fixed installation transactions from the signed application archive.
use crate::shell_auth::{
    identity::{
        release::{hash_reader, protected_binary},
        IdentityError, PeerRole, VerifiedRelease,
    },
    Artifact, HostBinding, InstallPlan, InstallPrivileges, InstalledInventory, NativeStatus,
    PackageTrust, TargetLabel,
};
use ring::rand::{SecureRandom, SystemRandom};
use std::fs;
use std::{
    io::{Read, Write},
    path::PathBuf,
    time::{Duration, Instant},
};
#[cfg(unix)]
mod unix;
#[cfg(unix)]
use unix as ipc;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
use windows as ipc;

pub(super) const INVALID: IdentityError = IdentityError::InstallUntrusted;
#[cfg(windows)]
mod git;
#[cfg(windows)]
const PACKAGE: &str = "git";
#[cfg(unix)]
const PACKAGE: &str = "aleph-release-info";
pub(crate) fn signed_plan(
    binding: &HostBinding,
    root: [u8; 32],
    installer: [u8; 32],
    digest: [u8; 32],
) -> Option<InstallPlan> {
    #[cfg(unix)]
    let version = crate::shell_auth::identity::release::package_version()?;
    #[cfg(windows)]
    let version = git::version()?;
    let plan = InstallPlan {
        binding: binding.clone(),
        installer,
        destination: TargetLabel::new(if cfg!(windows) {
            "ProgramFiles-Git"
        } else {
            "Aleph-system-directory"
        })?,
        privileges: InstallPrivileges::System,
        source: TargetLabel::new(if cfg!(windows) {
            "Git-for-Windows"
        } else {
            "Aleph-signed-release"
        })?,
        trust: PackageTrust::Signed(root),
        package: Artifact {
            name: TargetLabel::new(PACKAGE)?,
            version: TargetLabel::new(&version)?,
            digest,
            scripts: vec![],
        },
        dependencies: vec![],
    };
    plan.permits(&plan).then_some(plan)
}
pub(crate) fn inventory(plan: &InstallPlan, digest: [u8; 32]) -> InstalledInventory {
    let mut package = plan.package.clone();
    package.digest = digest;
    InstalledInventory {
        destination: plan.destination.clone(),
        privileges: plan.privileges,
        installer: plan.installer,
        source: plan.source.clone(),
        trust: plan.trust.clone(),
        packages: vec![package],
    }
}
pub(crate) fn settle(plan: &InstallPlan, actual: Option<&InstalledInventory>) -> NativeStatus {
    if actual
        .and_then(|i| plan.clone().installed_proof(i))
        .is_some()
    {
        NativeStatus::Verified
    } else {
        NativeStatus::Unknown
    }
}
pub(crate) struct Transaction(Option<InstallPlan>);
impl Transaction {
    pub(crate) fn new(plan: InstallPlan) -> Self {
        Self(Some(plan))
    }
    pub(crate) fn take(&mut self, current: &InstallPlan, absent: bool) -> bool {
        self.0
            .take()
            .is_some_and(|plan| absent && plan.permits(current))
    }
}
#[derive(Debug)]
pub enum Authentication {
    Ready,
    Refused,
    Lost,
}
pub(crate) fn authentication(state: Authentication, retired: bool) -> NativeStatus {
    match state {
        Authentication::Refused => NativeStatus::Denied,
        Authentication::Ready if !retired => NativeStatus::AwaitingConsent,
        _ => NativeStatus::Unknown,
    }
}

pub struct Package {
    release: VerifiedRelease,
    helper: PathBuf,
    payload: PathBuf,
    destination: PathBuf,
    installer: [u8; 32],
    digest: [u8; 32],
}
impl Package {
    fn open(role: PeerRole) -> Result<Self, IdentityError> {
        #[cfg(unix)]
        let release = VerifiedRelease::from_unix_installation(role)?;
        #[cfg(windows)]
        if crate::shell_auth::identity::elevated()? != (role == PeerRole::Installer) {
            return Err(INVALID);
        }
        #[cfg(unix)]
        if (unsafe { libc::geteuid() } == 0) != (role == PeerRole::Installer) {
            return Err(INVALID);
        }
        #[cfg(windows)]
        let release = VerifiedRelease::from_windows_installation(role)?;
        let (helper, installer) = release.fixed_member(PeerRole::Installer)?;
        let (payload, digest) = release.fixed_member(PeerRole::Payload)?;
        #[cfg(target_os = "macos")]
        let destination = helper.ancestors().nth(4).ok_or(INVALID)?.join(PACKAGE);
        #[cfg(windows)]
        let destination = git::destination(digest)?;
        #[cfg(all(unix, not(target_os = "macos")))]
        let destination =
            helper.with_file_name(format!("{PACKAGE}{}", std::env::consts::EXE_SUFFIX));
        Ok(Self {
            release,
            helper,
            payload,
            destination,
            installer,
            digest,
        })
    }
    pub fn discover() -> Result<Self, IdentityError> {
        Self::open(PeerRole::Core)
    }
    pub fn helper(&self) -> &std::path::Path {
        &self.helper
    }
    pub fn plan(&self, binding: &HostBinding) -> Option<InstallPlan> {
        signed_plan(
            binding,
            self.release.archive_fingerprint(),
            self.installer,
            self.digest,
        )
    }
    pub fn read(&self, plan: &InstallPlan) -> Result<Option<InstalledInventory>, IdentityError> {
        if self.plan(&plan.binding).as_ref() != Some(plan) {
            return Err(INVALID);
        }
        match self.destination.symlink_metadata() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            #[cfg(windows)]
            Ok(m) if m.is_dir() => git::inventory(plan, &self.destination).map(Some),
            #[cfg(unix)]
            Ok(m) if m.is_file() => {
                let installed = protected_binary(&self.destination)?;
                #[cfg(unix)]
                {
                    use std::os::unix::fs::MetadataExt;
                    if installed.metadata().map_err(|_| INVALID)?.mode() & 0o7111 != 0o111 {
                        return Err(INVALID);
                    }
                }
                Ok(Some(inventory(plan, hash_reader(installed)?)))
            }
            _ => Err(INVALID),
        }
    }
    #[cfg(windows)]
    fn publish(&self, _nonce: &str) -> Result<(), IdentityError> {
        git::install(&self.payload, self.digest, &self.destination)
    }
    #[cfg(unix)]
    fn publish(&self, nonce: &str) -> Result<(), IdentityError> {
        let bytes = protected_binary(&self.payload)?;
        let staging = self.destination.with_file_name(format!(".aleph-{nonce}"));
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o755);
        }
        let mut file = options.open(&staging).map_err(|_| INVALID)?;
        let result = (|| {
            std::io::copy(&mut &bytes, &mut file).map_err(|_| INVALID)?;
            file.sync_all().map_err(|_| INVALID)?;
            drop(file);
            if hash_reader(protected_binary(&staging)?)? != self.digest {
                return Err(INVALID);
            }
            // Hard-link creation is atomic and cannot replace an existing object.
            fs::hard_link(&staging, &self.destination).map_err(|_| INVALID)
        })();
        fs::remove_file(staging).map_err(|_| INVALID)?;
        result
    }
}

pub trait Platform: Send + Sync {
    fn available(&self) -> bool;
    fn launch(
        &self,
        package: &Package,
        nonce: &str,
        deadline: Instant,
    ) -> Result<Connection, Authentication>;
}
pub struct Connection(ipc::Stream);
impl Connection {
    pub fn authorize(
        package: &Package,
        nonce: &str,
        deadline: Instant,
        launch: impl FnOnce() -> Result<Option<u32>, Authentication>,
    ) -> Result<Self, Authentication> {
        let listener = ipc::Listener::open(nonce).map_err(|_| Authentication::Lost)?;
        let pid = launch()?;
        let mut stream = listener.accept(&package.release, pid, deadline)?;
        let mut fingerprint = [0; 32];
        stream
            .read_exact(&mut fingerprint)
            .map_err(|_| Authentication::Lost)?;
        if fingerprint != package.release.archive_fingerprint() {
            return Err(Authentication::Lost);
        }
        Ok(Self(stream))
    }
    pub(super) fn commit(mut self, deadline: Instant) -> bool {
        let mut result = [0];
        Instant::now() < deadline
            && self.0.write_all(b"I").is_ok()
            && self.0.read_exact(&mut result).is_ok()
            && result == *b"K"
    }
}
pub(super) fn nonce() -> Result<String, IdentityError> {
    let mut bytes = [0; 16];
    SystemRandom::new().fill(&mut bytes).map_err(|_| INVALID)?;
    Ok(bytes.map(|b| format!("{b:02x}")).concat())
}
pub fn install_once() -> Result<(), IdentityError> {
    let mut args = std::env::args_os().skip(1);
    let nonce = args
        .next()
        .and_then(|n| n.into_string().ok())
        .ok_or(INVALID)?;
    if args.next().is_some() || nonce.len() != 32 || !nonce.bytes().all(|v| v.is_ascii_hexdigit()) {
        return Err(INVALID);
    }
    let deadline = Instant::now() + Duration::from_secs(180);
    let package = Package::open(PeerRole::Installer)?;
    let mut stream = ipc::connect(&package.release, &nonce, deadline)?;
    if package.destination.try_exists().map_err(|_| INVALID)? {
        return Err(INVALID);
    }
    stream
        .write_all(&package.release.archive_fingerprint())
        .map_err(|_| INVALID)?;
    let mut request = [0];
    stream.read_exact(&mut request).map_err(|_| INVALID)?;
    if request != *b"I" || Instant::now() >= deadline {
        return Err(INVALID);
    }
    package.publish(&nonce)?;
    stream.write_all(b"K").map_err(|_| INVALID)
}

use crate::{
    platform::ShellConsentIsolation,
    shell_auth::{
        identity::VerifiedLocalPeer,
        native::{
            NativeAction, NativeAttempt, NativeLauncher, NativeProbe, NativeService, NativeWorker,
            SignedInstall,
        },
        NativeRequest, NativeTarget, OperatorSession,
    },
};
use std::sync::Arc;
use tokio_util::sync::CancellationToken;
mod host;
pub use host::InstallHost;

struct Launcher {
    platform: Arc<dyn Platform>,
    service: NativeService,
    package: Arc<Package>,
}
impl NativeLauncher for Launcher {
    fn connect(
        &self,
        service: NativeService,
        peer: Arc<VerifiedLocalPeer>,
        operator: &OperatorSession,
        _requester: &str,
        retired: CancellationToken,
    ) -> Result<Arc<dyn NativeAction>, IdentityError> {
        peer.enrollment_lifetime()?;
        if service != self.service
            || !self.platform.available()
            || operator.session() != peer.session()
            || operator.binding().identity().map(|(_, id)| id) != Some(peer.account())
            || self.package.release.archive_fingerprint() != peer.archive_fingerprint()
        {
            return Err(INVALID);
        }
        Ok(Arc::new(Action {
            plan: self.package.plan(operator.binding()).ok_or(INVALID)?,
            platform: self.platform.clone(),
            peer,
            retired,
        }))
    }
}
struct Action {
    plan: InstallPlan,
    platform: Arc<dyn Platform>,
    peer: Arc<VerifiedLocalPeer>,
    retired: CancellationToken,
}
impl NativeAction for Action {
    fn resolve(&self) -> Result<NativeRequest, IdentityError> {
        if self.retired.is_cancelled() || !self.platform.available() {
            return Err(INVALID);
        }
        self.peer.revalidate()?;
        Ok(NativeRequest::Install(Box::new(self.plan.clone())))
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator.session() == self.peer.session()
            && operator.binding() == &self.plan.binding
            && self.resolve().as_ref() == Ok(operation)
            && release()
    }
    fn observe(&self, target: &NativeTarget) -> NativeProbe<'_> {
        if self.resolve().as_ref() != Ok(&target.operation) {
            return NativeProbe::Unavailable;
        }
        match Package::discover().and_then(|p| p.read(&self.plan)) {
            Ok(Some(actual)) => NativeProbe::Installed(actual),
            Ok(None) => NativeProbe::Absent,
            Err(_) => NativeProbe::Unavailable,
        }
    }
    fn begin(
        &self,
        attempt: &NativeAttempt,
        isolation: ShellConsentIsolation,
    ) -> Result<NativeWorker, NativeStatus> {
        if self.resolve().as_ref() != Ok(&attempt.target.operation) {
            return Err(NativeStatus::Unavailable);
        }
        let plan = self.plan.clone();
        let platform = self.platform.clone();
        let peer = self.peer.clone();
        let retired = self.retired.clone();
        let cancel = attempt.cancel.clone();
        let generation = attempt.generation_retired.clone();
        let deadline = attempt.deadline;
        Ok(NativeWorker::Installer(Box::new(move || {
            let current = || {
                !retired.is_cancelled()
                    && !cancel.is_cancelled()
                    && !generation.is_cancelled()
                    && Instant::now() < deadline
                    && peer.revalidate().is_ok()
            };
            let package = Package::discover().map_err(|_| NativeStatus::Unavailable)?;
            if !matches!(package.read(&plan), Ok(None)) || !current() {
                return Err(NativeStatus::Unavailable);
            }
            let nonce = nonce().map_err(|_| NativeStatus::Unavailable)?;
            let connection = platform
                .launch(&package, &nonce, deadline)
                .map_err(|state| authentication(state, !current()))?;
            if !current() {
                return Err(NativeStatus::Unknown);
            }
            Ok(Box::new(Waiting {
                transaction: Transaction::new(plan.clone()),
                plan,
                connection: Some(connection),
                peer,
                retired,
                cancel,
                generation,
                _isolation: isolation,
            }))
        })))
    }
}
struct Waiting {
    transaction: Transaction,
    plan: InstallPlan,
    connection: Option<Connection>,
    peer: Arc<VerifiedLocalPeer>,
    retired: CancellationToken,
    cancel: CancellationToken,
    generation: CancellationToken,
    _isolation: ShellConsentIsolation,
}
impl SignedInstall for Waiting {
    fn retained_plan(&self) -> &InstallPlan {
        &self.plan
    }
    fn release_and_settle(&mut self, deadline: Instant) -> NativeStatus {
        let Some(connection) = self.connection.take() else {
            return NativeStatus::Unknown;
        };
        let Ok(package) = Package::discover() else {
            return NativeStatus::Unknown;
        };
        let Some(current) = package.plan(&self.plan.binding) else {
            return NativeStatus::Unknown;
        };
        if !self
            .transaction
            .take(&current, matches!(package.read(&self.plan), Ok(None)))
            || self.retired.is_cancelled()
            || self.cancel.is_cancelled()
            || self.generation.is_cancelled()
            || self.peer.revalidate().is_err()
            || !connection.commit(deadline)
        {
            return NativeStatus::Unknown;
        }
        settle(&self.plan, self.inventory().as_ref())
    }
    fn inventory(&self) -> Option<InstalledInventory> {
        Package::discover().ok()?.read(&self.plan).ok()?
    }
}
