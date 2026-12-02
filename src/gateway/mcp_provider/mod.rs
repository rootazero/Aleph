//! Core ownership of the outbound MCP provider and its private IPC session.

mod client;
mod framing;
mod process;
mod supervisor;
#[cfg(all(test, target_os = "linux"))]
mod tests;

pub use client::{ProviderCallback, ProviderControl, ProviderSession};

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::sync::{mpsc, oneshot, watch};

use crate::capability::descriptor::{
    CapabilityDescriptor, CapabilityFacet, CapabilityFacets, CapabilityId, CapabilityKind,
    CapabilityRevision, ProjectionMetadata, SchemaRef,
};
use crate::capability::ownership::{LifetimeScope, OwnerRef, VisibilityScope};
use crate::capability::provider::{
    ProviderHandle, ProviderId, ProviderLifecycle, ProviderState, ProviderTransport,
};
use crate::capability::provider_registry::ProviderRegistration;
use crate::gateway::pty::provider_install::{resolve_mcp_provider, InstalledTerminalProvider};

use supervisor::{Command, Supervisor};

const PROVIDER_NAME: &str = "mcp.runtime";
const START_BUDGET: Duration = Duration::from_secs(10);
const STOP_BUDGET: Duration = Duration::from_secs(8);

type StartResult = Result<ProviderSession, ProviderError>;
type StartFlight = Arc<Mutex<Option<watch::Sender<Option<StartResult>>>>>;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(default)]
pub struct McpProviderPolicy {
    pub enabled: bool,
    pub provider_revision: Option<String>,
}

impl Default for McpProviderPolicy {
    fn default() -> Self {
        Self {
            enabled: true,
            provider_revision: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, schemars::JsonSchema)]
pub struct ProviderSnapshot {
    pub state: ProviderState,
    pub generation: u64,
    pub accepting: bool,
    pub enabled: bool,
    /// Desired policy selection. `None` means the installed default revision.
    pub provider_revision: Option<String>,
    /// Revision verified for the current process.
    pub active_revision: Option<String>,
    pub cleanup_unconfirmed: bool,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ProviderError {
    #[error("MCP provider is disabled")]
    Disabled,
    #[error("MCP provider was stopped")]
    Stopped,
    #[error("MCP provider supervisor is unavailable")]
    Unavailable,
    #[error("MCP provider installation: {0}")]
    Installation(String),
    #[error("MCP provider startup: {0}")]
    Startup(String),
    #[error("MCP provider cleanup: {0}")]
    Cleanup(String),
}

#[derive(Debug, Clone)]
pub struct ProviderReceipt {
    /// The supervisor accepted the intent after verified candidate preflight.
    /// The caller persists the policy using the Core configuration authority.
    pub applied: bool,
    pub ready: bool,
    pub snapshot: ProviderSnapshot,
    pub error: Option<ProviderError>,
}

pub(crate) struct PendingProviderPolicy {
    permit: mpsc::OwnedPermit<Command>,
    pending_retirements: watch::Sender<usize>,
    desired: McpProviderPolicy,
}

impl PendingProviderPolicy {
    pub(crate) fn submit(self) -> oneshot::Receiver<ProviderReceipt> {
        let (reply, receipt) = oneshot::channel();
        let command = Command::Reconcile {
            desired: self.desired,
            reply,
        };
        enqueue(command, &self.pending_retirements, |command| {
            self.permit.send(command);
        });
        receipt
    }
}

fn enqueue(command: Command, retirement: &watch::Sender<usize>, send: impl FnOnce(Command)) {
    if command.retires_startup() {
        // Use the same gate that publishes Ready. Accepted retirement survives
        // cancellation of the caller waiting for the receipt.
        retirement.send_modify(|pending| {
            *pending += 1;
            send(command);
        });
    } else {
        send(command);
    }
}

#[derive(Clone)]
pub struct McpProviderRuntime(Arc<Runtime>);

struct Runtime {
    server_exe: PathBuf,
    provider: ProviderHandle,
    status: watch::Receiver<ProviderSnapshot>,
    control: Mutex<Option<mpsc::Receiver<ProviderControl>>>,
    commands: mpsc::Sender<Command>,
    pending_retirements: watch::Sender<usize>,
    flight: StartFlight,
}

impl McpProviderRuntime {
    /// Construct the supervisor in the current Tokio runtime. Initial state
    /// and the control intake are passive until an authorized caller demands it.
    pub fn new(server_exe: PathBuf, state_dir: PathBuf, policy: McpProviderPolicy) -> Self {
        Self::with_start_budget(server_exe, state_dir, policy, START_BUDGET)
    }

    fn with_start_budget(
        server_exe: PathBuf,
        state_dir: PathBuf,
        policy: McpProviderPolicy,
        start_budget: Duration,
    ) -> Self {
        let provider = ProviderHandle::new(ProviderLifecycle::new(
            ProviderId::new(PROVIDER_NAME).expect("fixed nonempty provider ID"),
            ProviderTransport::Bridge,
        ));
        let state = if policy.enabled {
            ProviderState::Cold
        } else {
            ProviderState::Disabled
        };
        provider
            .transition(state)
            .expect("initial MCP lifecycle transition");
        let snapshot = ProviderSnapshot {
            state,
            generation: 0,
            accepting: false,
            enabled: policy.enabled,
            provider_revision: policy.provider_revision.clone(),
            active_revision: None,
            cleanup_unconfirmed: false,
            detail: None,
        };
        let (status_tx, status) = watch::channel(snapshot);
        let (commands, inbox) = mpsc::channel(32);
        let (pending_retirements, _) = watch::channel(0);
        let retirement = pending_retirements.clone();
        let (control_tx, control) = mpsc::channel(128);
        let flight = StartFlight::default();
        let supervisor = Supervisor::new(
            server_exe.clone(),
            state_dir,
            policy,
            provider.clone(),
            status_tx,
            control_tx,
            start_budget,
        );
        tokio::spawn(supervisor.run(inbox, retirement));
        Self(Arc::new(Runtime {
            server_exe,
            provider,
            status,
            control: Mutex::new(Some(control)),
            commands,
            pending_retirements,
            flight,
        }))
    }

