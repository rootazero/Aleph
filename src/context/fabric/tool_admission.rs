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
pub(crate) struct AdmissionFrame {
    pub(crate) fabric: Option<Arc<ContextFabric>>,
    pub(crate) caller: AuthenticatedCaller,
    pub(crate) cancel: CancellationToken,
}

tokio::task_local! {
    static TOOL_ADMISSION: Result<AdmissionFrame, Arc<ContextFabricError>>;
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
        .map_err(|error| Arc::new(ContextFabricError::Contract(error)));
    TOOL_ADMISSION
        .scope(frame, async move {
            let result = future.await;
            notify_current_lifecycle(super::ContextLifecycleEvent::TurnEnd).await;
            result
        })
        .await
}

/// Capture before spawning the already admitted handler. Preserve a denied
/// frame as well as a valid one. Only the caller owns the TurnEnd notification.
pub(crate) fn carry_tool_admission<F: Future>(future: F) -> impl Future<Output = F::Output> {
    let admission = TOOL_ADMISSION.try_with(Clone::clone).ok();
    let session = admission
        .as_ref()
        .and_then(|frame| frame.as_ref().ok())
        .map(|frame| frame.caller.session_id());
    let turn = session.and_then(crate::gateway::handoff::guard::tool_turn);
    let future = crate::context::compact::progress::carry(future);
    async move {
        let future = async move {
            match admission {
                Some(frame) => TOOL_ADMISSION.scope(frame, future).await,
                None => future.await,
            }
        };
        match turn {
            Some((run, turn)) => {
                crate::gateway::handoff::AdmittedTurn::scope(Some(turn), run, future).await
            }
            None => future.await,
        }
    }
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

/// Return an isolated child token. Never mask an invalid host frame as absence.
pub(crate) fn context_access() -> Result<Option<AdmissionFrame>, ContextFabricError> {
    Ok(current_frame()?.map(|mut frame| {
        frame.cancel = frame.cancel.child_token();
        frame
    }))
}

#[cfg(test)]
tokio::task_local! {pub(crate) static TEST_SESSION_STORE: Arc<dyn crate::session::SessionEventStore>;}

pub(crate) fn current_session_store() -> Option<Arc<dyn crate::session::SessionEventStore>> {
    current_frame()
        .ok()?
        .and_then(|frame| frame.fabric)
        .and_then(|fabric| fabric.session_store())
        .or_else(|| {
            #[cfg(test)]
            {
                TEST_SESSION_STORE.try_with(Arc::clone).ok()
            }
            #[cfg(not(test))]
            {
                crate::session::store::global_session_event_store()
            }
        })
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

/// Recheck at the cleaner boundary, including after blocking-pool queueing.
pub(crate) async fn native_ingress_allowed() -> impl Fn() -> bool + Send + 'static {
    let tokens = match current_frame() {
        Ok(None) => Some(None),
        Ok(Some(frame)) => {
            let settings = match current_session_store() {
                Some(store) => store.context_policy_lease(&frame.caller).await.ok(),
                None => None,
            };
            settings
                .filter(|(settings, _)| settings.mode == super::ContextMode::BuiltinAllowed)
                .map(|(_, policy)| Some((frame.cancel, policy)))
        }
        Err(_) => None,
    };
    move || match &tokens {
        Some(None) => true,
        Some(Some((cancel, policy))) => !cancel.is_cancelled() && !policy.is_cancelled(),
        None => false,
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
    delivery: &mut Option<super::PolicySnapshot>,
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
            *delivery = Some(native_policy(&frame.caller, settings));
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
    let policy = delivery.insert(fabric.policy_for(&frame.caller).await?);
    if !ContextFabric::needs_scoped_admission(policy) {
        if frame.cancel.is_cancelled() {
            return Err(ContextFabricError::Cancelled);
        }
        return Ok(None);
    }
    let original = crate::providers::message::value_as_model_text(value).into_owned();
    fabric
        .admit_tool_output_for_policy(
            "", // Select the live authorized owner at invocation.
            name,
            call_id,
            value,
            budget,
            store,
            recovery,
            &frame.caller,
            Some(&frame.cancel),
            policy,
        )
        .await
        .map(|outcome| Some((outcome, original)))
}

/// A host without a plugin fabric may only attest its own native policy.
pub(crate) fn native_policy(
    caller: &AuthenticatedCaller,
    settings: super::SessionContextPolicy,
) -> super::PolicySnapshot {
    super::PolicySnapshot {
        session_id: caller.session_id().into(),
        mode: settings.mode,
        policy_version: settings.version,
        session_epoch: settings.session_epoch,
        authorization_version: "native-only".into(),
        owners: vec![],
    }
}
