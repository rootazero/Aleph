//! Development-only Debian exercise. No privileged executor or user-selected package.
use super::*;
use crate::platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation};
use crate::shell_auth::{
    identity::{
        local_operator,
        temporary::{Authority, Consent, LoginWatch},
    },
    Artifact, HostBinding, NativeRequest, NativeTarget, PackageTrust,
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
fn transaction(root: &Path, action: &str, current: impl Fn() -> bool) -> Result<()> {
    if !current() {
        return Err(NativeStatus::Denied);
    }
    let mut child = command("/usr/bin/python3")
        .current_dir(root)
        .stdin(Stdio::piped())
        .args(["-IB", "-c", HELPER, action])
        .spawn()
        .map_err(|_| NativeStatus::Unavailable)?;
    loop {
        match child.try_wait() {
            Ok(Some(status)) if status.success() && current() => return Ok(()),
            Ok(Some(_)) => return Err(NativeStatus::Unknown),
            Ok(None) if current() => std::thread::sleep(Duration::from_millis(20)),
            _ => {
                // EOF tells the helper to kill and reap its private subprocess group.
                drop(child.stdin.take());
                let _ = child.wait();
                return Err(NativeStatus::Unknown);
            }
        }
    }
}
#[test]
#[ignore = "Requires the fixed Debian cache and signed index on the development host"]
fn disposable_package_roundtrip() {
    let work = tempfile::Builder::new()
        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
        .tempdir()
        .unwrap();
    let run = |action| transaction(work.path(), action, || true);
    run("stage").unwrap();
    let before = inventory(work.path()).unwrap();
    assert!(transaction(work.path(), "install", || false).is_err());
    assert!(!work.path().join("root").exists());
    run("install").unwrap();
    run("observe").unwrap();
    assert_eq!(before.packages, inventory(work.path()).unwrap().packages);
    assert!(run("install").is_err());
    fs::write(work.path().join("root/var/lib/dpkg/status"), b"").unwrap();
    assert!(run("observe").is_err());
    work.close().unwrap();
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

fn run_with_consent(
    workers: &TaskTracker,
    consent: impl std::future::Future<Output = Result<()>> + Send + 'static,
    install: impl FnOnce() -> Result<()> + Send + 'static,
) -> tokio::task::JoinHandle<Result<()>> {
    workers.spawn(async move {
        consent.await?;
        tokio::task::spawn_blocking(install)
            .await
            .map_err(|_| NativeStatus::Unknown)?
    })
}

// Drain queued logind changes even when the full account check is still queued.
async fn wait_for_revocation(cancel: CancellationToken, live: impl Fn() -> bool) {
    while live() {
        tokio::select! {
            _ = cancel.cancelled() => return,
            _ = tokio::time::sleep(Duration::from_millis(50)) => (),
        }
    }
    cancel.cancel();
}

#[test]
fn cancellation_does_not_queue_behind_a_blocking_install() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    runtime.block_on(async {
        let (resume, blocked) = std::sync::mpsc::channel();
        let occupied = tokio::task::spawn_blocking(move || blocked.recv());
        let workers = TaskTracker::new();
        let cancel = CancellationToken::new();
        let observed = cancel.clone();
        let live = Arc::new(AtomicBool::new(true));
        let watch = live.clone();
        let ready = Arc::new(tokio::sync::Notify::new());
        let started = ready.clone();
        let result = run_with_consent(
            &workers,
            async move {
                wait_for_revocation(observed, || {
                    let current = watch.load(Ordering::Acquire);
                    if current {
                        started.notify_one();
                    }
                    current
                })
                .await;
                Err(NativeStatus::Denied)
            },
            || panic!("installed"),
        );
        tokio::time::timeout(Duration::from_secs(1), ready.notified())
            .await
            .expect("no live observation before revocation");
        live.store(false, Ordering::Release);
        let settled = tokio::time::timeout(Duration::from_secs(1), result).await;
        resume.send(()).unwrap();
        occupied.await.unwrap().unwrap();
        assert_eq!(
            settled
                .expect("cancellation stuck in the blocking pool")
                .unwrap(),
            Err(NativeStatus::Denied)
        );
        assert!(cancel.is_cancelled());
    });
}

#[test]
#[ignore = "Requires system logind and a separate session change after readiness"]
fn live_login_change_cancels_waiting_consent() {
    let watch = Mutex::new(LoginWatch::open().unwrap());
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let cancel = CancellationToken::new();
        let first = std::cell::Cell::new(true);
        let observer = wait_for_revocation(cancel.clone(), || {
            let current = watch.lock().unwrap().live();
            if first.replace(false) {
                assert!(current);
                eprintln!("Login watch ready");
            }
            current
        });
        tokio::time::timeout(Duration::from_secs(30), observer)
            .await
            .expect("no session change observed");
        assert!(cancel.is_cancelled());
    });
}

