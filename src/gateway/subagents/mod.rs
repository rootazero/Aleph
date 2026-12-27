//! Core entry point and observation state for the Subagents Capability.

use std::path::PathBuf;
use std::sync::{OnceLock, Weak};

use aleph_protocol::subagent_tree::SubagentNode;
use tokio::sync::{mpsc, watch, Mutex};
use tokio::task::{JoinHandle, JoinSet};
use tokio_util::sync::CancellationToken;

use crate::agents::background_tracker::{BackgroundAgentTracker, SubagentSnapshot};
use crate::agents::subagent_tool::SubagentTool;
use crate::event::GlobalEvent;
use crate::gateway::agent_instance::AgentRegistry;
use crate::gateway::event_bus::GatewayEventBus;
use crate::gateway::execution_adapter::ExecutionAdapter;
use crate::sync_primitives::Arc;

mod admission;
mod process;
pub(crate) mod registration;
use crate::capability::collaboration::{ingress, set_enabled};
use crate::capability::provider::{ProviderHandle, ProviderState};
mod supervisor;
mod workflow;
pub(crate) use supervisor::Lease;
pub(crate) use workflow::check_workflow_dispatch;

use aleph_protocol::subagents_provider::ProviderFault;
use supervisor::Supervisor;

const COMPLETION_QUEUE_CAPACITY: usize = 128;
const MAX_ACTIVE_ANNOUNCEMENTS: usize = 16;

/// One instance shared by the consumers of a single Core.
pub struct SubagentsCapability {
    view: SubagentRunView,
    supervisor: Supervisor,
    workflow_handoffs: std::sync::Mutex<std::collections::HashSet<String>>,
    ingress: ProviderHandle,
    settings_apply: Mutex<Option<String>>,
    server_executable: OnceLock<PathBuf>,
    targets: OnceLock<DeliveryTargets>,
    ready: watch::Sender<bool>,
    delivery_enabled: watch::Sender<bool>,
    delivery: Mutex<Option<JoinHandle<()>>>,
    stop: CancellationToken,
}

#[derive(Clone)]
struct DeliveryTargets {
    store_dir: Option<PathBuf>,
    parent: Option<(Weak<dyn ExecutionAdapter>, Arc<AgentRegistry>)>,
    event_bus: Arc<GatewayEventBus>,
}

impl Default for SubagentsCapability {
    fn default() -> Self {
        Self {
            view: SubagentRunView {
                tracker: Arc::new(BackgroundAgentTracker::new()),
            },
            supervisor: Supervisor::new(
                aleph_protocol::subagents_provider::DEFAULT_MAX_CONCURRENT_SUBAGENTS as u32,
            ),
            workflow_handoffs: Default::default(),
            ingress: ingress("subagents"),
            settings_apply: Mutex::new(None),
            server_executable: OnceLock::new(),
            targets: OnceLock::new(),
            ready: watch::channel(false).0,
            delivery_enabled: watch::channel(true).0,
            delivery: Mutex::new(None),
            stop: CancellationToken::new(),
        }
    }
}

impl SubagentsCapability {
    /// Read-only history is available before a model or execution adapter exists.
    pub fn bind_recovery_store(&self, store: &dyn crate::session::store::SessionEventStore) {
        if let Some(db) = store.recovery_store() {
            let instance = db
                .subagents_instance
                .get_or_init(|| self.supervisor.instance);
            assert_eq!(
                *instance, self.supervisor.instance,
                "event store belongs to another Core"
            );
        }
    }

    #[cfg(feature = "test-helpers")]
    pub fn core_instance(&self) -> uuid::Uuid {
        self.supervisor.instance
    }

    pub fn view(&self) -> &SubagentRunView {
        &self.view
    }

    pub(crate) fn tracker(&self) -> &Arc<BackgroundAgentTracker> {
        &self.view.tracker
    }

    /// Configure the production sinks before the Gateway accepts requests.
    pub fn configure_delivery(
        &self,
        store_dir: Option<PathBuf>,
        adapter: Option<&Arc<dyn ExecutionAdapter>>,
        registry: Option<Arc<AgentRegistry>>,
        event_bus: Arc<GatewayEventBus>,
    ) {
        let projection_bus = event_bus.clone();
        let projection_stop = self.stop.clone();
        let targets = DeliveryTargets {
            store_dir,
            parent: adapter.map(Arc::downgrade).zip(registry),
            event_bus,
        };
        if self.targets.set(targets).is_err() {
            tracing::warn!("Subagents delivery already configured");
            return;
        }
        // Team-owned fanout can publish presence before the first Subagent call.
        let _ = self.tracker().events.tree.set(Box::new(move |event| {
            if !projection_stop.is_cancelled() {
                super::subagent_tree_relay::relay_one(&projection_bus, event);
            }
        }));
    }

