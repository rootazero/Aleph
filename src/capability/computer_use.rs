use std::{
    future::Future,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc,
    },
};

use aleph_desktop::{
    computer_use_ipc::{ProviderCapabilities, ProviderRequest, ProviderResponse},
    platform::ShellConsentIsolation,
    traits::ax::AxSubmissionGuard,
};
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
    "system",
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

    fn is_serving(&self) -> bool {
        true
    }

    async fn retire(&self, deadline: Instant) -> Result<(), ComputerUseResidual>;

    async fn invoke(
        &self,
        _request: ProviderRequest,
        _authorize: Option<AxSubmissionGuard>,
    ) -> Result<ProviderResponse, ComputerUseError> {
        Err(ComputerUseError::Unavailable(
            "no companion transport".into(),
        ))
    }

    fn is_native_serving(&self) -> bool {
        false
    }

    async fn isolate_shell_consent(&self) -> Result<ShellConsentIsolation, ComputerUseError> {
        Err(ComputerUseError::Unavailable(
            "no protected native Shell surface".into(),
        ))
    }

    fn capabilities(&self) -> ProviderCapabilities {
        ProviderCapabilities::default()
    }

    fn escape_sequence(&self) -> Option<u64> {
        None
    }
}

pub(crate) trait GenerationPin: Send + Sync {
    fn claim_submission(&self, commit: &mut dyn FnMut() -> bool) -> bool;
    fn try_claim_native(&self, _release: &mut dyn FnMut() -> bool) -> bool {
        false
    }
}

pub(crate) type SubmissionClaim = Box<dyn FnOnce() -> bool + Send>;

/// An invocation keeps the pin alive until its owned work settles.
#[derive(Clone)]
pub struct ComputerUseCall {
    generation: u64,
    runtime: Arc<dyn ComputerUseRuntime>,
    pin: Option<Arc<dyn GenerationPin>>,
    escape_baseline: Arc<AtomicU64>,
}

impl ComputerUseCall {
    pub fn new(generation: u64, runtime: Arc<dyn ComputerUseRuntime>) -> Self {
        let escape_baseline = Arc::new(AtomicU64::new(
            runtime.escape_sequence().unwrap_or_default(),
        ));
        Self {
            generation,
            runtime,
            pin: None,
            escape_baseline,
        }
    }

    pub(crate) fn with_pin(
        generation: u64,
        runtime: Arc<dyn ComputerUseRuntime>,
        pin: Arc<dyn GenerationPin>,
    ) -> Self {
        let mut call = Self::new(generation, runtime);
        call.pin = Some(pin);
        call
    }

    pub(crate) fn escape_changed(&self) -> bool {
        self.runtime
            .escape_sequence()
            .is_some_and(|sequence| sequence != self.escape_baseline.load(Ordering::SeqCst))
    }

    pub(crate) fn reset_escape(&self) {
        if let Some(sequence) = self.runtime.escape_sequence() {
            self.escape_baseline.store(sequence, Ordering::SeqCst);
        }
    }

    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub(crate) fn runtime(&self) -> &dyn ComputerUseRuntime {
        self.runtime.as_ref()
    }

    pub(crate) fn try_claim_native(&self, release: &mut dyn FnMut() -> bool) -> bool {
        self.pin
            .as_ref()
            .is_some_and(|pin| pin.try_claim_native(release))
    }

    fn claim_submission(&self, commit: Option<SubmissionClaim>) -> bool {
        let mut commit = commit;
        self.pin.as_ref().is_some_and(|pin| {
            pin.claim_submission(&mut || commit.take().is_none_or(|claim| claim()))
        })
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

pub(crate) fn submission_guard(
    guard: Option<AxSubmissionGuard>,
    commit: Option<SubmissionClaim>,
) -> Option<AxSubmissionGuard> {
    let call = current_call()?;
    let invocation = COMPUTER_USE_INVOCATION
        .try_with(Clone::clone)
        .ok()
        .flatten();
    Some(AxSubmissionGuard::new(move || async move {
        if let Some(guard) = guard {
            if guard.authorize().await.is_err() {
                return false;
            }
        }
        if let Some(invocation) = invocation {
            if invocation.cancel.is_cancelled()
                || (invocation.validate)().is_err()
                || Instant::now() >= invocation.deadline
            {
                return false;
            }
        }
        if call.escape_changed() {
            return false;
        }
        call.claim_submission(commit)
    }))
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
pub(crate) fn scope_optional_call<F: Future>(
    call: Option<ComputerUseCall>,
    work: F,
) -> impl Future<Output = F::Output> {
    let invocation = COMPUTER_USE_INVOCATION
        .try_with(Clone::clone)
        .ok()
        .flatten();
    COMPUTER_USE_INVOCATION.scope(invocation, async move {
        match call {
            Some(call) => scope_call(call, work).await,
            None => work.await,
        }
    })
}

pub(crate) async fn scope_call<F: Future>(call: ComputerUseCall, work: F) -> F::Output {
    COMPUTER_USE_CALL.scope(call, work).await
}
