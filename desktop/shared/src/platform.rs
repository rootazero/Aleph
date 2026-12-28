//! Platform aggregator trait.

use std::sync::Arc;

use crate::shell_auth::{
    NativeRelease, NativeRequest, NativeStatus, NativeTarget, Observation, OperatorSession,
};
use tokio::sync::OwnedRwLockWriteGuard;
use tokio_util::sync::CancellationToken;

use crate::traits::{
    AccessibilityCapability, AutomationCapability, MediaCapability, PermissionCapability,
    PimCapability, PowerCapability, ScreenCapability, SystemCapability,
};

/// Cross-platform escape abort interface.
///
/// Allows the user to press Escape to abort AI desktop control.
pub trait EscapeAbort: Send + Sync {
    /// Start listening for Escape key presses.
    fn start(&self) -> crate::Result<()>;
    /// Stop listening and clean up.
    fn stop(&self);
    /// Check if the user has pressed Escape since the last reset.
    fn is_aborted(&self) -> bool;
    /// Advances on Escape (and monitor restart), never on a run's flag reset.
    /// `None` means stopped, unavailable, or currently aborted.
    fn abort_generation(&self) -> Option<u64> {
        None
    }
    /// Reset the abort flag (prepare for next action).
    fn reset(&self);
}

/// The generation-spanning guard for a trusted consent surface.
/// Retain it until the surface and any private observations are gone.
pub type ShellConsentIsolation = Arc<OwnedRwLockWriteGuard<()>>;

/// The native UI owner keeps this lease until the OS reports that its surface
/// has closed. Cancellation requests dismissal without releasing isolation.
pub struct EnrollmentSurface {
    _isolation: ShellConsentIsolation,
    link: CancellationToken,
    generation: CancellationToken,
    deadline: std::time::Instant,
}

impl EnrollmentSurface {
    pub fn new(
        isolation: ShellConsentIsolation,
        link: CancellationToken,
        generation: CancellationToken,
        deadline: std::time::Instant,
    ) -> Arc<Self> {
        Arc::new(Self {
            _isolation: isolation,
            link,
            generation,
            deadline,
        })
    }

    pub async fn cancelled(&self) {
        tokio::select! {
            _ = self.link.cancelled() => {},
            _ = self.generation.cancelled() => {},
            _ = tokio::time::sleep_until(self.deadline.into()) => {},
        }
    }
}

#[cfg(test)]
mod enrollment_tests {
    use super::*;

    #[tokio::test]
    async fn enrollment_keeps_automation_blocked_until_the_platform_closes() {
        for stop in 0..3 {
            let gate = Arc::new(tokio::sync::RwLock::new(()));
            let isolation = Arc::new(gate.clone().write_owned().await);
            let link = CancellationToken::new();
            let generation = CancellationToken::new();
            let lifetime = if stop == 2 { 0 } else { 60 };
            let surface = EnrollmentSurface::new(
                isolation.clone(),
                link.clone(),
                generation.clone(),
                std::time::Instant::now() + std::time::Duration::from_secs(lifetime),
            );
            let monitor = Arc::downgrade(&surface);
            match stop {
                0 => link.cancel(),
                1 => generation.cancel(),
                _ => (),
            }
            drop(isolation);
            tokio::time::timeout(std::time::Duration::from_secs(1), surface.cancelled())
                .await
                .unwrap();
            assert!(gate.try_read().is_err());
            drop(surface);
            assert!(monitor.upgrade().is_none());
            assert!(gate.try_read().is_ok());
        }
    }
}

/// Only waiting for the result may be deferred past the protected launch.
pub type ConsentResponse = std::pin::Pin<
    Box<dyn std::future::Future<Output = Result<NativeRelease, NativeStatus>> + Send>,
>;

#[async_trait::async_trait]
pub trait ShellAuthCapability: Send + Sync {
    #[cfg(any(windows, target_os = "macos", target_os = "linux"))]
    fn install_host(&self) -> Option<&crate::shell_auth::install::fixed::InstallHost> {
        None
    }

