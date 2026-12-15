//! Development-only Debian exercise. No privileged executor or user-selected package.
use super::*;
use crate::platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation};
use crate::shell_auth::{
    identity::local_operator, Artifact, HostBinding, NativeRequest, NativeTarget, PackageTrust,
};
use ring::digest::{digest, SHA256};
use std::{
    fs,
    path::Path,
    process::{Command, Stdio},
    sync::{
        atomic::{AtomicBool, Ordering},
        Mutex,
    },
    time::Duration,
};
use tokio_util::task::TaskTracker;

const HELPER: &str = include_str!("../../../../../qa/sandbox/local_debian_install.py");
const ACTION: &str = "org.aleph.local-install";
const POLICY: &str = include_str!("../../../../../qa/sandbox/org.aleph.local-install.policy");
const DPKG: &str = "/usr/bin/dpkg";
const PACKAGE: &str = "libexo-common_4.20.0-1_all.deb";
const INDEX: &str = "/var/lib/apt/lists/_etc_apt_mirrors_debian.list_dists_trixie_InRelease";

type Result<T, E = NativeStatus> = std::result::Result<T, E>;
fn hash(path: impl AsRef<Path>) -> Result<[u8; 32]> {
    let bytes = fs::read(path).map_err(|_| NativeStatus::Unavailable)?;
    Ok(digest(&SHA256, &bytes).as_ref().try_into().unwrap())
}
fn policy_current() -> bool {
    fs::read_to_string("/usr/share/polkit-1/actions/org.aleph.local-install.policy")
        .is_ok_and(|text| text == POLICY)
}
fn command(program: &str) -> Command {
    let mut cmd = Command::new(program);
    cmd.env_clear()
        .env("PATH", "/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    cmd
}
fn transaction(root: &Path, action: &str) -> Result<()> {
    let status = command("/usr/bin/python3")
        .current_dir(root)
        .args(["-IB", "-c", HELPER, action])
        .status();
    if status.is_ok_and(|s| s.success()) {
        Ok(())
    } else {
        Err(NativeStatus::Unknown)
    }
}
fn inventory(work: &Path) -> Result<InstalledInventory> {
    let label = |s: &str| TargetLabel::new(s).ok_or(NativeStatus::Unavailable);
    Ok(InstalledInventory {
        destination: label("aleph.disposable-root")?,
        privileges: InstallPrivileges::CurrentUser,
        installer: hash(DPKG)?,
        source: label("debian.trixie.main")?,
        trust: PackageTrust::SystemRepository(hash(INDEX)?),
        packages: vec![Artifact {
            name: label("libexo-common")?,
            version: label("4.20.0-1")?,
            digest: hash(work.join(PACKAGE))?,
            scripts: vec![],
        }],
    })
}

struct Session {
    operator: OperatorSession,
    subject: String,
    deadline: Instant,
    cancel: CancellationToken,
}
impl Session {
    fn current(&self) -> bool {
        !self.cancel.is_cancelled()
            && Instant::now() < self.deadline
            && local_operator().is_ok_and(|(account, session, subject)| {
                self.operator.binding().operator() == account
                    && self.operator.session() == session
                    && self.subject == subject
            })
    }
}

pub struct LocalInstallConsent {
    session: Arc<Session>,
    work: Arc<tempfile::TempDir>,
    plan: InstallPlan,
    interactive: bool,
    started: AtomicBool,
    workers: TaskTracker,
    result: Mutex<Option<tokio::task::JoinHandle<Result<()>>>>,
}
impl Drop for LocalInstallConsent {
    fn drop(&mut self) {
        self.session.cancel.cancel();
    }
}
impl LocalInstallConsent {
    pub async fn enroll(
        interactive: bool,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        workers: &TaskTracker,
    ) -> Result<Self> {
        let tracker = workers.clone();
        workers
            .spawn_blocking(move || {
                let _surface = isolation;
                let deadline = Instant::now() + crate::shell_auth::enrollment::ENROLLMENT_TIMEOUT;
                if cancel.is_cancelled() {
                    return Err(NativeStatus::Denied);
                }
                let (account, session, subject) =
                    local_operator().map_err(|_| NativeStatus::NeedsOperator)?;
                if !policy_current() {
                    return Err(NativeStatus::Unavailable);
                }
                let binding = HostBinding::new("aleph.local-debian", &account)
                    .and_then(|b| b.with_identity(hash("/proc/self/exe").ok()?, &account))
                    .ok_or(NativeStatus::Unavailable)?;
                let operator = OperatorSession::new(binding.clone(), &session)
                    .ok_or(NativeStatus::Unavailable)?;
                let session = Arc::new(Session {
                    operator,
                    subject,
                    deadline,
                    cancel,
                });
                let work = Arc::new(
                    tempfile::Builder::new()
                        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                        .tempdir_in("/tmp")
                        .map_err(|_| NativeStatus::Unavailable)?,
                );
                let trust = hash(INDEX)?;
                transaction(work.path(), "stage")?;
                let mut record = inventory(work.path())?;
                if record.trust != PackageTrust::SystemRepository(trust) || !session.current() {
                    return Err(NativeStatus::Denied);
                }
                let plan = InstallPlan {
                    binding,
                    destination: record.destination,
                    privileges: record.privileges,
                    installer: record.installer,
                    source: record.source,
                    trust: record.trust,
                    package: record.packages.remove(0),
                    dependencies: vec![],
                };
                Ok(Self {
                    session,
                    work,
                    plan,
                    interactive,
                    started: AtomicBool::new(false),
                    workers: tracker,
                    result: Mutex::new(None),
                })
            })
            .await
            .map_err(|_| NativeStatus::Unknown)?
    }
    fn target(&self) -> NativeTarget {
        NativeTarget {
            binding: self.plan.binding.clone(),
            operation: NativeRequest::Install(Box::new(self.plan.clone())),
        }
    }
}

fn wait_for_consent(subject: &str, interactive: bool, current: impl Fn() -> bool) -> Result<()> {
    if !current() || !policy_current() {
        return Err(NativeStatus::Denied);
    }
    let mut command = command("/usr/bin/pkcheck");
    command.args(["--process", subject, "--action-id", ACTION]);
    if interactive {
        command.arg("--allow-user-interaction");
    }
    let mut child = command.spawn().map_err(|_| NativeStatus::Unavailable)?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() && interactive && current() => return Ok(()),
            Ok(Some(_)) => return Err(NativeStatus::Denied),
            Ok(None) if current() => std::thread::sleep(Duration::from_millis(50)),
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(NativeStatus::Denied);
            }
        }
    }
}

