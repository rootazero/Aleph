use std::{future::Future, sync::Arc};

use async_trait::async_trait;
use tokio::{sync::OnceCell, time::Instant};
use tokio_util::sync::CancellationToken;

use crate::tools::ToolError;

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

    /// Pin a ready generation for preflight without triggering a cold start.
    fn try_acquire_ready(self: Arc<Self>) -> Option<ComputerUseCall> {
        None
    }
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

pub(crate) struct ComputerUseInvocation {
    name: String,
    admission: Arc<dyn ComputerUseAdmission>,
    cancel: CancellationToken,
    deadline: Instant,
    validate: Box<dyn Fn() -> Result<(), ToolError> + Send + Sync>,
    call: OnceCell<ComputerUseCall>,
}

impl ComputerUseInvocation {
    pub(crate) fn new(
        name: String,
        admission: Arc<dyn ComputerUseAdmission>,
        cancel: CancellationToken,
        deadline: Instant,
        validate: impl Fn() -> Result<(), ToolError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            name,
            admission,
            cancel,
            deadline,
            validate: Box::new(validate),
            call: OnceCell::new(),
        }
    }

    async fn ensure(&self, ready_only: bool) -> Result<(), ToolError> {
        self.call.get_or_try_init(|| async {
            (self.validate)()?;
            let call = if ready_only {
                self.admission.clone().try_acquire_ready().ok_or_else(|| ToolError::Execution {
                    name: self.name.clone(),
                    cause: "Observe the desktop before requesting an action that requires a native target.".into(),
                })?
            } else {
                self.admission.clone().acquire(self.cancel.clone(), self.deadline).await.map_err(|error| match error {
                    ComputerUseError::Cancelled => ToolError::Cancelled { name: self.name.clone() },
                    error => ToolError::Execution { name: self.name.clone(), cause: error.to_string() },
                })?
            };
            (self.validate)()?;
            Ok::<_, ToolError>(call)
        }).await?;
        Ok(())
    }
}

tokio::task_local! {
    static COMPUTER_USE_CALL: ComputerUseCall;
    static COMPUTER_USE_INVOCATION: Option<Arc<ComputerUseInvocation>>;
}

pub fn current_call() -> Option<ComputerUseCall> {
    COMPUTER_USE_CALL.try_with(Clone::clone).ok().or_else(|| {
        COMPUTER_USE_INVOCATION
            .try_with(|active| active.as_ref()?.call.get().cloned())
            .ok()
            .flatten()
    })
}

pub(crate) async fn ensure_current_call(ready_only: bool) -> Result<(), ToolError> {
    if let Ok(Some(invocation)) = COMPUTER_USE_INVOCATION.try_with(Clone::clone) {
        invocation.ensure(ready_only).await?;
    }
    Ok(())
}

pub(crate) async fn scope_invocation<F: Future>(
    invocation: Option<Arc<ComputerUseInvocation>>,
    work: F,
) -> F::Output {
    COMPUTER_USE_INVOCATION.scope(invocation, work).await
}

/// Tokio tasks do not inherit the invocation context from their parent.
pub(crate) async fn scope_optional_call<F: Future>(
    call: Option<ComputerUseCall>,
    work: F,
) -> F::Output {
    match call {
        Some(call) => scope_call(call, work).await,
        None => work.await,
    }
}

pub(crate) async fn scope_call<F: Future>(call: ComputerUseCall, work: F) -> F::Output {
    COMPUTER_USE_CALL.scope(call, work).await
}