    pub async fn configure_provider(
        &self,
        server: PathBuf,
        enabled: bool,
        revision: Option<String>,
        max_per_session: usize,
    ) {
        let mut selected = self.settings_apply.lock().await;
        if !enabled || *selected != revision {
            set_enabled(&self.ingress, false);
        }
        *selected = revision.clone();
        self.server_executable.get_or_init(|| server.clone());
        self.supervisor.configure(server, enabled, revision).await;
        set_enabled(&self.ingress, enabled);
        self.delivery_enabled.send_replace(enabled);
        self.supervisor
            .set_limit(max_per_session.try_into().unwrap_or(u32::MAX))
            .await;
    }

    pub(crate) fn configured_admission(&self) -> bool {
        self.ingress.is_ready()
            && self.server_executable.get().is_some()
            && *self.delivery_enabled.borrow()
    }

    pub(crate) fn worker_state(&self) -> ProviderState {
        self.supervisor.provider_handle().state()
    }

    pub(crate) async fn ensure_enabled(&self) -> Result<(), ProviderFault> {
        self.supervisor.ensure_enabled().await?;
        if !self.ingress.is_ready() {
            return Err(ProviderFault::Unavailable(
                "Subagents admission is closed".into(),
            ));
        }
        Ok(())
    }

    pub(crate) async fn acquire(
        &self,
        owner: &CancellationToken,
    ) -> Result<Option<Lease>, ProviderFault> {
        self.ensure_enabled().await?;
        self.supervisor.acquire(owner).await
    }

    pub(crate) async fn preflight_settings(
        &self,
        previous: &crate::config::types::ExecutionConfig,
        candidate: &crate::config::types::ExecutionConfig,
    ) -> std::io::Result<()> {
        let Some(server) = self.server_executable.get() else {
            return Ok(());
        };
        let revision = &candidate.subagents_provider_revision;
        let pin_changed = revision != &previous.subagents_provider_revision;
        let enable_pinned =
            candidate.subagents_enabled && !previous.subagents_enabled && revision.is_some();
        if !pin_changed && !enable_pinned {
            return Ok(());
        }
        let server = server.clone();
        let revision = revision.clone();
        tokio::task::spawn_blocking(move || process::resolve(&server, revision.as_deref()))
            .await
            .map_err(std::io::Error::other)??;
        Ok(())
    }

    pub(crate) async fn sync_provider_config(
        &self,
        config: &tokio::sync::RwLock<crate::Config>,
    ) -> Result<(), ProviderFault> {
        let mut selected = self.settings_apply.lock().await;
        let (enabled, revision, limit) = {
            let config = config.read().await;
            let execution = &config.execution;
            (
                execution.subagents_enabled,
                execution.subagents_provider_revision.clone(),
                execution.max_concurrent_subagents,
            )
        };
        if !enabled || *selected != revision {
            set_enabled(&self.ingress, false);
            self.delivery_enabled.send_replace(false);
        }
        self.supervisor.reconcile(enabled, revision.clone()).await?;
        *selected = revision;
        set_enabled(&self.ingress, enabled);
        self.supervisor
            .set_limit(limit.try_into().unwrap_or(u32::MAX))
            .await;
        self.delivery_enabled.send_replace(enabled);
        Ok(())
    }

    pub fn provider_registration(
        &self,
    ) -> crate::capability::provider_registry::ProviderRegistration {
        registration::registration(self.ingress.clone())
    }

    pub async fn replace_provider(&self, revision: String) -> Result<(), ProviderFault> {
        let mut selected = self.settings_apply.lock().await;
        // The supervisor serializes acquisition with validation and retirement.
        // Rotate the ingress generation only after the new selection commits.
        self.supervisor.replace(Some(revision.clone())).await?;
        if selected.as_ref() != Some(&revision) {
            *selected = Some(revision);
            set_enabled(&self.ingress, false);
            set_enabled(&self.ingress, true);
        }
        Ok(())
    }

    pub(crate) fn attach(self: &Arc<Self>, tool: SubagentTool, run_id: &str) -> SubagentTool {
        tool.with_capability(self.clone(), run_id)
    }

    pub(crate) async fn ensure_initialized(&self) -> bool {
        let mut ready = self.ready.subscribe();
        if self.stop.is_cancelled() {
            return false;
        }
        let Some(targets) = self.targets.get() else {
            return true;
        };
        if !*ready.borrow() {
            let mut delivery = self.delivery.lock().await;
            if self.stop.is_cancelled() {
                return false;
            }
            if delivery.is_none() {
                let tracker = self.tracker().clone();
                let stop = self.stop.clone();
                let (sender, receiver) = mpsc::channel(COMPLETION_QUEUE_CAPACITY);
                let _ = tracker.events.completions.set(sender);
                *delivery = Some(tokio::spawn(run_delivery(
                    tracker,
                    targets.clone(),
                    receiver,
                    self.ready.clone(),
                    self.delivery_enabled.subscribe(),
                    stop,
                )));
            }
        }
        tokio::select! {
            biased;
            _ = self.stop.cancelled() => false,
            ready = ready.wait_for(|ready| *ready) => ready.is_ok(),
        }
    }

