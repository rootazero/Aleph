//! Fixed installation sequence for an authenticated native helper.
#[cfg(any(windows, target_os = "linux", target_os = "macos"))]
pub mod fixed;

use super::identity::{LocalEndpoint, PeerRole, VerifiedLocalPeer, VerifiedRelease};
use super::{
    protected_use::Protection, InstallPlan, InstallPrivileges, InstalledInventory, NativeRelease,
    NativeStatus, Observation, OperatorSession, TargetLabel, WaitingNativeExecutor,
};
use std::ops::ControlFlow::{self, Break, Continue};
use std::sync::Arc;
use std::time::Instant;
use tokio_util::sync::CancellationToken;

/// Data from the approved Core request and the authenticated provider connection.
#[derive(Clone, Copy)]
pub struct InstallAttempt<'a> {
    pub approved: &'a InstallPlan,
    pub operator: &'a OperatorSession,
    pub paired_requester: &'a str,
    pub deadline: Instant,
    pub cancelled: &'a CancellationToken,
    pub generation_retired: &'a CancellationToken,
}

pub struct InstallHelper {
    peer: VerifiedLocalPeer,
    platform: Box<dyn InstallPlatform>,
}

impl InstallHelper {
    /// Open on the helper end of its private provider connection.
    pub fn open(
        endpoint: LocalEndpoint<'_>,
        release: Arc<VerifiedRelease>,
        connection_nonce: [u8; 32],
        retired: CancellationToken,
    ) -> Result<Self, NativeStatus> {
        Self::open_with_platform(
            endpoint,
            release,
            connection_nonce,
            retired,
            signed_installer()?,
        )
    }

    /// Called inside the signed helper, never by the Core process. The native
    /// installer remains bound to the same verified Provider connection.
    pub fn open_with_platform(
        endpoint: LocalEndpoint<'_>,
        release: Arc<VerifiedRelease>,
        connection_nonce: [u8; 32],
        retired: CancellationToken,
        platform: Box<dyn InstallPlatform>,
    ) -> Result<Self, NativeStatus> {
        let peer = VerifiedLocalPeer::verify(
            endpoint,
            release,
            PeerRole::Helper,
            PeerRole::Provider,
            connection_nonce,
            retired,
        )
        .map_err(|_| NativeStatus::Unavailable)?;
        Ok(Self { peer, platform })
    }

    /// Run on the native helper's worker. The pair stays local to this process.
    /// A transport adapter must relay the Core release once, on this exact
    /// authenticated connection, while the helper is waiting.
    pub fn prepare<'a>(
        &'a self,
        attempt: InstallAttempt<'a>,
    ) -> ControlFlow<NativeStatus, (NativeRelease, WaitingInstall<'a>)> {
        self.execution(attempt).prepare()
    }

    /// A fresh lookup can reconcile a lost result. It never obtains consent or installs.
    pub fn observe(&self, attempt: InstallAttempt<'_>) -> Observation {
        self.execution(attempt).observe()
    }

    fn execution<'a>(&'a self, attempt: InstallAttempt<'a>) -> Execution<'a> {
        Execution {
            peer: &self.peer,
            platform: self.platform.as_ref(),
            attempt,
        }
    }
}

fn signed_installer() -> Result<Box<dyn InstallPlatform>, NativeStatus> {
    // The legacy provider endpoint cannot invoke the Core-bound fixed installer.
    Err(NativeStatus::Unavailable)
}

trait InstallPeer {
    fn current(&self, operator: &OperatorSession) -> bool;
}

impl InstallPeer for VerifiedLocalPeer {
    fn current(&self, operator: &OperatorSession) -> bool {
        operator
            .binding()
            .identity()
            .is_some_and(|(_, account)| account == self.account())
            && operator.session() == self.session()
            && self.revalidate().is_ok()
    }
}