    /// Snapshot of verified, immutable targets available to this paired requester.
    fn targets(&self, _requester: &str) -> Vec<NativeTarget> {
        Vec::new()
    }

    /// Read the result independently, without triggering another consent or effect.
    async fn observe(&self, target: &NativeTarget) -> Observation;

    /// Return only OS-verified, live interactive sessions on this execution host.
    async fn verified_sessions(&self) -> Result<Vec<OperatorSession>, NativeStatus>;

    /// Start consent synchronously inside the caller's live operator guard.
    /// Return only the response future. Retain isolation until the surface closes,
    /// even on cancellation, and authenticate the executor before returning a release.
    fn begin_consent(
        &self,
        operator: &OperatorSession,
        request: &NativeRequest,
        isolation: ShellConsentIsolation,
        cancel: CancellationToken,
        generation_retired: CancellationToken,
    ) -> ConsentResponse;

    /// Arm the verified platform owner before allowing key access on this link.
    /// Retain the surface until the exchange ends and the OS has dismissed any UI.
    fn protect_enrollment(
        &self,
        _operator: &OperatorSession,
        _connection: &str,
        _surface: Arc<EnrollmentSurface>,
    ) -> Result<(), NativeStatus> {
        Err(NativeStatus::Unavailable)
    }

    /// Guard inspection or revocation of an existing binding, even after catalog removal.
    /// This guard can never authorize creation or an execution effect.
    fn try_with_management_session(
        &self,
        _operator: &OperatorSession,
        _commit: &mut dyn FnMut() -> bool,
    ) -> bool {
        false
    }

    /// Hold the authenticated session and the exact, freshly resolved requester target
    /// through release. The waiting installer must retain the verified immutable artifacts.
    /// Return false on contention, user switch, ambiguity or unavailable proof.
    fn try_with_operator(
        &self,
        operator: &OperatorSession,
        requester: &str,
        operation: &NativeRequest,
        release: &mut dyn FnMut() -> bool,
    ) -> bool;
}

/// Aggregator that provides access to all desktop capabilities on a given platform.
///
/// Each capability returns `Option<&dyn XCapability>` because not every platform
/// supports every capability (e.g., PIM is only available on macOS currently).
///
/// # Example
///
/// ```ignore
/// async fn use_platform(platform: &dyn DesktopPlatform) {
///     if let Some(screen) = platform.screen() {
///         let windows = screen.window_list().await.unwrap();
///         println!("{} windows", windows.len());
///     }
/// }
/// ```
pub trait DesktopPlatform: Send + Sync {
    /// Human-readable platform name (e.g., "macOS", "Windows", "Linux").
    fn platform_name(&self) -> &str;

    /// Screen perception and input automation, if available.
    fn screen(&self) -> Option<&dyn ScreenCapability>;

    /// Personal information management (Notes, Calendar, Reminders, Contacts), if available.
    fn pim(&self) -> Option<&dyn PimCapability>;

    /// System-level operations (apps, clipboard, notifications), if available.
    fn system(&self) -> Option<&dyn SystemCapability>;

    /// Automation scripting and Shortcuts, if available.
    fn automation(&self) -> Option<&dyn AutomationCapability>;

    /// TCC permission detection and request, if available.
    fn permission(&self) -> Option<&dyn PermissionCapability>;

    /// Media capture (camera, audio devices), if available.
    fn media(&self) -> Option<&dyn MediaCapability>;

    /// Accessibility (AX) tree queries, if available.
    ///
    /// macOS (Swift bridge), Windows (UI Automation) and Linux (AT-SPI2) all
    /// implement this. A platform returns `None` only when its accessibility
    /// bus is unreachable at runtime (e.g. no AT-SPI registry on a headless
    /// Linux box) — an honest absence is quieter than a capability that errors
    /// on every call.
    fn ax(&self) -> Option<&dyn AccessibilityCapability> {
        None
    }

    /// Power management — sleep inhibition, if available on this platform.
    fn power(&self) -> Option<&dyn PowerCapability> {
        None
    }

    /// Escape key abort listener, if available on this platform.
    fn escape_listener(&self) -> Option<&dyn EscapeAbort> {
        None
    }
}