    pub async fn shutdown(&self) {
        let _apply = self.settings_apply.lock().await;
        set_enabled(&self.ingress, false);
        self.stop.cancel();
        if let Err(error) = self.supervisor.enable(false).await {
            tracing::error!(?error, "Subagents worker shutdown failed");
        }
        if let Some(delivery) = self.delivery.lock().await.take() {
            if let Err(error) = delivery.await {
                tracing::warn!(%error, "Subagents delivery did not join successfully");
            }
        }
    }
}

impl Drop for SubagentsCapability {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

async fn run_delivery(
    tracker: Arc<BackgroundAgentTracker>,
    targets: DeliveryTargets,
    mut receiver: mpsc::Receiver<GlobalEvent>,
    ready: watch::Sender<bool>,
    mut enabled: watch::Receiver<bool>,
    stop: CancellationToken,
) {
    let recovery_tracker = tracker.clone();
    let store_dir = targets.store_dir.clone();
    let recovery = tokio::task::spawn_blocking(move || match store_dir {
        Some(dir) => recovery_tracker.store().reconcile_notices(dir),
        None => Vec::new(),
    })
    .await;
    let mut recovered = match recovery {
        Ok(recovered) => recovered.into_iter(),
        Err(error) => {
            tracing::warn!(%error, "Subagent recovery failed");
            Vec::new().into_iter()
        }
    };
    ready.send_replace(true);
    let mut active = JoinSet::new();
    loop {
        let free_slot = *enabled.borrow_and_update() && active.len() < MAX_ACTIVE_ANNOUNCEMENTS;
        let next = async {
            match recovered.next() {
                Some(event) => Some(event),
                None => receiver.recv().await,
            }
        };
        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            Some(result) = active.join_next(), if !active.is_empty() => {
                if let Err(error) = result {
                    tracing::warn!(%error, "Subagent announcement failed");
                }
            }
            Ok(()) = enabled.changed() => {},
            event = next, if free_slot => {
                let Some(event) = event else { break };
                if let Some((parent, registry)) = &targets.parent {
                    if let Some(adapter) = parent.upgrade() {
                        active.spawn(super::subagent_announce::announce_one(
                            tracker.clone(), adapter, registry.clone(), targets.event_bus.clone(), event,
                        ));
                    }
                }
            }
        }
    }
    receiver.close();
    active.shutdown().await;
}

/// Read the live projection owned by this Core. The caller applies its scope
/// and visibility checks before exposing the returned data.
pub struct SubagentRunView {
    tracker: Arc<BackgroundAgentTracker>,
}

impl SubagentRunView {
    pub(crate) fn flat_nodes(&self, root_session: Option<&str>) -> Vec<SubagentNode> {
        self.tracker.flat_nodes(root_session)
    }

    pub(crate) fn snapshot(&self, scope: Option<&str>) -> SubagentSnapshot {
        self.tracker.subagent_snapshot(scope)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn cold_view_leaves_storage_unopened_until_first_relevant_call() {
        let root = tempfile::tempdir().unwrap();
        let records = root.path().join("background_subagents");
        let capability = SubagentsCapability::default();
        capability.configure_delivery(
            Some(records.clone()),
            None,
            None,
            Arc::new(GatewayEventBus::new()),
        );

        assert!(capability.view().flat_nodes(None).is_empty());
        assert_eq!(capability.view().snapshot(None).running_total, 0);
        assert!(!records.exists());
        assert!(capability.delivery.lock().await.is_none());

        let (first, second) = tokio::join!(
            capability.ensure_initialized(),
            capability.ensure_initialized(),
        );
        assert!(first && second);
        assert!(records.is_dir());
        capability.shutdown().await;
        assert!(capability.delivery.lock().await.is_none());
        assert!(!capability.ensure_initialized().await);
    }
}

#[tokio::test]
async fn collaboration_round1_rejected_replacement_preserves_admission_and_delivery() {
    let dir = tempfile::tempdir().unwrap();
    for enabled in [false, true] {
        let capability = SubagentsCapability::default();
        capability
            .configure_provider(dir.path().join("aleph-server"), enabled, None, 1)
            .await;
        let before = capability.ingress.snapshot();
        assert!(capability
            .replace_provider("not-installed".into())
            .await
            .is_err());
        assert_eq!(capability.ingress.snapshot(), before);
        assert_eq!(capability.configured_admission(), enabled);
        assert_eq!(*capability.delivery_enabled.borrow(), enabled);
        assert_eq!(capability.ensure_enabled().await.is_ok(), enabled);
        capability.shutdown().await;
    }
}
