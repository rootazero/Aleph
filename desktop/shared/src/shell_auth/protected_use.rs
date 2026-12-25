//! One-use protected operation within the existing native consent rendezvous.

use super::{
    native_rendezvous, NativeProof, NativeRelease, NativeRequest, NativeStatus, NativeTarget,
    OperatorSession, ReleaseWindow, TargetLabel, WaitingNativeExecutor,
};
use std::time::Instant;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
pub(super) struct Protection {
    pub(super) deadline: Instant,
    pub(super) cancelled: CancellationToken,
    pub(super) retired: CancellationToken,
    #[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
    pub(super) console: Option<std::sync::Arc<dyn Fn() -> bool + Send + Sync>>,
}

impl Protection {
    pub(super) fn rendezvous(&self) -> (NativeRelease, WaitingNativeExecutor) {
        let (mut release, waiter) = native_rendezvous();
        release.protection = Some(self.clone());
        (release, waiter)
    }

    pub(super) fn current(&self) -> bool {
        Instant::now() < self.deadline
            && !self.cancelled.is_cancelled()
            && !self.retired.is_cancelled()
            && self.host_current()
    }

    fn host_current(&self) -> bool {
        #[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
        if let Some(current) = &self.console {
            return current();
        }
        true
    }
}

pub struct WaitingProtectedOperation {
    target: NativeTarget,
    operator: OperatorSession,
    protection: Protection,
    waiter: WaitingNativeExecutor,
}

pub struct ReleasedProtectedOperation {
    pub(super) target: NativeTarget,
    pub(super) operator: OperatorSession,
    pub(super) protection: Protection,
    released_at: Instant,
}

/// Fresh reauthentication returned by the OS broker for one configured key.
pub struct ProtectedKeyAuthentication<'a> {
    pub operator: &'a OperatorSession,
    pub purpose: &'a TargetLabel,
    pub reauthenticated_at: Instant,
}

/// The OS broker reports completed use by the protected consumer.
/// This carries no key or output.
pub struct ProtectedKeyReadback<'a> {
    pub operator: &'a OperatorSession,
    pub purpose: &'a TargetLabel,
    pub used_at: Instant,
    pub plaintext_fallback: bool,
}

pub struct VerifiedKeyUse {
    target: NativeTarget,
    protection: Protection,
}

impl NativeTarget {
    /// Use inside the authenticated host after local consent, with the exact
    /// target resolved by that host's requester policy. For Unlock, only the
    /// configured consumer's purpose may be resolved into a target.
    pub fn protected_rendezvous(
        &self,
        operator: &OperatorSession,
        deadline: Instant,
        cancelled: CancellationToken,
        retired: CancellationToken,
    ) -> Result<(NativeRelease, WaitingProtectedOperation), NativeStatus> {
        let protection = Protection {
            deadline,
            cancelled,
            retired,
            #[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
            console: None,
        };
        if !protection.current()
            || &self.binding != operator.binding()
            || self.binding.identity().is_none()
            || matches!(self.operation, NativeRequest::Install(_))
            || !self.valid()
        {
            return Err(NativeStatus::Denied);
        }
        let (release, waiter) = protection.rendezvous();
        Ok((
            release,
            WaitingProtectedOperation {
                target: self.clone(),
                operator: operator.clone(),
                protection,
                waiter,
            },
        ))
    }
}

impl WaitingProtectedOperation {
    #[cfg(all(target_os = "macos", feature = "local-shell-auth"))]
    pub(super) fn bind_console(
        &mut self,
        release: &mut NativeRelease,
        current: impl Fn() -> bool + Send + Sync + 'static,
    ) {
        self.protection.console = Some(std::sync::Arc::new(current));
        release.protection = Some(self.protection.clone());
    }

    pub fn wait(self) -> Option<ReleasedProtectedOperation> {
        let Self {
            target,
            operator,
            mut protection,
            waiter,
        } = self;
        if !protection.current() {
            return None;
        }
        let ReleaseWindow {
            released_at,
            deadline,
        } = waiter.wait_while_current(protection.deadline, Some(&protection))?;
        protection.deadline = deadline;
        protection.current().then_some(ReleasedProtectedOperation {
            target,
            operator,
            protection,
            released_at,
        })
    }
}

impl ReleasedProtectedOperation {
    /// Start the fixed key use under live authority after the OS reauthenticates
    /// the operator. Read the completed operation independently, outside the
    /// authority guard. A failed or unknown effect consumes the attempt.
    pub fn use_protected_key<'a>(
        self,
        authentication: &ProtectedKeyAuthentication<'_>,
        live_authority: impl FnOnce(&mut dyn FnMut() -> bool) -> bool,
        use_configured_key: impl FnOnce(&TargetLabel) -> bool,
        readback: impl FnOnce() -> Option<ProtectedKeyReadback<'a>>,
    ) -> Option<NativeProof> {
        let NativeRequest::Unlock { purpose } = &self.target.operation else {
            return None;
        };
        let mut started_at = None;
        if !self.protection.current()
            || authentication.operator != &self.operator
            || authentication.purpose != purpose
            || authentication.reauthenticated_at < self.released_at
            || authentication.reauthenticated_at > Instant::now()
            || !self.under_live_authority(live_authority, || {
                started_at = Some(Instant::now());
                use_configured_key(purpose)
            })
        {
            return None;
        }
        let started_at = started_at?;
        let readback = readback()?;
        (self.protection.current()
            && readback.operator == &self.operator
            && readback.purpose == purpose
            && !readback.plaintext_fallback
            && started_at <= readback.used_at
            && readback.used_at <= Instant::now())
        .then_some(NativeProof::Unlocked(VerifiedKeyUse {
            target: self.target,
            protection: self.protection,
        }))
    }

    pub(super) fn under_live_authority(
        &self,
        live_authority: impl FnOnce(&mut dyn FnMut() -> bool) -> bool,
        effect: impl FnOnce() -> bool,
    ) -> bool {
        let mut effect = Some(effect);
        let mut succeeded = false;
        let current = live_authority(&mut || {
            if !self.protection.current() {
                return false;
            }
            let Some(effect) = effect.take() else {
                return false;
            };
            succeeded = effect();
            succeeded
        });
        current && succeeded && self.protection.current()
    }
}

impl VerifiedKeyUse {
    pub(super) fn is_current(&self) -> bool {
        self.protection.current()
    }

    pub(super) fn matches(&self, target: &NativeTarget) -> bool {
        &self.target == target && self.is_current()
    }
}

#[cfg(windows)]
pub(crate) mod fixed;