/// Implement only inside a signed platform helper. Core owns the authorization.
pub trait InstallPlatform {
    /// Invoke the action synchronously at most once under the live Core request,
    /// paired requester policy, enrollment and operator guard for this plan.
    /// On contention or lost authority, leave it uncalled.
    fn with_live_authority(&self, attempt: InstallAttempt<'_>, action: &mut dyn FnMut());
    /// Read independent platform evidence using only the destination and package selectors.
    /// Return None only for confirmed absence with no unsettled prior effect.
    fn inventory(
        &self,
        destination: &TargetLabel,
        privileges: InstallPrivileges,
        package: &TargetLabel,
        dependencies: &[&TargetLabel],
        deadline: Instant,
    ) -> Result<Option<InstalledInventory>, InstallFailure>;
    /// Resolve and stage immutable artifacts without locking the destination.
    fn stage(&self, approved: &InstallPlan) -> Result<Box<dyn StagedInstall + '_>, InstallFailure>;
}

#[derive(Clone, Copy)]
pub enum InstallFailure {
    Denied,
    Unavailable,
    Unknown,
}

impl From<InstallFailure> for NativeStatus {
    fn from(failure: InstallFailure) -> Self {
        match failure {
            InstallFailure::Denied => Self::Denied,
            InstallFailure::Unavailable => Self::Unavailable,
            InstallFailure::Unknown => Self::Unknown,
        }
    }
}

pub trait StagedInstall {
    /// Derive the plan from authenticated immutable handles retained by this stage.
    fn plan(&self) -> &InstallPlan;
    /// Open the native consent surface and return before waiting for the operator.
    fn begin_consent(&mut self) -> Result<(), InstallFailure>;
    fn wait_for_consent(&mut self, deadline: Instant) -> Result<(), InstallFailure>;
    /// Lock the native destination and inventory against all requests, including
    /// other operators. Scope the guard to the effect and its independent readback.
    fn try_lock(&mut self) -> Result<Box<dyn LockedInstall + '_>, InstallFailure>;
}

pub trait LockedInstall {
    /// Reread the resolved transaction under the destination lock, including the
    /// exact handles the native installer will use without another resolution.
    fn current_plan(&self) -> Result<InstallPlan, InstallFailure>;
    /// Start the fixed transaction with the retained consent and staged handles.
    /// Return Unknown if the call may have crossed the native effect boundary,
    /// and keep the destination indeterminate while the effect may still run.
    fn start(&mut self) -> Result<(), InstallFailure>;
    /// Wait without the authority guard. Success means the native operation has
    /// settled. The readback establishes the outcome. If it may still be running
    /// on return, keep that destination indeterminate for probes.
    fn settle(&mut self, deadline: Instant) -> Result<(), InstallFailure>;
}

struct Execution<'a> {
    peer: &'a dyn InstallPeer,
    platform: &'a dyn InstallPlatform,
    attempt: InstallAttempt<'a>,
}

pub struct WaitingInstall<'a> {
    execution: Execution<'a>,
    staged: Box<dyn StagedInstall + 'a>,
    waiter: WaitingNativeExecutor,
    protection: Protection,
}

impl<'a> Execution<'a> {
    fn prepare(self) -> ControlFlow<NativeStatus, (NativeRelease, WaitingInstall<'a>)> {
        let staged = match self.prepare_stage() {
            Ok(staged) => staged,
            Err(status) => return Break(status),
        };
        let protection = Protection {
            deadline: self.attempt.deadline,
            cancelled: self.attempt.cancelled.clone(),
            retired: self.attempt.generation_retired.clone(),
            #[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
            console: None,
        };
        let (release, waiter) = protection.rendezvous();
        Continue((
            release,
            WaitingInstall {
                execution: self,
                staged,
                waiter,
                protection,
            },
        ))
    }

