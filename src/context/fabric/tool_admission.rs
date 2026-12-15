//! Host-scoped admission context for the existing tool-dispatch chokepoint.
//!
//! A delegated tool service may still carry its parent's TurnContext. The
//! harness scopes the actual SessionId here, so a child cannot borrow a
//! parent's context grant. Even a run without a fabric has its own session.

use super::{AdmissionOutcome, AuthenticatedCaller, ContextFabric, ContextFabricError};
use crate::tools::result_processing::RecoveryTools;
use crate::tools::result_store::ToolResultStore;
use serde_json::Value;
use std::future::Future;
use std::sync::Arc;
use tokio_util::sync::CancellationToken;

#[derive(Clone)]
struct AdmissionFrame {
    fabric: Option<Arc<ContextFabric>>,
    caller: AuthenticatedCaller,
    cancel: CancellationToken,
}

tokio::task_local! {
    static TOOL_ADMISSION: Result<AdmissionFrame, ContextFabricError>;
}

pub(crate) async fn with_tool_admission<F: Future>(
    fabric: Option<Arc<ContextFabric>>,
    session_id: String,
    cancel: CancellationToken,
    future: F,
) -> F::Output {
    let frame = AuthenticatedCaller::from_host_boundary(session_id)
        .map(|caller| AdmissionFrame {
            fabric,
            caller,
            cancel,
        })
        .map_err(ContextFabricError::Contract);
    TOOL_ADMISSION
        .scope(frame, async move {
            let result = future.await;
            notify_current_lifecycle(super::ContextLifecycleEvent::TurnEnd).await;
            result
        })
        .await
}

fn current_frame() -> Result<Option<AdmissionFrame>, ContextFabricError> {
    TOOL_ADMISSION
        .try_with(|frame| {
            frame
                .as_ref()
                .cloned()
                .map_err(|error| ContextFabricError::Handler(error.to_string()))
        })
        .ok()
        .transpose()
}

/// The actual harness session, including delegated child runs.
pub(crate) fn current_context_caller() -> Option<AuthenticatedCaller> {
    current_frame().ok().flatten().map(|frame| frame.caller)
}

pub(crate) fn current_session_store() -> Option<Arc<dyn crate::session::SessionEventStore>> {
    current_frame()
        .ok()?
        .and_then(|frame| frame.fabric)
        .and_then(|fabric| fabric.session_store())
        .or_else(crate::session::store::global_session_event_store)
}

/// Notify observers for the real scoped harness caller, carrying no raw data.
pub(crate) async fn notify_current_lifecycle(event: super::ContextLifecycleEvent) {
    if let Ok(Some(AdmissionFrame {
        fabric: Some(fabric),
        caller,
        cancel,
    })) = current_frame()
    {
        fabric.notify_lifecycle(event, &caller, Some(&cancel)).await;
    }
}

/// None preserves the existing native ingress path and its blocking offload.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn admit_scoped_tool_output(
    name: &str,
    call_id: &str,
    value: &mut Value,
    budget: Option<usize>,
    store: Option<&ToolResultStore>,
    recovery: RecoveryTools,
) -> Result<Option<(AdmissionOutcome, String)>, ContextFabricError> {
    let Some(frame) = current_frame()? else {
        return Ok(None);
    };
    if frame.cancel.is_cancelled() {
        return Err(ContextFabricError::Cancelled);
    }
    let Some(fabric) = frame.fabric else {
        let settings = current_session_store()
            .ok_or_else(|| ContextFabricError::Policy("session store unavailable".into()))?
            .context_policy(&frame.caller)
            .await
            .map_err(|error| ContextFabricError::Policy(error.to_string()))?;
        if frame.cancel.is_cancelled() {
            return Err(ContextFabricError::Cancelled);
        }
        if settings.mode == super::ContextMode::BuiltinAllowed {
            return Ok(None);
        }
        let result = ContextFabric::raw_tool_output(value);
        let original = result.text.clone();
        return Ok(Some((
            AdmissionOutcome {
                result,
                owner: super::ContextOwner::Raw,
                degraded: None,
            },
            original,
        )));
    };
    if !fabric.needs_scoped_admission(&frame.caller).await? {
        if frame.cancel.is_cancelled() {
            return Err(ContextFabricError::Cancelled);
        }
        return Ok(None);
    }
    let original = crate::providers::message::value_as_model_text(value).into_owned();
    fabric
        .admit_tool_output_with_context(
            "", // Select the live authorized owner at invocation.
            name,
            call_id,
            value,
            budget,
            store,
            recovery,
            &frame.caller,
            Some(&frame.cancel),
        )
        .await
        .map(|outcome| Some((outcome, original)))
}
