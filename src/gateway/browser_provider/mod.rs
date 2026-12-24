//! Admission and process supervision for the private browser provider.

mod artifact;
mod client;
mod driver;
mod lifecycle;
#[cfg(all(test, target_os = "linux"))]
mod tests;

pub use artifact::BrowserProviderArtifact;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::Duration;

use aleph_browser_provider_ipc::config::BrowserSystemConfig;
use aleph_browser_provider_ipc::{BulkMessage, ControlEvent, Reply, Request};
use serde::Serialize;
use tokio::sync::{broadcast, oneshot, watch};
use tokio::time::{timeout_at, Instant};

use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use crate::config::BrowserPolicyConfig;

use self::client::Client;

const STOP_BUDGET: Duration = Duration::from_secs(8);
const CONFIG_ACK_BUDGET: Duration = Duration::from_secs(3);
const IDLE_BUDGET: Duration = Duration::from_secs(5 * 60);

#[derive(Debug, Clone)]
pub struct BrowserProviderDesired {
    pub policy: BrowserPolicyConfig,
    pub settings: BrowserSystemConfig,
}

impl BrowserProviderDesired {
    pub fn from_config(config: &crate::config::Config) -> Self {
        Self {
            policy: config.policies.browser.clone(),
            settings: config.general.browser.clone(),
        }
    }

    fn same_as(&self, other: &Self) -> bool {
        self.policy == other.policy && Self::same_settings(&self.settings, &other.settings)
    }

    pub(crate) fn same_settings(before: &BrowserSystemConfig, after: &BrowserSystemConfig) -> bool {
        settings_value(before) == settings_value(after)
    }

    fn hot_change_from(&self, previous: &Self) -> bool {
        let mut before = settings_value(&previous.settings);
        let mut after = settings_value(&self.settings);
        before
            .as_object_mut()
            .expect("browser settings serialize as object")
            .remove("policy");
        after
            .as_object_mut()
            .expect("browser settings serialize as object")
            .remove("policy");
        self.policy == previous.policy && before == after
    }
}

