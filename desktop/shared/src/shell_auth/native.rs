//! A private launcher supplies one signed platform service for one explicit intent.
use super::{
    enrollment::{NativeEnrollmentIntent, RestrictedShellCatalog},
    identity::{IdentityError, VerifiedLocalPeer},
    native_rendezvous, GitHubGrantReadback, GitHubReadback, InstallPlan, InstalledInventory,
    NativeProof, NativeRelease, NativeRequest, NativeStatus, NativeTarget, Observation,
    OperatorSession, ProtectedKeyAuthentication, ProtectedKeyReadback, ReleasedProtectedOperation,
    TargetLabel, WaitingProtectedOperation,
};
use crate::platform::{ConsentResponse, ShellAuthCapability, ShellConsentIsolation};
use std::{
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};
use tokio::sync::oneshot;
use tokio_util::sync::CancellationToken;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NativeService {
    SignedMacHelper,
    Polkit,
    Uac,
    SshAgent,
    Keychain,
    SecretService,
    WindowsCredentialManager,
}

/// Implemented by the signed private launcher. No process paths, credential data,
/// or operation arguments are accepted from the model or a Panel connection.
pub trait NativeLauncher: Send + Sync {
    fn connect(
        &self,
        service: NativeService,
        peer: Arc<VerifiedLocalPeer>,
        operator: &OperatorSession,
        requester: &str,
        retired: CancellationToken,
    ) -> Result<Arc<dyn NativeAction>, IdentityError>;
}

pub struct NativeCatalog {
    intent: NativeEnrollmentIntent,
    service: NativeService,
    launcher: Arc<dyn NativeLauncher>,
}

impl NativeCatalog {
    pub fn new(
        intent: NativeEnrollmentIntent,
        service: NativeService,
        launcher: Option<Arc<dyn NativeLauncher>>,
    ) -> Result<Self, IdentityError> {
        let launcher = launcher.ok_or(IdentityError::PlatformUnavailable)?;
        let ssh = matches!(
            intent.clone().into_scope().2,
            super::enrollment::EnrollmentPurpose::SshConnect { .. }
        );
        if ssh != (service == NativeService::SshAgent) || (ssh && !cfg!(windows)) {
            return Err(IdentityError::PlatformUnavailable);
        }
        Ok(Self {
            intent,
            service,
            launcher,
        })
    }
}

impl RestrictedShellCatalog for NativeCatalog {
    fn scope(&self, peer: &VerifiedLocalPeer) -> Result<NativeEnrollmentIntent, IdentityError> {
        peer.enrollment_lifetime()?;
        Ok(self.intent.clone())
    }
    fn connect(
        &self,
        peer: Arc<VerifiedLocalPeer>,
        operator: &OperatorSession,
        requester: &str,
        retired: CancellationToken,
    ) -> Result<Arc<dyn ShellAuthCapability>, IdentityError> {
        peer.enrollment_lifetime()?;
        if retired.is_cancelled()
            || self.intent.operator() != operator.binding().operator()
            || self.intent.clone().into_scope().1 != requester
            || peer.session() != operator.session()
            || operator.binding().identity().map(|(_, a)| a) != Some(peer.account())
        {
            return Err(IdentityError::InvalidProof);
        }
        let action =
            self.launcher
                .connect(self.service, peer, operator, requester, retired.clone())?;
        let target = NativeTarget {
            binding: operator.binding().clone(),
            operation: action.resolve()?,
        };
        if target.approval_summary().is_none() {
            return Err(IdentityError::InvalidProof);
        }
        Ok(Arc::new(BoundAction {
            action,
            operator: operator.clone(),
            requester: requester.into(),
            target,
            retired,
            pending: Mutex::new(None),
        }))
    }
}

/// An authenticated native endpoint bound to this exact requester and OS login.
pub trait NativeAction: Send + Sync {
    /// This synchronous snapshot must not wait or reacquire the operator guard.
    /// Return only a target with a trusted implementation and independent readback.
    fn resolve(&self) -> Result<NativeRequest, IdentityError>;
    /// Recheck uniqueness and the current immutable operation under a nonblocking guard.
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool;
    /// A fresh read from the inventory, credential service, or private gh and service status.
    fn observe(&self, target: &NativeTarget) -> NativeProbe<'_>;
    /// Dispatch synchronously under Core's guard. Any OS wait belongs on the worker.
    /// Retain isolation through dismissal even when a cancelled caller drops its worker.
    fn begin(
        &self,
        attempt: &NativeAttempt,
        isolation: ShellConsentIsolation,
    ) -> Result<NativeWorker, NativeStatus>;
}

