use crate::capability::computer_use::{
    ComputerUseAdmission, ComputerUseCall, ComputerUseError, ComputerUseResidual,
    ComputerUseRuntime, GenerationPin,
};
use aleph_desktop::platform::ShellAuthCapability;
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex, Weak,
};
use tokio::{
    sync::{Mutex as AsyncMutex, Notify},
    time::{Duration, Instant},
};
use tokio_util::sync::CancellationToken;

mod catalog;
pub use catalog::ShellCatalog;
mod platform;
mod transport;

pub use platform::ComputerUsePlatform;

const IDLE: Duration = Duration::from_secs(300);
const DRAIN: Duration = Duration::from_secs(10);
// Each runtime stop allows five seconds for pins, then ten for verified cleanup.
const PIN_DRAIN: Duration = Duration::from_secs(5);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputerUseIntent {
    pub enabled: bool,
    pub revision: Option<String>,
}
impl Default for ComputerUseIntent {
    fn default() -> Self {
        Self {
            enabled: true,
            revision: None,
        }
    }
}
#[derive(Clone, Debug)]
pub struct ComputerUseStatus {
    pub intent: ComputerUseIntent,
    pub active_revision: Option<String>,
    pub generation: Option<u64>,
    pub ready: bool,
    pub residual: Option<ComputerUseResidual>,
}
#[async_trait]
/// Startup owns any partially launched child until it returns. On cancellation,
/// it must settle promptly and return either a runtime to retire or an error
/// only after verifying that no child remains. Unverified cleanup must return
/// `ComputerUseError::Residual` and retain its owner until verification succeeds.
pub trait ComputerUseDriver: Send + Sync {
    #[cfg(target_os = "macos")]
    fn automation_gate(&self) -> Option<Arc<tokio::sync::RwLock<()>>> {
        None
    }
    async fn start(
        &self,
        generation: u64,
        revision: Option<&str>,
        stop: CancellationToken,
    ) -> Result<Arc<dyn ComputerUseRuntime>, ComputerUseError>;
    /// Return success only after the retained startup owner verifies cleanup.
    async fn verify_startup_cleanup(&self) -> Result<(), ComputerUseResidual> {
        Err(ComputerUseResidual {
            reason: "startup cleanup has no verified receipt".into(),
        })
    }
}
struct Active {
    generation: u64,
    runtime: Arc<dyn ComputerUseRuntime>,
    pins: Arc<AtomicUsize>,
    native_retired: CancellationToken,
}
struct State {
    intent: ComputerUseIntent,
    version: u64,
    next: u64,
    active: Option<Active>,
    residual: Option<ComputerUseResidual>,
    retired: Vec<Arc<dyn ComputerUseRuntime>>,
    idle_epoch: u64,
    startup_residual: bool,
    startup_pending: bool,
    cold_waiters: usize,
    #[cfg(target_os = "macos")]
    management: Option<CancellationToken>,
    draining: Vec<Active>,
}
pub struct ComputerUseProvider {
    driver: Arc<dyn ComputerUseDriver>,
    state: Mutex<State>,
    transition: AsyncMutex<()>,
    changed: Notify,
    pub(super) native: super::shell_auth::NativeHandoffs,
    pub(super) shell_host: Option<Arc<dyn ShellAuthCapability>>,
}
/// Explicit ownership for paired sessions; clones share a single reservation.
#[derive(Clone)]
pub struct ComputerUseSessionHold {
    _pin: Arc<Pin>,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum NativeAdmissionError {
    Busy,
    Stale,
}

impl<T> From<std::sync::TryLockError<T>> for NativeAdmissionError {
    fn from(error: std::sync::TryLockError<T>) -> Self {
        match error {
            std::sync::TryLockError::WouldBlock => Self::Busy,
            std::sync::TryLockError::Poisoned(_) => Self::Stale,
        }
    }
}

struct Pin {
    provider: Weak<ComputerUseProvider>,
    generation: u64,
    pins: Arc<AtomicUsize>,
}
impl GenerationPin for Pin {
    fn try_claim_native(&self, release: &mut dyn FnMut() -> bool) -> bool {
        let Some(provider) = self.provider.upgrade() else {
            return false;
        };
        provider
            .with_native_generation(self.generation, release)
            .unwrap_or(false)
    }