fn settings_value(settings: &BrowserSystemConfig) -> serde_json::Value {
    serde_json::to_value(settings).expect("browser settings can be serialized")
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct BrowserProviderSnapshot {
    pub state: ProviderState,
    pub generation: u64,
    pub enabled: bool,
    pub revision: Option<String>,
    pub config_revision: u64,
    pub accepting: bool,
    pub cleanup_unconfirmed: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BrowserProviderError {
    #[error("browser provider is disabled")]
    Disabled,
    #[error("browser provider admissions are closed")]
    Unavailable,
    #[error("browser provider lease is stale")]
    StaleLease,
    #[error("browser provider is at its in-flight limit")]
    Busy,
    #[error("browser provider installation: {0}")]
    Installation(String),
    #[error("browser provider startup: {0}")]
    Startup(String),
    #[error("browser provider cleanup: {0}")]
    Cleanup(String),
    #[error("browser provider has not acknowledged the committed configuration")]
    ConfigUnconfirmed,
    #[error("browser artifact transfer: {0}")]
    Artifact(String),
    #[error("browser provider operation outcome is unknown")]
    OutcomeUnknown,
}

#[derive(Debug, Clone)]
pub struct BrowserProviderReceipt {
    /// True when the caller's persisted intent was submitted to this runtime.
    pub persisted: bool,
    pub applied: bool,
    pub snapshot: BrowserProviderSnapshot,
    pub error: Option<BrowserProviderError>,
}

#[derive(Clone)]
pub struct BrowserProviderRuntime(Arc<Inner>);

type EventSink = Arc<dyn Fn(&ControlEvent) + Send + Sync>;

struct Inner {
    server_exe: PathBuf,
    state_dir: PathBuf,
    state: Mutex<State>,
    provider: ProviderHandle,
    changes: watch::Sender<BrowserProviderSnapshot>,
    event_sink: Arc<OnceLock<EventSink>>,
}

struct State {
    desired: BrowserProviderDesired,
    config_revision: u64,
    slot: Option<Generation>,
    accepting: bool,
    closed: bool,
    cleanup_unconfirmed: bool,
    detail: Option<String>,
}

struct Generation {
    id: u64,
    result: watch::Sender<Option<Result<BrowserProviderLease, BrowserProviderError>>>,
    stop: watch::Sender<Option<Instant>>,
    client: Option<Arc<Client>>,
    revision: Option<String>,
    demand: usize,
    last_activity: Instant,
}

#[derive(Clone)]
pub struct BrowserProviderLease {
    generation: u64,
    client: Arc<Client>,
}

impl BrowserProviderLease {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn is_closed(&self) -> bool {
        self.client.is_closed()
    }

    pub(crate) async fn wait_closed(&self) {
        self.client.wait_closed().await;
    }

    /// Reliable, ordered events. Lagged receivers must revoke their generation bindings.
    pub fn subscribe_control(&self) -> broadcast::Receiver<ControlEvent> {
        self.client.subscribe_control()
    }

    pub fn subscribe_bulk(&self) -> broadcast::Receiver<BulkMessage> {
        self.client.subscribe_bulk()
    }
}

/// Keeps a generation awake for a caller-owned resource lifetime.
pub struct BrowserProviderDemand {
    runtime: Weak<Inner>,
    generation: u64,
}

impl Drop for BrowserProviderDemand {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.upgrade() {
            if let Some(slot) = runtime
                .lock()
                .slot
                .as_mut()
                .filter(|slot| slot.id == self.generation)
            {
                slot.demand -= 1;
                slot.last_activity = Instant::now();
            }
        }
    }
}

pub(crate) struct BrowserProviderApply(oneshot::Receiver<BrowserProviderReceipt>);

impl BrowserProviderApply {
    pub(crate) async fn wait(self) -> Option<BrowserProviderReceipt> {
        self.0.await.ok()
    }
}

impl BrowserProviderRuntime {
    /// Construct a passive runtime. Installation discovery and worker startup are deferred.
    pub fn new(server_exe: PathBuf, state_dir: PathBuf, desired: BrowserProviderDesired) -> Self {
        let provider = ProviderHandle::new(ProviderLifecycle::new(
            ProviderId::new("browser").expect("fixed nonempty provider ID"),
            ProviderTransport::Bridge,
        ));
        provider
            .transition(desired_state(&desired))
            .expect("initial browser provider transition");
        let state = State {
            desired,
            config_revision: 1,
            slot: None,
            accepting: false,
            closed: false,
            cleanup_unconfirmed: false,
            detail: None,
        };
        let changes = watch::channel(state.snapshot(&provider)).0;
        Self(Arc::new(Inner {
            server_exe,
            state_dir,
            state: Mutex::new(state),
            provider,
            changes,
            event_sink: Arc::new(OnceLock::new()),
        }))
    }

    /// Install the synchronous control-event sink once. The sink runs on the
    /// control reader before broadcast and subsequent replies, without a runtime
    /// lock. The sink must return promptly and must not call the runtime.
    pub fn set_event_sink(&self, sink: Arc<dyn Fn(&ControlEvent) + Send + Sync>) -> bool {
        self.0.event_sink.set(sink).is_ok()
    }

    pub fn snapshot(&self) -> BrowserProviderSnapshot {
        self.0.lock().snapshot(&self.0.provider)
    }

    pub fn subscribe(&self) -> watch::Receiver<BrowserProviderSnapshot> {
        self.0.changes.subscribe()
    }

    pub(crate) fn provider_handle(&self) -> ProviderHandle {
        self.0.provider.clone()
    }

    pub fn desired(&self) -> BrowserProviderDesired {
        self.0.lock().desired.clone()
    }

    pub fn ready_lease_if_available(&self) -> Option<BrowserProviderLease> {
        let state = self.0.lock();
        if state.accepting {
            state.lease()
        } else {
            None
        }
    }

    /// Recover verifiable evidence from a previous Core instance without starting a worker.
    pub async fn recover(&self) -> Result<(), BrowserProviderError> {
        self.recover_before(Instant::now() + STOP_BUDGET).await
    }

    async fn recover_before(&self, deadline: Instant) -> Result<(), BrowserProviderError> {
        let runtime = self.clone();
        tokio::task::spawn_blocking(move || {
            let mut state = runtime.0.lock();
            if state.slot.is_some() {
                return Err(BrowserProviderError::Unavailable);
            }
            let result = lifecycle::recover(&runtime.0.state_dir, deadline);
            state.cleanup_unconfirmed = result.is_err();
            state.detail = result.as_ref().err().map(ToString::to_string);
            if result.is_ok() {
                runtime.0.set_idle_state(&state);
            }
            runtime.0.publish(&state);
            result
        })
        .await
        .map_err(|error| BrowserProviderError::Cleanup(error.to_string()))?
    }

    pub async fn ensure_ready(&self) -> Result<BrowserProviderLease, BrowserProviderError> {
        let mut result = {
            let mut state = self.0.lock();
            if state.closed {
                return Err(BrowserProviderError::Unavailable);
            }
            if !state.desired.policy.enabled {
                return Err(BrowserProviderError::Disabled);
            }
            if state.cleanup_unconfirmed {
                return Err(state.unavailable());
            }
            if let Some(slot) = &state.slot {
                if state.accepting {
                    return state.lease().ok_or(BrowserProviderError::StaleLease);
                }
                if self.0.provider.state() != ProviderState::Starting {
                    return Err(state.unavailable());
                }
                slot.result.subscribe()
            } else {
                self.begin_start(&mut state)?
            }
        };
        let lease = result
            .wait_for(Option::is_some)
            .await
            .map_err(|_| BrowserProviderError::Unavailable)?
            .clone()
            .expect("waited for an activation result")?;
        self.0.lock().validate(&lease)?;
        Ok(lease)
    }

    fn begin_start(
        &self,
        state: &mut State,
    ) -> Result<
        watch::Receiver<Option<Result<BrowserProviderLease, BrowserProviderError>>>,
        BrowserProviderError,
    > {
        let transition = self
            .0
            .provider
            .transition(ProviderState::Starting)
            .map_err(|error| BrowserProviderError::Startup(error.to_string()))?;
        let id = transition.generation;
        let (result, receiver) = watch::channel(None);
        let (stop, stop_rx) = watch::channel(None);
        state.slot = Some(Generation {
            id,
            result,
            stop,
            client: None,
            revision: None,
            demand: 0,
            last_activity: Instant::now(),
        });
        state.detail = None;
        self.0.publish(state);
        let runtime = self.clone();
        let settings = state.desired.clone();
        let revision = state.config_revision;
        tokio::spawn(async move { runtime.drive(id, revision, settings, stop_rx).await });
        Ok(receiver)
    }

    pub async fn execute(
        &self,
        lease: &BrowserProviderLease,
        request: Request,
    ) -> Result<Reply, BrowserProviderError> {
        if matches!(
            request,
            Request::Shutdown | Request::ApplyConfig { .. } | Request::Cancel { .. }
        ) {
            return Err(BrowserProviderError::Unavailable);
        }
        let cleanup = matches!(
            request,
            Request::ReleaseViewer { .. }
                | Request::RevokeViewer { .. }
                | Request::RevokeWorktreePreview { .. }
        );
        let _demand = (!cleanup).then(|| self.hold(lease)).transpose()?;
        let response = {
            let mut state = self.0.lock();
            let slot = if cleanup {
                state.current_generation(lease)?
            } else {
                state.validate(lease)?
            };
            slot.last_activity = Instant::now();
            lease.client.submit(request)?
        };
        response.wait().await
    }

    /// Only the generation that received the open can still own its page.
    /// A stopped worker is removed from the slot after confirmed cleanup.
    pub(crate) async fn revoke_worktree_preview(
        &self,
        generation: u64,
        scope: [u8; 32],
        process_id: [u8; 16],
    ) -> bool {
        let lease = {
            let state = self.0.lock();
            let Some(slot) = state.slot.as_ref() else {
                return !state.cleanup_unconfirmed;
            };
            if slot.id != generation {
                return true;
            }
            if state.cleanup_unconfirmed || self.0.provider.state() == ProviderState::Stopping {
                return false;
            }
            let Some(lease) = state.lease() else {
                return false;
            };
            lease
        };
        matches!(
            self.execute(&lease, Request::RevokeWorktreePreview { scope, process_id })
                .await,
            Ok(Reply::Workspace {
                result: aleph_protocol::browser_workspace::WorkspaceReply::Closed
            })
        )
    }

    pub fn hold(
        &self,
        lease: &BrowserProviderLease,
    ) -> Result<BrowserProviderDemand, BrowserProviderError> {
        self.0.lock().validate(lease)?.demand += 1;
        Ok(BrowserProviderDemand {
            runtime: Arc::downgrade(&self.0),
            generation: lease.generation,
        })
    }

    pub fn send_bulk(
        &self,
        lease: &BrowserProviderLease,
        message: BulkMessage,
    ) -> Result<(), BrowserProviderError> {
        let mut state = self.0.lock();
        state.validate(lease)?.last_activity = Instant::now();
        lease.client.send_bulk(message)
    }

    /// Stop a generation whose consumer can no longer prove reliable event delivery.
    pub fn fence(&self, lease: &BrowserProviderLease) {
        let mut state = self.0.lock();
        if state.current_generation(lease).is_ok() {
            self.0.stop(&mut state, Instant::now() + STOP_BUDGET);
        }
    }

    pub(crate) fn config_pending(&self, desired: &BrowserProviderDesired) -> bool {
        let state = self.0.lock();
        !state.desired.same_as(desired)
            || state.cleanup_unconfirmed
            || self.0.provider.state() == ProviderState::Stopping
            || (self.0.provider.state() == ProviderState::Ready && !state.accepting)
    }

    pub(crate) fn preflight(
        &self,
        desired: &BrowserProviderDesired,
    ) -> Result<(), BrowserProviderError> {
        let replacement = desired.policy.enabled
            && self.0.lock().desired.policy.provider_revision != desired.policy.provider_revision;
        if replacement {
            lifecycle::verify(&self.0.server_exe, desired)?;
        }
        Ok(())
    }

    /// Apply a desired configuration supplied by a caller after persistence.
    pub async fn reconcile(&self, desired: BrowserProviderDesired) -> BrowserProviderReceipt {
        if let Err(error) = self.preflight(&desired) {
            return self.receipt(false, Some(error));
        }
        self.submit_reconcile(desired)
            .wait()
            .await
            .unwrap_or_else(|| self.receipt(true, Some(BrowserProviderError::Unavailable)))
    }

    pub(crate) fn submit_reconcile(&self, desired: BrowserProviderDesired) -> BrowserProviderApply {
        let (tx, rx) = oneshot::channel();
        let mut state = self.0.lock();
        let same = desired.same_as(&state.desired);
        let provider_state = self.0.provider.state();
        if state.closed
            || (same && !state.cleanup_unconfirmed && provider_state != ProviderState::Stopping)
        {
            let error = if state.closed {
                Some(BrowserProviderError::Unavailable)
            } else if provider_state == ProviderState::Ready && !state.accepting {
                Some(BrowserProviderError::ConfigUnconfirmed)
            } else {
                None
            };
            let _ = tx.send(make_receipt(state.snapshot(&self.0.provider), true, error));
            return BrowserProviderApply(rx);
        }
        let hot = state.accepting && desired.hot_change_from(&state.desired);
        if !same {
            state.config_revision = state
                .config_revision
                .checked_add(1)
                .expect("config revision exhausted");
        }
        let revision = state.config_revision;
        let ssrf = desired.settings.policy.clone();
        state.desired = desired;
        let runtime = self.clone();
        let deadline = Instant::now() + STOP_BUDGET;
        if let Some(slot) = &state.slot {
            let id = slot.id;
            if let Some(client) = slot.client.clone().filter(|_| hot) {
                state.accepting = false;
                self.0.publish(&state);
                tokio::spawn(async move {
                    let applied = runtime
                        .apply_hot(id, revision, client, ssrf, deadline)
                        .await;
                    let _ = tx.send(applied);
                });
            } else {
                self.0.stop(&mut state, deadline);
                tokio::spawn(async move {
                    let error = runtime.wait_for_stop(id, deadline).await.err();
                    let _ = tx.send(runtime.config_receipt(revision, error));
                });
            }
        } else if state.cleanup_unconfirmed {
            tokio::spawn(async move {
                let error = runtime.recover().await.err();
                let _ = tx.send(runtime.config_receipt(revision, error));
            });
        } else {
            self.0.set_idle_state(&state);
            self.0.publish(&state);
            let _ = tx.send(make_receipt(state.snapshot(&self.0.provider), true, None));
        }
        BrowserProviderApply(rx)
    }

    async fn apply_hot(
        &self,
        id: u64,
        revision: u64,
        client: Arc<Client>,
        ssrf: aleph_browser_provider_ipc::config::SsrfConfig,
        deadline: Instant,
    ) -> BrowserProviderReceipt {
        let response = {
            let state = self.0.lock();
            if !self.current_hot(&state, id, revision) {
                return make_receipt(
                    state.snapshot(&self.0.provider),
                    true,
                    Some(BrowserProviderError::ConfigUnconfirmed),
                );
            }
            client.submit(Request::ApplyConfig { revision, ssrf })
        };
        let acknowledged = match response {
            Ok(response) => matches!(
                tokio::time::timeout(CONFIG_ACK_BUDGET, response.wait()).await,
                Ok(Ok(Reply::ConfigApplied { revision: applied, .. })) if applied == revision
            ),
            Err(_) => false,
        };
        {
            let mut state = self.0.lock();
            if !self.current_hot(&state, id, revision) {
                return make_receipt(
                    state.snapshot(&self.0.provider),
                    true,
                    Some(BrowserProviderError::ConfigUnconfirmed),
                );
            }
            if acknowledged && !client.is_closed() {
                state.accepting = true;
                self.0.publish(&state);
                return make_receipt(state.snapshot(&self.0.provider), true, None);
            }
            self.0.stop(&mut state, deadline);
        }
        let _ = self.wait_for_stop(id, deadline).await;
        self.receipt(true, Some(BrowserProviderError::ConfigUnconfirmed))
    }

    fn current_hot(&self, state: &State, generation: u64, revision: u64) -> bool {
        state.config_revision == revision
            && state
                .slot
                .as_ref()
                .is_some_and(|slot| slot.id == generation)
            && self.0.provider.state() == ProviderState::Ready
    }

    pub async fn shutdown(&self, budget: Duration) -> BrowserProviderReceipt {
        let deadline = Instant::now() + budget;
        let generation = {
            let mut state = self.0.lock();
            state.closed = true;
            let generation = state.slot.as_ref().map(|slot| slot.id);
            self.0.stop(&mut state, deadline);
            generation
        };
        let error = match generation {
            Some(generation) => self.wait_for_stop(generation, deadline).await.err(),
            None if self.snapshot().cleanup_unconfirmed => {
                self.recover_before(deadline).await.err()
            }
            None => None,
        };
        self.receipt(false, error)
    }

    async fn wait_for_stop(&self, id: u64, deadline: Instant) -> Result<(), BrowserProviderError> {
        let mut changes = self.subscribe();
        loop {
            {
                let state = self.0.lock();
                if !state.slot.as_ref().is_some_and(|slot| slot.id == id) {
                    return if state.cleanup_unconfirmed {
                        Err(state.unavailable())
                    } else {
                        Ok(())
                    };
                }
            }
            timeout_at(deadline, changes.changed())
                .await
                .map_err(|_| {
                    BrowserProviderError::Cleanup("generation exit is unconfirmed".into())
                })?
                .map_err(|_| BrowserProviderError::Unavailable)?;
        }
    }

    fn config_receipt(
        &self,
        revision: u64,
        error: Option<BrowserProviderError>,
    ) -> BrowserProviderReceipt {
        let snapshot = self.snapshot();
        let error = error.or_else(|| {
            (snapshot.config_revision != revision)
                .then_some(BrowserProviderError::ConfigUnconfirmed)
        });
        make_receipt(snapshot, true, error)
    }

    fn receipt(
        &self,
        persisted: bool,
        error: Option<BrowserProviderError>,
    ) -> BrowserProviderReceipt {
        make_receipt(self.snapshot(), persisted, error)
    }
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn publish(&self, state: &State) {
        self.changes.send_replace(state.snapshot(&self.provider));
    }

    fn stop(&self, state: &mut State, deadline: Instant) {
        state.accepting = false;
        if let Some(slot) = &state.slot {
            if matches!(
                self.provider.state(),
                ProviderState::Ready | ProviderState::Starting
            ) {
                self.provider
                    .transition(ProviderState::Stopping)
                    .expect("browser provider stop transition");
            }
            slot.stop.send_replace(Some(deadline));
        } else if !state.cleanup_unconfirmed {
            self.set_idle_state(state);
        }
        self.publish(state);
    }

    fn set_idle_state(&self, state: &State) {
        let desired = if state.closed {
            ProviderState::Disabled
        } else {
            desired_state(&state.desired)
        };
        let current = self.provider.state();
        if current == desired {
            return;
        }
        if current == ProviderState::Failed && desired == ProviderState::Cold {
            self.provider
                .transition(ProviderState::Stopped)
                .expect("browser failure settlement transition");
        }
        self.provider
            .transition(desired)
            .expect("browser provider dormant/disabled transition");
    }
}

impl State {
    fn snapshot(&self, provider: &ProviderHandle) -> BrowserProviderSnapshot {
        let (state, generation) = provider.snapshot();
        BrowserProviderSnapshot {
            state,
            generation,
            enabled: self.desired.policy.enabled && !self.closed,
            revision: self
                .slot
                .as_ref()
                .and_then(|slot| slot.revision.clone())
                .or_else(|| self.desired.policy.provider_revision.clone()),
            config_revision: self.config_revision,
            accepting: self.accepting,
            cleanup_unconfirmed: self.cleanup_unconfirmed,
            detail: self.detail.clone(),
        }
    }

    fn lease(&self) -> Option<BrowserProviderLease> {
        let slot = self.slot.as_ref()?;
        let client = slot.client.as_ref()?.clone();
        (!client.is_closed()).then_some(BrowserProviderLease {
            generation: slot.id,
            client,
        })
    }

    fn validate(
        &mut self,
        lease: &BrowserProviderLease,
    ) -> Result<&mut Generation, BrowserProviderError> {
        if !self.accepting {
            return Err(BrowserProviderError::StaleLease);
        }
        self.current_generation(lease)
    }

    fn current_generation(
        &mut self,
        lease: &BrowserProviderLease,
    ) -> Result<&mut Generation, BrowserProviderError> {
        if lease.client.is_closed() {
            return Err(BrowserProviderError::StaleLease);
        }
        self.slot
            .as_mut()
            .filter(|slot| {
                slot.id == lease.generation
                    && slot
                        .client
                        .as_ref()
                        .is_some_and(|client| Arc::ptr_eq(client, &lease.client))
            })
            .ok_or(BrowserProviderError::StaleLease)
    }

    fn unavailable(&self) -> BrowserProviderError {
        match &self.detail {
            Some(detail) if self.cleanup_unconfirmed => {
                BrowserProviderError::Cleanup(detail.clone())
            }
            _ => BrowserProviderError::Unavailable,
        }
    }
}

fn desired_state(desired: &BrowserProviderDesired) -> ProviderState {
    if desired.policy.enabled {
        ProviderState::Cold
    } else {
        ProviderState::Disabled
    }
}

fn make_receipt(
    snapshot: BrowserProviderSnapshot,
    persisted: bool,
    error: Option<BrowserProviderError>,
) -> BrowserProviderReceipt {
    BrowserProviderReceipt {
        persisted,
        applied: error.is_none(),
        snapshot,
        error,
    }
}
