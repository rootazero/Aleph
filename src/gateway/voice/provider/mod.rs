//! Admission and lifetime for the conversational voice capability.

mod process;
mod stream;
pub use stream::build_transcriber;

use std::sync::Arc;
use std::time::{Duration, Instant};

use aleph_voice_provider_ipc::{Operation, OperationResult, Reply};

pub(crate) mod batch;
pub(crate) mod media_file;
use process::{Exchange, VoiceWorker};

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef};
use crate::capability::provider_registry::ProviderRegistration;
use sha2::{Digest, Sha256};

use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use crate::sync_primitives::Mutex;
use tokio_util::{
    sync::CancellationToken,
    task::{task_tracker::TaskTrackerToken, TaskTracker},
};

#[derive(Debug, Clone, Copy, serde::Serialize, schemars::JsonSchema)]
pub struct VoiceProviderStatus {
    pub enabled: bool,
    pub state: ProviderState,
}

#[derive(Debug, thiserror::Error)]
pub enum VoiceProviderError {
    #[error("voice is disabled")]
    Disabled,
    #[error("voice work was cancelled")]
    Cancelled,
    #[error("voice provider is unavailable")]
    Unavailable,
    #[error("voice provider is busy")]
    Busy,
    #[error("voice provider timed out")]
    Timeout(Duration),
    #[error("voice provider protocol error")]
    Protocol,
    #[error("voice provider process could not be reaped")]
    ReapFailed,
    #[error("voice provider operation failed")]
    Backend(aleph_generation_api::GenerationError),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Lifecycle(#[from] crate::capability::provider::ProviderLifecycleError),
}

#[derive(Clone)]
pub struct VoiceWork {
    cancellation: CancellationToken,
    _tracked: Arc<TaskTrackerToken>,
}

impl VoiceWork {
    pub fn cancellation(&self) -> &CancellationToken {
        &self.cancellation
    }
}

const RETRY_DELAY: Duration = Duration::from_secs(1);
const DEFAULT_OPERATION_TIMEOUT_SECS: u64 = 300;
const OPERATION_OVERHEAD_SECS: u64 = 15;

struct Control {
    enabled: bool,
    closed: bool,
    lifetime: CancellationToken,
    work: TaskTracker,
    retired_work: Vec<TaskTracker>,
    worker: Option<Arc<VoiceWorker>>,
    failed_at: Option<Instant>,
}

pub struct VoiceProviderSupervisor {
    provider: ProviderHandle,
    control: Mutex<Control>,
    events: std::sync::OnceLock<std::sync::Weak<crate::gateway::event_bus::GatewayEventBus>>,
}

impl VoiceProviderSupervisor {
    pub fn new(enabled: bool) -> Self {
        let id = ProviderId::new("voice").expect("static provider id");
        let mut lifecycle = ProviderLifecycle::new(id, ProviderTransport::Bridge);
        lifecycle
            .transition(if enabled {
                ProviderState::Cold
            } else {
                ProviderState::Disabled
            })
            .expect("valid initial voice state");
        Self {
            provider: ProviderHandle::new(lifecycle),
            events: std::sync::OnceLock::new(),
            control: Mutex::new(Control {
                enabled,
                closed: false,
                lifetime: CancellationToken::new(),
                work: TaskTracker::new(),
                retired_work: Vec::new(),
                worker: None,
                failed_at: None,
            }),
        }
    }

    pub fn attach_event_bus(&self, events: &Arc<crate::gateway::event_bus::GatewayEventBus>) {
        let _ = self.events.set(Arc::downgrade(events));
    }

    fn notify_clients(&self, voice_retired: bool) {
        if let Some(events) = self.events.get().and_then(std::sync::Weak::upgrade) {
            let event = crate::gateway::event_bus::TopicEvent::new(
                aleph_protocol::panel_voice::VOICE_CAPABILITIES_CHANGED_TOPIC,
                serde_json::json!({"voice_retired": voice_retired}),
            );
            let _ = events.publish_json(&event);
        }
    }

    pub(crate) fn capability_id(&self) -> CapabilityId {
        CapabilityId {
            namespace: "voice".into(),
            name: "conversation".into(),
        }
    }

    pub(crate) fn provider_registration(&self) -> ProviderRegistration {
        ProviderRegistration::new(
            CapabilityDescriptor {
                id: self.capability_id(),
                kind: CapabilityKind::Resource,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: Sha256::digest(b"aleph.voice.conversation.v1").into(),
                },
                revision: CapabilityRevision(0),
                lifetime: LifetimeScope::Runtime,
                visibility: Default::default(),
                owner: OwnerRef::Runtime,
                services: Vec::new(),
                metadata: Default::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
            },
            self.provider.clone(),
        )
    }