    fn claim_submission(&self, commit: &mut dyn FnMut() -> bool) -> bool {
        let Some(provider) = self.provider.upgrade() else {
            return false;
        };
        let state = provider.state.lock().unwrap();
        state.intent.enabled
            && !state.startup_residual
            && state.active.as_ref().is_some_and(|active| {
                active.generation == self.generation && active.runtime.is_serving()
            })
            && commit()
    }
}

impl Drop for Pin {
    fn drop(&mut self) {
        self.pins.fetch_sub(1, Ordering::SeqCst);
        if let Some(provider) = self.provider.upgrade() {
            let mut s = provider.state.lock().unwrap();
            if let Some(a) = s
                .active
                .as_mut()
                .filter(|a| a.generation == self.generation)
            {
                if a.pins.load(Ordering::SeqCst) == 0 {
                    provider.schedule_idle(&mut s);
                }
            }
            provider.changed.notify_waiters();
        }
    }
}
#[cfg(target_os = "macos")]
pub(super) struct ColdManagement {
    provider: Arc<ComputerUseProvider>,
    pub(super) generation: u64,
    pub(super) retired: CancellationToken,
    pub(super) automation: Arc<tokio::sync::RwLock<()>>,
}
#[cfg(target_os = "macos")]
impl ColdManagement {
    pub(super) fn claim(&self, commit: &mut dyn FnMut() -> bool) -> bool {
        let Ok(s) = self.provider.state.try_lock() else {
            return false;
        };
        s.next == self.generation && !self.retired.is_cancelled() && s.can_manage_cold() && commit()
    }
}
#[cfg(target_os = "macos")]
impl Drop for ColdManagement {
    fn drop(&mut self) {
        self.retired.cancel();
    }
}
#[cfg(target_os = "macos")]
impl State {
    fn can_manage_cold(&self) -> bool {
        self.intent.enabled
            && self.active.is_none()
            && !self.startup_pending
            && !self.startup_residual
            && self.residual.is_none()
            && self.retired.is_empty()
            && self.draining.is_empty()
            && self.cold_waiters == 0
    }
    fn retire_management(&mut self) {
        if let Some(retired) = self.management.take() {
            retired.cancel();
        }
    }
}
struct ColdInterest(Arc<ComputerUseProvider>);
impl Drop for ColdInterest {
    fn drop(&mut self) {
        let mut s = self.0.state.lock().unwrap();
        s.cold_waiters -= 1;
        if s.cold_waiters == 0 && s.active.is_none() {
            s.version += 1;
            self.0.changed.notify_waiters();
        }
    }
}
impl ComputerUseProvider {
    pub fn bundled(server: std::path::PathBuf, intent: ComputerUseIntent) -> Self {
        Self::new(Arc::new(transport::CompanionDriver::new(server)), intent)
    }
    /// Attach the verified local helper adapter during trusted host assembly.
    pub fn bundled_with_shell_auth(
        server: std::path::PathBuf,
        intent: ComputerUseIntent,
        host: Arc<dyn ShellAuthCapability>,
    ) -> Self {
        let mut provider = Self::bundled(server, intent);
        provider.shell_host = Some(ShellCatalog::from_private_host(host));
        provider
    }