/// An unavailable or unsettled native service must never be reported as absent.
pub enum NativeProbe<'a> {
    Unavailable,
    Absent,
    Installed(InstalledInventory),
    GitHub(&'a dyn GitHubService),
    #[cfg(windows)]
    BrowserAccount(NativeProof),
}

pub(super) const GH_STATUS: &[&str] = &[
    "auth",
    "status",
    "--active",
    "--no-refresh",
    "--hostname",
    "github.com",
    "--json",
    "hosts",
];

impl NativeProbe<'_> {
    fn verify(self, target: &NativeTarget) -> Observation {
        let proof = match (self, &target.operation) {
            #[cfg(windows)]
            (Self::BrowserAccount(proof), NativeRequest::GitHubLogin { .. })
                if target.verifies(&proof) =>
            {
                Some(proof)
            }
            (Self::Absent, _) => return Observation::Absent,
            (Self::Installed(actual), NativeRequest::Install(plan)) => {
                plan.as_ref().clone().installed_proof(&actual)
            }
            (
                Self::GitHub(client),
                NativeRequest::GitHubLogin {
                    executable_digest,
                    profile_digest,
                    ..
                },
            ) => {
                if client.verified_profile() != Some((*executable_digest, *profile_digest)) {
                    return Observation::Unknown;
                }
                client
                    .readback(GH_STATUS)
                    .and_then(|(status, readback)| target.account_proof(status, &readback))
            }
            _ => None,
        };
        proof.map_or(Observation::Unknown, Observation::Present)
    }
}

pub enum NativeWorker {
    Installer(Box<dyn FnOnce() -> Result<Box<dyn SignedInstall>, NativeStatus> + Send>),
    Protected(Box<dyn FnOnce() -> Result<ProtectedUse, NativeStatus> + Send>),
}

/// The Provider relay retains an authenticated helper and its waiting release.
/// The helper uses InstallHelper::prepare and WaitingInstall::run on its own end.
pub trait SignedInstall {
    fn retained_plan(&self) -> &InstallPlan;
    /// Send the one-use release to the waiting helper and await settlement.
    fn release_and_settle(&mut self, deadline: Instant) -> NativeStatus;
    fn inventory(&self) -> Option<InstalledInventory>;
}

/// These service objects stay private to the worker and are consumed once.
pub enum ProtectedUse {
    Key(Box<dyn KeyService>),
    GitHub(Box<dyn GitHubService>),
    #[cfg(windows)]
    Ssh(super::ssh::Service),
    #[cfg(windows)]
    Browser(super::github::windows::BrowserService),
    #[cfg(windows)]
    Fixed(super::protected_use::fixed::ApprovedUse),
}

pub trait KeyService {
    fn authenticate(&self) -> Option<ProtectedKeyAuthentication<'_>>;
    fn use_configured_key(&self, purpose: &TargetLabel) -> bool;
    fn readback(&self) -> Option<ProtectedKeyReadback<'_>>;
    fn with_live_authority(&self, effect: &mut dyn FnMut() -> bool) -> bool;
}