    fn control(&self) -> crate::sync_primitives::MutexGuard<'_, Control> {
        self.control.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub fn status(&self) -> VoiceProviderStatus {
        let control = self.control();
        VoiceProviderStatus {
            enabled: control.enabled && !control.closed,
            state: self.provider.snapshot().0,
        }
    }

    pub fn admit(&self) -> Result<VoiceWork, VoiceProviderError> {
        let control = self.control();
        if !control.enabled || control.closed {
            return Err(VoiceProviderError::Disabled);
        }
        if self.provider.snapshot().0 == ProviderState::Stopping
            || control.retired_work.iter().any(|work| !work.is_empty())
        {
            return Err(VoiceProviderError::Cancelled);
        }
        Ok(VoiceWork {
            cancellation: control.lifetime.child_token(),
            _tracked: Arc::new(control.work.token()),
        })
    }

    pub fn set_enabled(&self, enabled: bool) -> Result<(), VoiceProviderError> {
        let mut control = self.control();
        if control.closed {
            return Err(VoiceProviderError::Disabled);
        }
        if control.enabled == enabled {
            return Ok(());
        }
        control.enabled = enabled;
        if enabled {
            control.lifetime = CancellationToken::new();
            if self.provider.snapshot().0 == ProviderState::Disabled {
                self.provider.transition(ProviderState::Cold)?;
            }
        } else {
            self.retire(&mut control)?;
        }
        self.notify_clients(!enabled);
        Ok(())
    }

    fn retire(
        &self,
        control: &mut Control,
    ) -> Result<Option<Arc<VoiceWorker>>, VoiceProviderError> {
        control.lifetime.cancel();
        control.retired_work.retain(|work| !work.is_empty());
        let work = std::mem::take(&mut control.work);
        work.close();
        if !work.is_empty() {
            control.retired_work.push(work);
        }
        let state = self.provider.snapshot().0;
        if let Some(worker) = &control.worker {
            if matches!(state, ProviderState::Starting | ProviderState::Ready) {
                self.provider.transition(ProviderState::Stopping)?;
            }
            worker.stop.cancel();
            return Ok(Some(worker.clone()));
        }
        control.failed_at = None;
        if !control.enabled || control.closed {
            if state != ProviderState::Disabled {
                self.provider.transition(ProviderState::Disabled)?;
            }
        } else if state == ProviderState::Failed {
            self.provider.transition(ProviderState::Stopped)?;
            self.provider.transition(ProviderState::Cold)?;
        }
        Ok(None)
    }

    pub async fn wait_while_disabling(&self) -> Result<(), VoiceProviderError> {
        let (worker, work) = {
            let control = self.control();
            let worker = control
                .worker
                .as_ref()
                .filter(|worker| worker.stop.is_cancelled())
                .cloned();
            (worker, control.retired_work.clone())
        };
        self.wait_for_retirement(worker, work).await
    }

    async fn wait_for_retirement(
        &self,
        worker: Option<Arc<VoiceWorker>>,
        work: Vec<TaskTracker>,
    ) -> Result<(), VoiceProviderError> {
        let exited = match worker {
            Some(worker) => worker.wait_for_exit().await,
            None => Ok(()),
        };
        for tracker in work {
            tracker.wait().await;
        }
        self.control().retired_work.retain(|work| !work.is_empty());
        exited
    }

    pub async fn restart(&self) -> Result<(), VoiceProviderError> {
        let has_worker = self.control().worker.is_some();
        if has_worker {
            process::check_installation().await?;
        }
        let (worker, work) = {
            let mut control = self.control();
            if !control.enabled || control.closed {
                return Err(VoiceProviderError::Disabled);
            }
            let worker = self.retire(&mut control)?;
            control.lifetime = CancellationToken::new();
            self.notify_clients(true);
            (worker, control.retired_work.clone())
        };
        self.wait_for_retirement(worker, work).await
    }

    pub async fn shutdown(&self) -> Result<(), VoiceProviderError> {
        let (worker, work) = {
            let mut control = self.control();
            control.closed = true;
            control.enabled = false;
            let worker = self.retire(&mut control)?;
            (worker, control.retired_work.clone())
        };
        self.wait_for_retirement(worker, work).await
    }

    async fn ensure_worker(
        self: &Arc<Self>,
        work: &VoiceWork,
    ) -> Result<Arc<VoiceWorker>, VoiceProviderError> {
        let worker = {
            let mut control = self.control();
            if work.cancellation.is_cancelled() || !control.enabled || control.closed {
                return Err(VoiceProviderError::Cancelled);
            }
            if let Some(worker) = &control.worker {
                worker.clone()
            } else {
                if control
                    .failed_at
                    .is_some_and(|instant| instant.elapsed() < RETRY_DELAY)
                {
                    return Err(VoiceProviderError::Unavailable);
                }
                let generation = self
                    .provider
                    .transition(ProviderState::Starting)?
                    .generation;
                let worker = VoiceWorker::spawn(self.clone(), generation);
                control.worker = Some(worker.clone());
                worker
            }
        };
        tokio::select! {
            biased;
            _ = work.cancellation.cancelled() => return Err(VoiceProviderError::Cancelled),
            ready = worker.ready() => ready?,
        }
        Ok(worker)
    }