    pub fn new(driver: Arc<dyn ComputerUseDriver>, intent: ComputerUseIntent) -> Self {
        Self {
            driver,
            state: Mutex::new(State {
                intent,
                version: 0,
                next: 0,
                active: None,
                residual: None,
                retired: Vec::new(),
                idle_epoch: 0,
                startup_residual: false,
                startup_pending: false,
                cold_waiters: 0,
                #[cfg(target_os = "macos")]
                management: None,
                draining: Vec::new(),
            }),
            transition: AsyncMutex::new(()),
            changed: Notify::new(),
            native: super::shell_auth::NativeHandoffs::default(),
            shell_host: None,
        }
    }
    pub fn snapshot(&self) -> ComputerUseStatus {
        let s = self.state.lock().unwrap();
        ComputerUseStatus {
            intent: s.intent.clone(),
            active_revision: s.active.as_ref().map(|a| a.runtime.revision().to_owned()),
            generation: s.active.as_ref().map(|a| a.generation),
            ready: s.intent.enabled
                && !s.startup_residual
                && s.active
                    .as_ref()
                    .is_some_and(|active| active.runtime.is_serving()),
            residual: s.residual.clone(),
        }
    }
    fn schedule_idle(self: &Arc<Self>, s: &mut State) {
        s.idle_epoch += 1;
        let epoch = s.idle_epoch;
        let weak = Arc::downgrade(self);
        tokio::spawn(async move {
            tokio::time::sleep(IDLE).await;
            if let Some(p) = weak.upgrade() {
                let _guard = p.transition.lock().await;
                let runtime = {
                    let mut s = p.state.lock().unwrap();
                    if s.idle_epoch != epoch
                        || !s
                            .active
                            .as_ref()
                            .is_some_and(|a| a.pins.load(Ordering::SeqCst) == 0)
                    {
                        return;
                    }
                    let a = s.active.take().unwrap();
                    s.retired.push(a.runtime.clone());
                    a.runtime
                };
                let _ = p.reap(runtime).await;
            }
        });
    }
    async fn reap(&self, runtime: Arc<dyn ComputerUseRuntime>) -> Result<(), ComputerUseError> {
        self.reap_at(runtime, Instant::now() + DRAIN).await
    }
    async fn reap_at(
        &self,
        runtime: Arc<dyn ComputerUseRuntime>,
        deadline: Instant,
    ) -> Result<(), ComputerUseError> {
        let result = tokio::time::timeout_at(deadline, runtime.retire(deadline))
            .await
            .unwrap_or_else(|_| {
                Err(ComputerUseResidual {
                    reason: "retirement deadline elapsed".into(),
                })
            });
        let mut s = self.state.lock().unwrap();
        match result {
            Ok(()) => {
                s.retired.retain(|r| !Arc::ptr_eq(r, &runtime));
                if s.retired.is_empty() && !s.startup_residual {
                    s.residual = None;
                }
                Ok(())
            }
            Err(residual) => {
                if !s.retired.iter().any(|r| Arc::ptr_eq(r, &runtime)) {
                    s.retired.push(runtime);
                }
                s.residual = Some(residual.clone());
                Err(ComputerUseError::Unavailable(residual.to_string()))
            }
        }
    }
    pub async fn reconcile(
        self: &Arc<Self>,
        intent: ComputerUseIntent,
    ) -> Result<(), ComputerUseError> {
        let version = {
            let mut s = self.state.lock().unwrap();
            if !intent.enabled {
                if let Some(active) = s.active.take() {
                    active.native_retired.cancel();
                    s.draining.push(active);
                }
            }
            #[cfg(target_os = "macos")]
            s.retire_management();
            s.intent = intent;
            s.version += 1;
            self.changed.notify_one();
            s.version
        };
        self.run_owned(version, false).await
    }
    async fn run_owned(
        self: &Arc<Self>,
        version: u64,
        start_cold: bool,
    ) -> Result<(), ComputerUseError> {
        let p = self.clone();
        tokio::spawn(async move {
            let result = p.apply(version, start_cold).await;
            crate::gateway::execution_engine::shell_native::guided_changed();
            result
        })
        .await
        .map_err(|e| ComputerUseError::Unavailable(e.to_string()))?
    }
    async fn apply(
        self: &Arc<Self>,
        version: u64,
        start_cold: bool,
    ) -> Result<(), ComputerUseError> {
        let _guard = self.transition.lock().await;
        // Mandatory cleanup survives newer desired-state versions.
        let (retired, draining, pending) = {
            let mut s = self.state.lock().unwrap();
            if s.active
                .as_ref()
                .is_some_and(|active| !active.runtime.is_serving())
            {
                let active = s.active.take().expect("unhealthy active runtime");
                active.native_retired.cancel();
                s.draining.push(active);
            }
            (
                s.retired.clone(),
                std::mem::take(&mut s.draining),
                s.startup_pending,
            )
        };
        let mut failures = Vec::new();
        for active in draining {
            let cutoff = Instant::now() + PIN_DRAIN;
            while active.pins.load(Ordering::SeqCst) > 0 && Instant::now() < cutoff {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if let Err(error) = self.reap(active.runtime).await {
                failures.push(error.to_string());
            }
        }
        for runtime in retired {
            if let Err(error) = self.reap(runtime).await {
                failures.push(error.to_string());
            }
        }
        if pending {
            failures.push("startup cleanup task still pending".into());
        } else if self.state.lock().unwrap().startup_residual {
            match tokio::time::timeout(DRAIN, self.driver.verify_startup_cleanup()).await {
                Ok(Ok(())) => {
                    let mut s = self.state.lock().unwrap();
                    s.startup_residual = false;
                    if s.retired.is_empty() {
                        s.residual = None;
                    }
                }
                result => {
                    failures.push(match result {
                        Ok(Err(error)) => error.to_string(),
                        Err(_) => "startup cleanup verification deadline elapsed".into(),
                        Ok(Ok(())) => unreachable!(),
                    });
                }
            }
        }
        if !failures.is_empty() {
            let residual = ComputerUseResidual {
                reason: failures.join("; "),
            };
            self.state.lock().unwrap().residual = Some(residual.clone());
            return Err(ComputerUseError::Residual(residual));
        }
        let intent = {
            let s = self.state.lock().unwrap();
            if s.version != version {
                return Ok(());
            }
            s.intent.clone()
        };
        if intent.enabled && !start_cold && self.state.lock().unwrap().active.is_none() {
            return Ok(());
        }
        let candidate = if intent.enabled {
            let unchanged = {
                let s = self.state.lock().unwrap();
                s.active.as_ref().is_some_and(|a| {
                    intent
                        .revision
                        .as_deref()
                        .is_none_or(|r| a.runtime.revision() == r)
                })
            };
            if unchanged {
                return Ok(());
            }
            let generation = {
                let mut s = self.state.lock().unwrap();
                s.next = s
                    .next
                    .checked_add(1)
                    .ok_or_else(|| ComputerUseError::Unavailable("generation exhausted".into()))?;
                s.next
            };
            let stop = CancellationToken::new();
            let driver = self.driver.clone();
            let revision = intent.revision.clone();
            let start_stop = stop.clone();
            let mut start = tokio::spawn(async move {
                driver
                    .start(generation, revision.as_deref(), start_stop)
                    .await
            });
            let mut stop_deadline = None;
            let runtime = loop {
                let changed = self.changed.notified();
                if self.state.lock().unwrap().version != version && stop_deadline.is_none() {
                    stop.cancel();
                    stop_deadline = Some(Instant::now() + DRAIN);
                }
                tokio::select! {
                    result = &mut start => match result.unwrap_or_else(|error| Err(ComputerUseError::Residual(ComputerUseResidual { reason: error.to_string() }))) {
                        Ok(runtime) => break runtime,
                        Err(ComputerUseError::Residual(residual)) => {
                            let mut s = self.state.lock().unwrap();
                            s.startup_residual = true;
                            s.residual = Some(residual.clone());
                            return Err(ComputerUseError::Residual(residual));
                        }
                        Err(error) => return Err(error),
                    },
                    _ = async {
                        match stop_deadline {
                            Some(deadline) => tokio::time::sleep_until(deadline).await,
                            None => std::future::pending().await,
                        }
                    } => {
                        let residual = ComputerUseResidual { reason: "cancelled startup did not settle before deadline".into() };
                        {
                            let mut s = self.state.lock().unwrap();
                            s.startup_pending = true;
                            s.startup_residual = true;
                            s.residual = Some(residual.clone());
                        }
                        let p = self.clone();
                        tokio::spawn(async move {
                            let result = start.await;
                            if let Ok(Ok(runtime)) = result {
                                let _ = p.reap(runtime).await;
                                let mut s = p.state.lock().unwrap();
                                s.startup_residual = false;
                                if s.retired.is_empty() { s.residual = None; }
                            }
                            p.state.lock().unwrap().startup_pending = false;
                        });
                        return Err(ComputerUseError::Residual(residual));
                    }
                    _ = changed => {},
                }
            };
            Some((generation, runtime))
        } else {
            None
        };
        let stale = self.state.lock().unwrap().version != version;
        if stale {
            if let Some((_, c)) = candidate {
                return self.reap(c).await;
            }
            return Ok(());
        }
        let old = {
            let mut s = self.state.lock().unwrap();
            // Desired changes and withdrawal share the admission boundary.
            if s.version != version {
                None
            } else {
                let old = s.active.take();
                if let Some(a) = &old {
                    a.native_retired.cancel();
                    s.retired.push(a.runtime.clone());
                }
                old
            }
        };
        if let Some(old) = old {
            // Claims are fenced before the bounded drain and verified retirement.
            // Existing calls own their runtime pin independently.
            let deadline = Instant::now() + PIN_DRAIN;
            while old.pins.load(Ordering::SeqCst) > 0 && Instant::now() < deadline {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
            if let Err(e) = self.reap(old.runtime).await {
                if let Some((_, c)) = candidate {
                    let _ = self.reap(c).await;
                }
                return Err(e);
            }
        }
        if let Some((generation, runtime)) = candidate {
            let publish = {
                let mut s = self.state.lock().unwrap();
                if s.version != version {
                    false
                } else {
                    s.active = Some(Active {
                        generation,
                        runtime: runtime.clone(),
                        pins: Arc::new(AtomicUsize::new(0)),
                        native_retired: CancellationToken::new(),
                    });
                    self.schedule_idle(&mut s);
                    true
                }
            };
            if !publish {
                return self.reap(runtime).await;
            }
        }
        Ok(())
    }
    pub async fn shutdown(self: &Arc<Self>) -> Result<(), ComputerUseError> {
        let revision = self.snapshot().intent.revision;
        self.reconcile(ComputerUseIntent {
            enabled: false,
            revision,
        })
        .await
    }
    #[cfg(target_os = "macos")]
    pub(super) fn cold_management(self: &Arc<Self>) -> Option<ColdManagement> {
        let automation = self.driver.automation_gate()?;
        let _transition = self.transition.try_lock().ok()?;
        let mut s = self.state.lock().unwrap();
        if self.shell_host.is_some()
            || !s.can_manage_cold()
            || s.management
                .as_ref()
                .is_some_and(|token| !token.is_cancelled())
        {
            return None;
        }
        s.next = s.next.checked_add(1)?;
        let retired = CancellationToken::new();
        s.management = Some(retired.clone());
        Some(ColdManagement {
            provider: Arc::clone(self),
            automation,
            generation: s.next,
            retired,
        })
    }

    pub(super) fn with_native_generation<T>(
        &self,
        generation: u64,
        publish: impl FnOnce() -> T,
    ) -> Result<T, NativeAdmissionError> {
        let state = self.state.try_lock()?;
        if state.intent.enabled
            && !state.startup_residual
            && state.active.as_ref().is_some_and(|active| {
                active.generation == generation && active.runtime.is_native_serving()
            })
        {
            Ok(publish())
        } else {
            Err(NativeAdmissionError::Stale)
        }
    }

    pub(super) fn native_retirement(&self, generation: u64) -> Option<CancellationToken> {
        let state = self.state.lock().unwrap();
        state
            .active
            .as_ref()
            .filter(|active| {
                state.intent.enabled
                    && !state.startup_residual
                    && active.generation == generation
                    && active.runtime.is_serving()
            })
            .map(|active| active.native_retired.clone())
    }

    /// Reserve an already eligible runtime without starting a cold provider.
    pub fn try_acquire_ready(self: &Arc<Self>) -> Option<ComputerUseCall> {
        let mut s = self.state.lock().unwrap();
        if !s.intent.enabled || s.startup_residual {
            return None;
        }
        let a = s
            .active
            .as_mut()
            .filter(|active| active.runtime.is_serving())?;
        a.pins.fetch_add(1, Ordering::SeqCst);
        let generation = a.generation;
        let runtime = a.runtime.clone();
        let pins = a.pins.clone();
        s.idle_epoch += 1;
        let pin = Arc::new(Pin {
            provider: Arc::downgrade(self),
            generation,
            pins,
        });
        Some(ComputerUseCall::with_pin(generation, runtime, pin))
    }
    pub fn hold_session(
        self: &Arc<Self>,
        generation: u64,
    ) -> Result<ComputerUseSessionHold, ComputerUseError> {
        let mut s = self.state.lock().unwrap();
        if !s.intent.enabled {
            return Err(ComputerUseError::Disabled);
        }
        if s.startup_residual {
            return Err(ComputerUseError::Residual(s.residual.clone().unwrap()));
        }
        let a = s
            .active
            .as_mut()
            .filter(|a| a.generation == generation && a.runtime.is_serving())
            .ok_or_else(|| ComputerUseError::Unavailable("stale generation".into()))?;
        a.pins.fetch_add(1, Ordering::SeqCst);
        let pins = a.pins.clone();
        s.idle_epoch += 1;
        Ok(ComputerUseSessionHold {
            _pin: Arc::new(Pin {
                provider: Arc::downgrade(self),
                generation,
                pins,
            }),
        })
    }
}
#[async_trait]
impl ComputerUseAdmission for ComputerUseProvider {
    fn try_acquire_ready(self: Arc<Self>) -> Option<ComputerUseCall> {
        ComputerUseProvider::try_acquire_ready(&self)
    }

    async fn acquire(
        self: Arc<Self>,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<ComputerUseCall, ComputerUseError> {
        {
            let mut state = self.state.lock().unwrap();
            #[cfg(target_os = "macos")]
            state.retire_management();
            state.cold_waiters += 1;
        }
        let _interest = ColdInterest(self.clone());
        let work = async {
            loop {
                let version = {
                    let mut s = self.state.lock().unwrap();
                    if !s.intent.enabled {
                        return Err(ComputerUseError::Disabled);
                    }
                    if s.startup_residual {
                        return Err(ComputerUseError::Residual(s.residual.clone().unwrap()));
                    }
                    if let Some(a) = s
                        .active
                        .as_mut()
                        .filter(|active| active.runtime.is_serving())
                    {
                        a.pins.fetch_add(1, Ordering::SeqCst);
                        let pins = a.pins.clone();
                        let generation = a.generation;
                        let runtime = a.runtime.clone();
                        s.idle_epoch += 1;
                        let pin = Arc::new(Pin {
                            provider: Arc::downgrade(&self),
                            generation,
                            pins,
                        });
                        return Ok(ComputerUseCall::with_pin(generation, runtime, pin));
                    }
                    s.version
                };
                self.run_owned(version, true).await?;
            }
        };
        tokio::select! { biased;
            _ = cancel.cancelled() => Err(ComputerUseError::Cancelled),
            _ = tokio::time::sleep_until(deadline) => Err(ComputerUseError::Unavailable("admission deadline elapsed".into())),
            result = work => result,
        }
    }
}
#[cfg(test)]
#[path = "provider/tests.rs"]
mod tests;