pub trait GitHubService {
    /// Digests of the authenticated gh executable and a profile with no plaintext fallback.
    fn verified_profile(&self) -> Option<([u8; 32], [u8; 32])>;
    fn wait_for_grant(&self) -> Option<GitHubGrantReadback<'_>>;
    fn save_protected(&self, profile: &[u8; 32]) -> bool;
    /// Fresh, bounded private gh status and independent service observation. No codes or tokens.
    fn readback(&self, gh_args: &[&str]) -> Option<(&[u8], GitHubReadback<'_>)>;
    fn with_live_authority(&self, effect: &mut dyn FnMut() -> bool) -> bool;
}

impl ProtectedUse {
    fn commit(
        self,
        released: ReleasedProtectedOperation,
        attempt: &NativeAttempt,
        _refusal: oneshot::Sender<()>,
    ) -> Option<NativeProof> {
        match self {
            #[cfg(windows)]
            Self::Ssh(service) => service.commit(released, attempt),
            #[cfg(windows)]
            Self::Browser(service) => service.commit(released, attempt, _refusal),
            #[cfg(windows)]
            Self::Fixed(service) => service.commit(released, attempt, _refusal),
            Self::Key(service) => {
                if !attempt.current()
                    || !matches!(released.target.operation, NativeRequest::Unlock { .. })
                {
                    return None;
                }
                let auth = service.authenticate()?;
                released.use_protected_key(
                    &auth,
                    |effect| attempt.current() && service.with_live_authority(effect),
                    |purpose| service.use_configured_key(purpose),
                    || attempt.current().then(|| service.readback()).flatten(),
                )
            }
            Self::GitHub(service) => {
                if !matches!(released.target.operation, NativeRequest::GitHubLogin { .. }) {
                    return None;
                }
                let (executable, profile) = service.verified_profile()?;
                let login = released.begin_github(
                    super::github::DEVICE_URL,
                    &executable,
                    &profile,
                    |effect| attempt.current() && service.with_live_authority(effect),
                    |url| crate::action::open(url).is_ok(),
                )?;
                let grant = service.wait_for_grant()?;
                let saved = login
                    .save(
                        &grant,
                        |effect| attempt.current() && service.with_live_authority(effect),
                        |digest| service.save_protected(digest),
                    )
                    .ok()?;
                let (status, readback) = service.readback(GH_STATUS)?;
                saved.verify(status, &readback)
            }
        }
    }
}

pub struct NativeAttempt {
    pub operator: OperatorSession,
    pub target: NativeTarget,
    pub requester: String,
    pub deadline: Instant,
    pub cancel: CancellationToken,
    pub generation_retired: CancellationToken,
    pub host_retired: CancellationToken,
}

// Reserve Denied for an explicit OS or manual refusal before release.
fn interrupted(request: &NativeRequest) -> NativeStatus {
    if request.can_refuse_before_release() {
        NativeStatus::Unavailable
    } else {
        NativeStatus::Denied
    }
}

impl NativeAttempt {
    fn new(
        operator: OperatorSession,
        target: NativeTarget,
        requester: String,
        cancel: CancellationToken,
        generation_retired: CancellationToken,
        host_retired: CancellationToken,
    ) -> Self {
        Self {
            operator,
            target,
            requester,
            deadline: Instant::now() + Duration::from_secs(180),
            cancel,
            generation_retired,
            host_retired,
        }
    }
    pub(super) fn current(&self) -> bool {
        Instant::now() < self.deadline
            && !self.cancel.is_cancelled()
            && !self.generation_retired.is_cancelled()
            && !self.host_retired.is_cancelled()
    }
    fn start<T>(
        &self,
        launch: impl FnOnce() -> Result<T, NativeStatus>,
    ) -> Result<T, NativeStatus> {
        if !self.current()
            || self.operator.binding() != &self.target.binding
            || self.target.binding.identity().is_none()
            || self.target.approval_summary().is_none()
        {
            return Err(interrupted(&self.target.operation));
        }
        let result = launch()?;
        self.current()
            .then_some(result)
            .ok_or_else(|| interrupted(&self.target.operation))
    }
    fn rendezvous(&self) -> Result<(NativeRelease, WaitingProtectedOperation), NativeStatus> {
        self.start(|| {
            self.target.protected_rendezvous(
                &self.operator,
                self.deadline,
                self.cancel.clone(),
                self.generation_retired.clone(),
            )
        })
    }