    fn prepare_stage(&self) -> Result<Box<dyn StagedInstall + 'a>, NativeStatus> {
        self.validate()?;
        let approved = self.attempt.approved;
        match self.probe()? {
            Observation::Present(_) => return Err(NativeStatus::Verified),
            Observation::Unknown => return Err(NativeStatus::Unknown),
            Observation::Absent => {}
        }
        let mut staged = self.platform.stage(approved)?;
        if !approved.permits(staged.plan()) {
            return Err(NativeStatus::Denied);
        }
        self.authorized(|| staged.begin_consent())??;
        staged.wait_for_consent(self.attempt.deadline)?;
        self.authorized(|| ())?;
        Ok(staged)
    }

    fn observe(&self) -> Observation {
        self.validate()
            .and_then(|()| self.probe())
            .unwrap_or(Observation::Unknown)
    }

    fn validate(&self) -> Result<(), InstallFailure> {
        let attempt = self.attempt;
        if attempt.paired_requester.is_empty()
            || attempt.operator.binding() != &attempt.approved.binding
            || attempt.approved.binding.identity().is_none()
            || !attempt.approved.permits(attempt.approved)
        {
            return Err(InstallFailure::Denied);
        }
        Ok(())
    }

    fn probe(&self) -> Result<Observation, InstallFailure> {
        let approved = self.attempt.approved;
        self.authorized(|| ())?;
        let dependencies: Vec<_> = approved
            .dependencies
            .iter()
            .map(|item| &item.name)
            .collect();
        let inventory = self.platform.inventory(
            &approved.destination,
            approved.privileges,
            &approved.package.name,
            &dependencies,
            self.attempt.deadline,
        );
        self.authorized(|| match inventory {
            Ok(None) => Observation::Absent,
            Ok(Some(inventory)) => approved
                .clone()
                .installed_proof(&inventory)
                .map_or(Observation::Unknown, Observation::Present),
            Err(_) => Observation::Unknown,
        })
    }

    fn check(&self) -> Result<(), InstallFailure> {
        let attempt = self.attempt;
        let live = || {
            !attempt.cancelled.is_cancelled()
                && !attempt.generation_retired.is_cancelled()
                && Instant::now() < attempt.deadline
        };
        if !live() {
            return Err(InstallFailure::Denied);
        }
        if !self.peer.current(attempt.operator) {
            return Err(InstallFailure::Unavailable);
        }
        if !live() {
            return Err(InstallFailure::Denied);
        }
        Ok(())
    }

    fn authorized<T>(&self, action: impl FnOnce() -> T) -> Result<T, InstallFailure> {
        let mut action = Some(action);
        let mut result = Err(InstallFailure::Denied);
        self.platform.with_live_authority(self.attempt, &mut || {
            if let Some(action) = action.take() {
                result = self.check().map(|()| action());
            }
        });
        result
    }
}

impl WaitingInstall<'_> {
    /// Consume the waiter on the helper worker. The lock starts after both waits.
    pub fn run(self) -> NativeStatus {
        let Self {
            mut execution,
            mut staged,
            waiter,
            protection,
        } = self;
        let Some(window) = waiter.wait_while_current(protection.deadline, Some(&protection)) else {
            return NativeStatus::Denied;
        };
        execution.attempt.deadline = window.deadline;
        match Self::commit(&execution, staged.as_mut()) {
            Ok(status) => status,
            Err(failure) => failure.into(),
        }
    }

    fn commit(
        execution: &Execution<'_>,
        staged: &mut dyn StagedInstall,
    ) -> Result<NativeStatus, InstallFailure> {
        execution.authorized(|| ())?;
        let mut locked = staged.try_lock()?;
        match execution.probe()? {
            Observation::Present(_) => return Ok(NativeStatus::Verified),
            Observation::Unknown => return Ok(NativeStatus::Unknown),
            Observation::Absent => {}
        }
        let approved = execution.attempt.approved;
        if !approved.permits(&locked.current_plan()?) {
            return Err(InstallFailure::Denied);
        }
        execution.authorized(|| locked.start())??;
        locked
            .settle(execution.attempt.deadline)
            .map_err(|_| InstallFailure::Unknown)?;
        Ok(match execution.probe() {
            Ok(Observation::Present(_)) => NativeStatus::Verified,
            _ => NativeStatus::Unknown,
        })
    }
}

#[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
mod local_debian;
#[cfg(all(target_os = "linux", feature = "local-shell-auth"))]
pub use local_debian::LocalInstallConsent;

#[cfg(test)]
mod tests;