    pub(super) async fn open(
        self: &Arc<Self>,
        work: &VoiceWork,
        operation: Operation,
    ) -> Result<Exchange, VoiceProviderError> {
        let worker = self.ensure_worker(work).await?;
        worker.invoke(operation).await
    }

    pub(crate) async fn execute(
        self: &Arc<Self>,
        work: &VoiceWork,
        operation: Operation,
    ) -> Result<OperationResult, VoiceProviderError> {
        // Backend deadlines govern normal requests. Leave time for worker
        // activation, pipe transfer, and the terminal receipt.
        let seconds = match &operation {
            Operation::Generate { backend, .. } => backend
                .timeout_seconds
                .unwrap_or(DEFAULT_OPERATION_TIMEOUT_SECS),
            Operation::Transcribe { config, .. } => config.timeout_seconds,
            Operation::Voices { .. } => 5,
            Operation::Stream { .. } => return Err(VoiceProviderError::Protocol),
        };
        let deadline = Duration::from_secs(seconds.saturating_add(OPERATION_OVERHEAD_SECS));
        let response = tokio::time::timeout(deadline, async {
            let mut exchange = self.open(work, operation).await?;
            match exchange.recv().await? {
                Reply::Result { result, .. } => Ok(result),
                Reply::Error { error, .. } => Err(VoiceProviderError::Backend(error)),
                _ => Err(VoiceProviderError::Protocol),
            }
        });
        tokio::select! {
            biased;
            _ = work.cancellation.cancelled() => Err(VoiceProviderError::Cancelled),
            result = response => result.unwrap_or(Err(VoiceProviderError::Timeout(deadline))),
        }
    }

    fn worker_ready(&self, generation: u64) -> bool {
        let _control = self.control();
        self.provider.snapshot() == (ProviderState::Starting, generation)
            && self.provider.transition(ProviderState::Ready).is_ok()
    }

    fn worker_stopping(&self, generation: u64) {
        let _control = self.control();
        if self.provider.snapshot() == (ProviderState::Ready, generation) {
            let _ = self.provider.transition(ProviderState::Stopping);
        }
    }

    fn worker_exited(&self, generation: u64, reaped: bool) {
        let mut control = self.control();
        let (state, current_generation) = self.provider.snapshot();
        if generation != current_generation {
            return;
        }
        if !reaped {
            control.closed = true;
            control.lifetime.cancel();
            let _ = self.provider.transition(ProviderState::Failed);
            return;
        }
        control.worker = None;
        if state == ProviderState::Stopping {
            let _ = self.provider.transition(ProviderState::Stopped);
            let _ = self
                .provider
                .transition(if control.enabled && !control.closed {
                    ProviderState::Cold
                } else {
                    ProviderState::Disabled
                });
        } else {
            let _ = self.provider.transition(ProviderState::Failed);
            control.failed_at = Some(Instant::now());
        }
    }
}

pub(crate) fn voice_enabled() -> bool {
    crate::config::live_apply::voice_provider().is_none_or(|voice| voice.status().enabled)
}

pub(crate) async fn run_voice_work<F: std::future::Future>(
    future: F,
) -> Result<F::Output, VoiceProviderError> {
    let Some(provider) = crate::config::live_apply::voice_provider() else {
        return Ok(future.await);
    };
    let work = provider.admit()?;
    tokio::select! {
        biased;
        _ = work.cancellation().cancelled() => Err(VoiceProviderError::Cancelled),
        result = future => Ok(result),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn enabling_voice_never_restores_a_retired_admission() {
        let supervisor = VoiceProviderSupervisor::new(true);
        let original = supervisor.admit().unwrap();
        supervisor.set_enabled(false).unwrap();
        assert!(original.cancellation().is_cancelled());
        assert!(matches!(
            supervisor.admit(),
            Err(VoiceProviderError::Disabled)
        ));
        supervisor.set_enabled(true).unwrap();
        assert_eq!(supervisor.status().state, ProviderState::Cold);
        assert!(matches!(
            supervisor.admit(),
            Err(VoiceProviderError::Cancelled)
        ));
        assert!(original.cancellation().is_cancelled());
        drop(original);
        assert!(!supervisor.admit().unwrap().cancellation().is_cancelled());
    }
}