    fn run(
        &self,
        worker: NativeWorker,
        ready: oneshot::Sender<Result<NativeRelease, NativeStatus>>,
    ) -> Observation {
        fn fail(
            ready: oneshot::Sender<Result<NativeRelease, NativeStatus>>,
            status: NativeStatus,
        ) -> Observation {
            let _ = ready.send(Err(status));
            Observation::Unknown
        }
        match (worker, &self.target.operation) {
            (NativeWorker::Installer(open), NativeRequest::Install(plan)) => {
                let mut helper = match self.start(open) {
                    Ok(helper) => helper,
                    Err(status) => return fail(ready, status),
                };
                if !plan.permits(helper.retained_plan()) {
                    return fail(ready, NativeStatus::Unavailable);
                }
                let (release, waiting) = native_rendezvous();
                if ready.send(Ok(release)).is_err() {
                    return Observation::Unknown;
                }
                let Some(window) = waiting.wait_until(self.deadline) else {
                    return Observation::Unknown;
                };
                if !self.current()
                    || !plan.permits(helper.retained_plan())
                    || Instant::now() >= window.deadline
                    || helper.release_and_settle(window.deadline) != NativeStatus::Verified
                    || !self.current()
                {
                    return Observation::Unknown;
                }
                helper
                    .inventory()
                    .and_then(|actual| plan.as_ref().clone().installed_proof(&actual))
                    .map_or(Observation::Unknown, Observation::Present)
            }
            (
                NativeWorker::Protected(wait),
                NativeRequest::Unlock { .. }
                | NativeRequest::GitHubLogin { .. }
                | NativeRequest::SshConnect { .. },
            ) => {
                let service = match self.start(wait) {
                    Ok(service) => service,
                    Err(status) => return fail(ready, status),
                };
                let (mut release, waiting) = match self.rendezvous() {
                    Ok(pair) => pair,
                    Err(_) => return fail(ready, interrupted(&self.target.operation)),
                };
                let refusal = release.refusal_sender();
                if ready.send(Ok(release)).is_err() {
                    return Observation::Unknown;
                }
                waiting
                    .wait()
                    .filter(|_| self.current())
                    .and_then(|released| service.commit(released, self, refusal))
                    .filter(|proof| self.current() && self.target.verifies(proof))
                    .map_or(Observation::Unknown, Observation::Present)
            }
            _ => fail(ready, interrupted(&self.target.operation)),
        }
    }
}

struct BoundAction {
    action: Arc<dyn NativeAction>,
    operator: OperatorSession,
    requester: String,
    target: NativeTarget,
    retired: CancellationToken,
    pending: Mutex<Option<PendingObservation>>,
}

struct PendingObservation {
    response: oneshot::Receiver<Observation>,
    cancelled: CancellationToken,
    abandoned: CancellationToken,
    retired: CancellationToken,
    deadline: Instant,
}

impl PendingObservation {
    fn current(&self) -> bool {
        !self.cancelled.is_cancelled()
            && !self.abandoned.is_cancelled()
            && !self.retired.is_cancelled()
            && Instant::now() < self.deadline
    }
}

impl BoundAction {
    fn current(&self) -> bool {
        !self.retired.is_cancelled() && self.action.resolve().as_ref() == Ok(&self.target.operation)
    }
}

#[async_trait::async_trait]
impl ShellAuthCapability for BoundAction {
    fn targets(&self, requester: &str) -> Vec<NativeTarget> {
        if self.requester == requester && self.current() {
            vec![self.target.clone()]
        } else {
            Vec::new()
        }
    }
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus> {
        if !self.try_with_operator(
            &self.operator,
            &self.requester,
            &self.target.operation,
            &mut || true,
        ) {
            return Err(NativeStatus::Unavailable);
        }
        Ok(vec![self.operator.clone()])
    }
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool {
        operator == &self.operator
            && requester == self.requester
            && operation == &self.target.operation
            && self.current()
            && self.action.try_with_operator(operator, operation, release)
    }
    async fn observe(&self, target: &NativeTarget) -> Observation {
        if target != &self.target || !self.current() {
            return Observation::Unknown;
        }
        let pending = match self.pending.lock() {
            Ok(mut slot) => slot.take(),
            Err(_) => return Observation::Unknown,
        };
        let observation = if let Some(mut pending) = pending.filter(PendingObservation::current) {
            let observed = (&mut pending.response)
                .await
                .unwrap_or(Observation::Unknown);
            if !pending.current() {
                return Observation::Unknown;
            }
            observed
        } else {
            let action = self.action.clone();
            let target = target.clone();
            tokio::task::spawn_blocking(move || action.observe(&target).verify(&target))
                .await
                .unwrap_or(Observation::Unknown)
        };
        if self.current() {
            observation
        } else {
            Observation::Unknown
        }
    }
    fn begin_consent(
        &self,
        operator: &OperatorSession,
        request: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        generation_retired: CancellationToken,
    ) -> ConsentResponse {
        let interrupted = interrupted(request);
        let denied = || -> ConsentResponse { Box::pin(async move { Err(interrupted) }) };
        if operator != &self.operator || request != &self.target.operation || !self.current() {
            return denied();
        }
        let Ok(mut slot) = self.pending.try_lock() else {
            return denied();
        };
        if slot.as_ref().is_some_and(PendingObservation::current) {
            return denied();
        }
        let attempt = NativeAttempt::new(
            operator.clone(),
            self.target.clone(),
            self.requester.clone(),
            cancel.clone(),
            generation_retired.clone(),
            self.retired.clone(),
        );
        let worker = match attempt.start(|| self.action.begin(&attempt, isolation.clone())) {
            Ok(worker) => worker,
            Err(status) => return Box::pin(async move { Err(status) }),
        };
        let (ready, response) = oneshot::channel();
        let (result, pending) = oneshot::channel();
        let abandoned = CancellationToken::new();
        let abandon = abandoned.clone().drop_guard();
        *slot = Some(PendingObservation {
            response: pending,
            abandoned,
            cancelled: cancel.clone(),
            retired: generation_retired.clone(),
            deadline: attempt.deadline,
        });
        let deadline = attempt.deadline;
        let retired = self.retired.clone();
        tokio::task::spawn_blocking(move || {
            let _isolation = isolation;
            let observation = attempt.run(worker, ready);
            let _ = result.send(if attempt.current() {
                observation
            } else {
                Observation::Unknown
            });
        });
        Box::pin(async move {
            let release = response.await.map_err(|_| NativeStatus::Unavailable)??;
            loop {
                if Instant::now() >= deadline
                    || retired.is_cancelled()
                    || generation_retired.is_cancelled()
                    || cancel.is_cancelled()
                {
                    return Err(interrupted);
                }
                if release.is_waiting() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            abandon.disarm();
            Ok(release)
        })
    }
}

#[cfg(test)]
mod tests;
