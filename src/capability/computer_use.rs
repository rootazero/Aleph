use std::{future::Future, sync::Arc};

use async_trait::async_trait;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

pub(crate) const TOOL_NAMES: &[&str] = &[
    "desktop",
    "desktop_ax_query_focused",
    "desktop_ax_query_tree",
    "desktop_ax_query_by_role",
    "desktop_ax_snapshot",
    "desktop_som",
    "desktop_gui_locate",
    "desktop_check_permissions",
];

/// Present only on a canonical registration owned by the Computer Use provider.
#[async_trait]
pub trait ComputerUseAdmission: Send + Sync {
    async fn acquire(
        self: Arc<Self>,
        cancel: CancellationToken,
        deadline: Instant,
    ) -> Result<ComputerUseCall, ComputerUseError>;
}

#[async_trait]
pub trait ComputerUseRuntime: Send + Sync {
    fn revision(&self) -> &str;

    async fn retire(&self, deadline: Instant) -> Result<(), ComputerUseResidual>;
}

/// An invocation keeps the pin alive until its owned work settles.
#[derive(Clone)]
pub struct ComputerUseCall {
    generation: u64,
    _runtime: Arc<dyn ComputerUseRuntime>,
    _pin: Option<Arc<dyn Send + Sync>>,
}

impl ComputerUseCall {
    pub fn new(generation: u64, runtime: Arc<dyn ComputerUseRuntime>) -> Self {
        Self {
            generation,
            _runtime: runtime,
            _pin: None,
        }
    }

    pub(crate) fn with_pin(
        generation: u64,
        runtime: Arc<dyn ComputerUseRuntime>,
        pin: Arc<dyn Send + Sync>,
    ) -> Self {
        Self {
            generation,
            _runtime: runtime,
            _pin: Some(pin),
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }
}

#[derive(Clone, Debug, thiserror::Error)]
pub enum ComputerUseError {
    #[error("{0}")]
    Residual(ComputerUseResidual),
    #[error("Computer Use is disabled")]
    Disabled,
    #[error("Computer Use is unavailable: {0}")]
    Unavailable(String),
    #[error("Computer Use admission was cancelled")]
    Cancelled,
}

#[derive(Clone, Debug, thiserror::Error)]
#[error("Computer Use retirement could not be verified: {reason}")]
pub struct ComputerUseResidual {
    pub reason: String,
}

tokio::task_local! {
    static COMPUTER_USE_CALL: ComputerUseCall;
}

pub fn current_call() -> Option<ComputerUseCall> {
    COMPUTER_USE_CALL.try_with(Clone::clone).ok()
}

pub(crate) async fn scope_call<F: Future>(call: ComputerUseCall, work: F) -> F::Output {
    COMPUTER_USE_CALL.scope(call, work).await
}