#[async_trait::async_trait]
impl ShellAuthCapability for LocalInstallConsent {
    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        if requester == self.session.operator.binding().operator() && self.session.current() {
            vec![self.target()]
        } else {
            vec![]
        }
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>> {
        if !self.session.current() {
            return Err(NativeStatus::NeedsOperator);
        }
        Ok(vec![self.session.operator.clone()])
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.session.operator
            && requester == operator.binding().operator()
            && operation == &self.target().operation
            && self.session.current()
            && release()
    }
    fn begin_consent(
        &self,
        operator: &OperatorSession,
        request: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        retired: CancellationToken,
    ) -> ConsentResponse {
        if operator != &self.session.operator
            || request != &self.target().operation
            || !self.session.current()
            || self.started.swap(true, Ordering::AcqRel)
        {
            return Box::pin(async { Err(NativeStatus::Denied) });
        }
        let session = self.session.clone();
        let protection = Protection {
            deadline: session.deadline,
            cancelled: cancel,
            retired,
        };
        let work = self.work.clone();
        let plan = self.plan.clone();
        let interactive = self.interactive;
        let (tx, rx) = tokio::sync::oneshot::channel();
        let handle = self.workers.spawn_blocking(move || {
            let _surface = isolation;
            let current = || protection.current() && session.current();
            wait_for_consent(&session.subject, interactive, current)?;
            let (release, wait) = protection.rendezvous();
            tx.send(release).map_err(|_| NativeStatus::Denied)?;
            let window = wait
                .wait_while_current(session.deadline, Some(&protection))
                .ok_or(NativeStatus::Denied)?;
            let before = inventory(work.path())?;
            if before.packages.as_slice() != std::slice::from_ref(&plan.package)
                || before.trust != plan.trust
                || before.installer != plan.installer
                || !policy_current()
                || !current()
                || Instant::now() >= window.deadline
            {
                return Err(NativeStatus::Denied);
            }
            transaction(work.path(), "install")
        });
        *self.result.lock().unwrap() = Some(handle);
        let session = self.session.clone();
        Box::pin(async move {
            let release = rx.await.map_err(|_| NativeStatus::Denied)?;
            while !release.is_waiting() {
                if !session.current() {
                    return Err(NativeStatus::Denied);
                }
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
            Ok(release)
        })
    }
    async fn observe(&self, target: &NativeTarget) -> Observation {
        if target != &self.target() || !self.session.current() {
            return Observation::Unknown;
        }
        if !self.started.load(Ordering::Acquire) {
            return match self.work.path().join("root").try_exists() {
                Ok(false) => Observation::Absent,
                _ => Observation::Unknown,
            };
        }
        let handle = self.result.lock().unwrap().take();
        let Some(handle) = handle else {
            return Observation::Unknown;
        };
        if !matches!(handle.await, Ok(Ok(()))) {
            return Observation::Unknown;
        }
        let work = self.work.clone();
        let plan = self.plan.clone();
        let readback = self
            .workers
            .spawn_blocking(move || {
                transaction(work.path(), "observe").ok()?;
                plan.installed_proof(&inventory(work.path()).ok()?)
            })
            .await;
        match readback {
            Ok(Some(proof)) if self.session.current() && target.verifies(&proof) => {
                Observation::Present(proof)
            }
            _ => Observation::Unknown,
        }
    }
}
