use super::{Active, Inner, ProviderState, State, TerminalProviderRuntime};
use std::future::pending;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use tokio::sync::Notify;
use tokio::time::{self, Duration, Instant};
use tokio_util::sync::CancellationToken;

pub(super) const IDLE_STOP_WAIT: Duration = Duration::from_secs(10);

pub(super) struct GenerationActivity {
    state: Mutex<ActivityState>,
    changed: Notify,
    revoked: CancellationToken,
}

struct ActivityState {
    reservations: usize,
    idle_since: Instant,
}

/// A reservation remains active until its last owner has settled the work.
#[derive(Clone)]
pub(crate) struct GenerationWork {
    generation: u64,
    _reservation: Arc<Reservation>,
}

struct Reservation(Arc<GenerationActivity>);

impl std::fmt::Debug for GenerationWork {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GenerationWork")
            .field("generation", &self.generation)
            .finish_non_exhaustive()
    }
}

impl GenerationWork {
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

impl Drop for Reservation {
    fn drop(&mut self) {
        let mut state = self.0.state();
        state.reservations -= 1;
        if state.reservations == 0 {
            state.idle_since = Instant::now();
            self.0.changed.notify_one();
        }
    }
}

impl GenerationActivity {
    pub(super) fn new() -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(ActivityState {
                reservations: 0,
                idle_since: Instant::now(),
            }),
            changed: Notify::new(),
            revoked: CancellationToken::new(),
        })
    }

    fn state(&self) -> MutexGuard<'_, ActivityState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn reserve(self: &Arc<Self>, generation: u64) -> GenerationWork {
        let mut state = self.state();
        state.reservations += 1;
        if state.reservations == 1 {
            self.changed.notify_one();
        }
        GenerationWork {
            generation,
            _reservation: Arc::new(Reservation(self.clone())),
        }
    }

    pub(super) fn reset(&self) {
        self.state().idle_since = Instant::now();
        self.changed.notify_one();
    }

    pub(super) fn revoke(&self) {
        self.revoked.cancel();
    }

    fn deadline(&self, timeout: u32) -> Option<Instant> {
        let state = self.state();
        (state.reservations == 0 && timeout != 0)
            .then(|| state.idle_since + Duration::from_secs(timeout.into()))
    }
}

impl TerminalProviderRuntime {
    pub(crate) fn update_idle_timeout(&self, seconds: u32) {
        self.inner.state().update_idle_timeout(seconds);
    }
}

impl State {
    pub(super) fn update_idle_timeout(&mut self, seconds: u32) {
        if self.idle_timeout_seconds != seconds {
            self.idle_timeout_seconds = seconds;
            if let Some(active) = &self.active {
                active.activity.reset();
            }
        }
    }
}

pub(super) fn monitor(inner: &Arc<Inner>, active: &Active) {
    active.activity.reset();
    tokio::spawn(observe(
        Arc::downgrade(inner),
        active.generation,
        active.activity.clone(),
        active.stop.clone(),
    ));
}

async fn observe(
    inner: Weak<Inner>,
    generation: u64,
    activity: Arc<GenerationActivity>,
    stop: CancellationToken,
) {
    loop {
        let Some(runtime) = inner.upgrade() else {
            return;
        };
        let current_deadline = deadline(&runtime, &runtime.state(), generation, &activity);
        drop(runtime);
        tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = activity.revoked.cancelled() => return,
            _ = activity.changed.notified() => continue,
            _ = wait_until(current_deadline) => {}
        }

        let Some(runtime) = inner.upgrade() else {
            return;
        };
        // Reconciliation can hold this gate while awaiting an older generation.
        let _gate = tokio::select! {
            biased;
            _ = stop.cancelled() => return,
            _ = activity.revoked.cancelled() => return,
            gate = runtime.reconcile_gate.lock() => gate,
        };
        let mut state = runtime.state();
        if !deadline(&runtime, &state, generation, &activity)
            .is_some_and(|deadline| deadline <= Instant::now())
        {
            continue;
        }
        if runtime.provider.transition(ProviderState::Stopping).is_ok() {
            state.idle_stopping = true;
            stop.cancel();
        }
        return;
    }
}

fn deadline(
    inner: &Inner,
    state: &State,
    generation: u64,
    activity: &Arc<GenerationActivity>,
) -> Option<Instant> {
    if !state.enabled
        || state.revision_pending
        || state.candidate.is_some()
        || inner.provider.snapshot() != (ProviderState::Ready, generation)
        || !state
            .active
            .as_ref()
            .is_some_and(|active| Arc::ptr_eq(&active.activity, activity))
    {
        return None;
    }
    activity.deadline(state.idle_timeout_seconds)
}

async fn wait_until(deadline: Option<Instant>) {
    match deadline {
        Some(deadline) => time::sleep_until(deadline).await,
        None => pending().await,
    }
}