    pub fn snapshot(&self) -> ProviderSnapshot {
        self.0.status.borrow().clone()
    }

    pub fn subscribe(&self) -> watch::Receiver<ProviderSnapshot> {
        self.0.status.clone()
    }

    pub fn provider_handle(&self) -> ProviderHandle {
        self.0.provider.clone()
    }

    /// Mount this descriptor with the canonical capability registry. Discovery
    /// through the descriptor has no process or connection effects.
    pub fn provider_registration(&self) -> ProviderRegistration {
        ProviderRegistration::new(
            CapabilityDescriptor {
                id: CapabilityId {
                    namespace: "aleph/resources".into(),
                    name: PROVIDER_NAME.into(),
                },
                kind: CapabilityKind::Resource,
                schema: SchemaRef {
                    version: 1,
                    fingerprint: Sha256::digest(b"aleph.mcp.runtime.v1").into(),
                },
                revision: CapabilityRevision(0),
                lifetime: LifetimeScope::Runtime,
                visibility: VisibilityScope::default(),
                owner: OwnerRef::Runtime,
                services: Vec::new(),
                metadata: ProjectionMetadata::default(),
                facets: CapabilityFacets::new().with(CapabilityFacet::ProviderLifecycle),
            },
            self.provider_handle(),
        )
    }

    /// Take the single private control intake before sending the first Connect.
    /// A closed or saturated intake fences the provider generation.
    pub fn take_control(&self) -> Option<mpsc::Receiver<ProviderControl>> {
        self.0
            .control
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .take()
    }

    pub async fn ensure_ready(&self) -> StartResult {
        // Reserve first so claiming the common flight and submitting it have
        // no cancellation point between them.
        let permit = self
            .0
            .commands
            .reserve()
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        let mut result = {
            let mut flight = self
                .0
                .flight
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            if let Some(flight) = flight.as_ref() {
                flight.subscribe()
            } else {
                let (tx, rx) = watch::channel(None);
                *flight = Some(tx);
                permit.send(Command::Ensure(self.0.flight.clone()));
                rx
            }
        };
        let result = result
            .wait_for(Option::is_some)
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        result.clone().expect("start outcome is present")
    }

    /// Explicitly re-enable activation after an administrative stop.
    pub async fn start(&self) -> StartResult {
        let (reply, result) = oneshot::channel();
        self.send(Command::Start(reply)).await?;
        result.await.map_err(|_| ProviderError::Unavailable)?
    }

    pub async fn stop(&self) -> Result<(), ProviderError> {
        self.retire(false).await
    }

    pub async fn shutdown(&self) -> Result<(), ProviderError> {
        self.retire(true).await
    }

    /// Retire a matching live generation whose binding cleanup could not be
    /// confirmed. A stale caller cannot stop a replacement.
    pub async fn fail_generation(&self, generation: u64) -> Result<(), ProviderError> {
        let (reply, result) = oneshot::channel();
        self.send(Command::FailGeneration { generation, reply })
            .await?;
        result.await.map_err(|_| ProviderError::Unavailable)?
    }

    async fn retire(&self, shutdown: bool) -> Result<(), ProviderError> {
        let (reply, result) = oneshot::channel();
        self.send(Command::Stop { shutdown, reply }).await?;
        result.await.map_err(|_| ProviderError::Unavailable)?
    }

    /// Verify a changed enabled selection before committing it to configuration.
    pub async fn preflight(&self, desired: &McpProviderPolicy) -> Result<(), ProviderError> {
        if desired.enabled {
            verify(&self.0.server_exe, desired).await?;
        }
        Ok(())
    }

    pub(crate) async fn reserve_policy(
        &self,
        desired: McpProviderPolicy,
    ) -> Result<PendingProviderPolicy, ProviderError> {
        self.preflight(&desired).await?;
        let permit = self
            .0
            .commands
            .clone()
            .reserve_owned()
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        Ok(PendingProviderPolicy {
            permit,
            pending_retirements: self.0.pending_retirements.clone(),
            desired,
        })
    }

    pub async fn reconcile(&self, desired: McpProviderPolicy) -> ProviderReceipt {
        let (reply, result) = oneshot::channel();
        if self
            .send(Command::Reconcile { desired, reply })
            .await
            .is_ok()
        {
            if let Ok(receipt) = result.await {
                return receipt;
            }
        }
        ProviderReceipt {
            applied: false,
            ready: false,
            snapshot: self.snapshot(),
            error: Some(ProviderError::Unavailable),
        }
    }

    async fn send(&self, command: Command) -> Result<(), ProviderError> {
        let permit = self
            .0
            .commands
            .reserve()
            .await
            .map_err(|_| ProviderError::Unavailable)?;
        enqueue(command, &self.0.pending_retirements, |command| {
            permit.send(command);
        });
        Ok(())
    }
}

async fn verify(
    server_exe: &Path,
    policy: &McpProviderPolicy,
) -> Result<InstalledTerminalProvider, ProviderError> {
    let server_exe = server_exe.to_owned();
    let revision = policy.provider_revision.clone();
    tokio::task::spawn_blocking(move || resolve_mcp_provider(&server_exe, revision.as_deref()))
        .await
        .map_err(|error| ProviderError::Installation(error.to_string()))?
        .map_err(|error| ProviderError::Installation(error.to_string()))
}