struct Session {
    operator: OperatorSession,
    subject: String,
    watch: Mutex<LoginWatch>,
    deadline: Instant,
    cancel: CancellationToken,
}
impl Session {
    fn live(&self) -> bool {
        if self.cancel.is_cancelled() || Instant::now() >= self.deadline {
            return false;
        }
        if !self.watch.lock().is_ok_and(|mut watch| watch.live()) {
            self.cancel.cancel();
            return false;
        }
        true
    }
    fn current(&self) -> bool {
        self.live()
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
    consent: Mutex<Option<Consent>>,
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
                let watch = LoginWatch::open()?;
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
                    watch: Mutex::new(watch),
                    deadline,
                    cancel,
                });
                let authority = Authority::open()?;
                authority.require_challenge()?;
                let work = Arc::new(
                    tempfile::Builder::new()
                        .permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700))
                        .tempdir_in("/tmp")
                        .map_err(|_| NativeStatus::Unavailable)?,
                );
                let trust = hash(INDEX)?;
                transaction(work.path(), "stage", || session.current())?;
                let mut record = inventory(work.path())?;
                if record.trust != PackageTrust::SystemRepository(trust) || !session.current() {
                    return Err(NativeStatus::Denied);
                }
                if !interactive {
                    return Err(NativeStatus::AwaitingConsent);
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
                authority.require_challenge()?;
                let consent = authority.prepare()?;
                let monitor = session.clone();
                tracker.spawn_blocking(move || {
                    while monitor.current() {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    monitor.cancel.cancel();
                });
                Ok(Self {
                    session,
                    work,
                    plan,
                    consent: Mutex::new(Some(consent)),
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
            && self.session.live()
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
            || !self.session.live()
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
        let (tx, rx) = tokio::sync::oneshot::channel();
        let Some(consent) = self.consent.lock().unwrap().take() else {
            return Box::pin(async { Err(NativeStatus::Denied) });
        };
        if !protection.current() || !session.live() || consent.submit().is_err() {
            return Box::pin(async { Err(NativeStatus::Denied) });
        }
        let guard = protection.clone();
        let monitored = session.clone();
        let answer = consent.finish(async move {
            tokio::select! {
                _ = guard.cancelled.cancelled() => (),
                _ = guard.retired.cancelled() => (),
                _ = wait_for_revocation(monitored.cancel.clone(), || monitored.live()) => (),
                _ = tokio::time::sleep_until(guard.deadline.into()) => (),
            }
        });
        let handle = run_with_consent(&self.workers, answer, move || {
            let _surface = isolation;
            let current = || protection.current() && session.current();
            if !current() || !policy_current() {
                return Err(NativeStatus::Denied);
            }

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
            transaction(work.path(), "install", || {
                current() && Instant::now() < window.deadline
            })
        });
        *self.result.lock().unwrap() = Some(handle);
        let session = self.session.clone();
        Box::pin(async move {
            let release = rx.await.map_err(|_| NativeStatus::Denied)?;
            while !release.is_waiting() {
                if !session.live() {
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
        let session = self.session.clone();
        let readback = self
            .workers
            .spawn_blocking(move || {
                transaction(work.path(), "observe", || session.current()).ok()?;
                plan.installed_proof(&inventory(work.path()).ok()?)
            })
            .await;
        match readback {
            Ok(Some(mut proof)) if self.session.current() && target.verifies(&proof) => {
                if let crate::shell_auth::NativeProof::Installed(verified) = &mut proof {
                    verified.temporary = Some(self.session.cancel.clone());
                }
                Observation::Present(proof)
            }
            _ => Observation::Unknown,
        }
    }
}
