use std::sync::Arc;
use std::time::Duration;

use aleph_protocol::desktop_bridge::methods::ax::AxMutation;
use aleph_protocol::desktop_capability::{self as wire, *};
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{json, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use crate::approval::{with_call_identity, CallIdentity, OperatorApprovalRequester};
use crate::builtin_tools::desktop::DesktopOutput;
use crate::capability::zahir_facade::ZahirFacade;
use crate::config::types::policies::ExecTier;
use crate::gateway::handlers::HandlerRegistry;
use crate::gateway::protocol::{JsonRpcRequest, JsonRpcResponse};
use crate::tools::execution_journal::ExecutionJournal;
use crate::tools::runtime::LoopToolRegistry;
use crate::tools::scoped::ScopedToolService;
use crate::tools::service::{ToolError, ToolOutput, ToolService, ToolSource};
use crate::tools::ToolHandlerRegistry;

use super::session::{
    DesktopActionAdmission, DesktopActionTicket, DesktopBatchAdmission, DesktopBatchTicket,
    DesktopSession, DesktopSessions,
};
use super::{
    current_paired_desktop_principal, session_namespace, DesktopInvocation, PairedDesktopPrincipal,
};

const TOOLS: [&str; 3] = [
    "desktop",
    "desktop_ax_snapshot",
    "desktop_check_permissions",
];
const RESPONSE_WAIT: Duration = Duration::from_secs(5);

struct DesktopCapability {
    sessions: DesktopSessions,
    tools: Arc<LoopToolRegistry>,
    approvals: Option<Arc<OperatorApprovalRequester>>,
}

pub fn register_handlers(
    handlers: &mut HandlerRegistry,
    canonical: Arc<ToolHandlerRegistry>,
    facade: Arc<ZahirFacade>,
    approvals: Option<Arc<OperatorApprovalRequester>>,
) {
    let mut tools = LoopToolRegistry::new();
    tools.bind_canonical_registry(canonical.clone(), Arc::new(|_| false));
    tools.bind_canonical_facade(facade);
    let capability = Arc::new(DesktopCapability {
        sessions: DesktopSessions::default(),
        tools: Arc::new(tools),
        approvals,
    });
    for method in [
        wire::STATUS,
        wire::SESSION_OPEN,
        wire::SESSION_CLOSE,
        wire::WINDOWS,
        wire::SNAPSHOT,
        wire::ACT,
        wire::BATCH,
        wire::VERIFY,
        wire::SCREENSHOT,
    ] {
        let capability = Arc::clone(&capability);
        handlers.register(method, move |request| {
            let capability = Arc::clone(&capability);
            async move { capability.handle(request).await }
        });
    }
}

impl DesktopCapability {
    async fn handle(self: &Arc<Self>, request: JsonRpcRequest) -> JsonRpcResponse {
        let response = match self.dispatch(&request).await {
            Ok(response) => response,
            Err(code) => DesktopResponse {
                data: None,
                error: Some(command_error(code)),
            },
        };
        JsonRpcResponse::success(request.id, json!(response))
    }

    async fn dispatch(
        self: &Arc<Self>,
        request: &JsonRpcRequest,
    ) -> Result<DesktopResponse, DesktopErrorCode> {
        let principal =
            current_paired_desktop_principal().ok_or(DesktopErrorCode::PairingRequired)?;
        principal.with_active(|| ())?;
        let owner = &principal.user_id;
        match request.method.as_str() {
            wire::STATUS => {
                let params: DesktopStatusRequest = decode(request)?;
                match (params.session_id, params.request_id) {
                    (Some(session), Some(id)) if valid_request_id(&id) => {
                        match self.sessions.get_batch_receipt(owner, &session, &id) {
                            Ok(batch) => success(batch),
                            Err(DesktopErrorCode::RequestUnavailable) => {
                                success(self.sessions.get_receipt(owner, &session, &id)?)
                            }
                            Err(code) => Err(code),
                        }
                    }
                    (None, None) => {
                        let available = TOOLS.iter().all(|tool| self.available(tool));
                        if !available {
                            return Ok(DesktopResponse {
                                data: Some(json!({"available": false})),
                                error: Some(command_error(DesktopErrorCode::CapabilityUnavailable)),
                            });
                        }
                        let permissions =
                            self.observe(principal, None, TOOLS[2], json!({})).await?;
                        let mut preflight = observation(permissions)?;
                        preflight.data =
                            Some(json!({"available": true, "permissions": preflight.data}));
                        Ok(preflight)
                    }
                    _ => Err(DesktopErrorCode::InvalidInput),
                }
            }
            wire::SESSION_OPEN => {
                let _: DesktopSessionOpenRequest = decode(request)?;
                let opened = self.sessions.open(owner)?;
                let session = self.sessions.active(owner, &opened.session_id)?;
                tokio::spawn(async move {
                    session.cancellation.cancelled().await;
                    crate::builtin_tools::desktop::invalidate_reference_session(
                        &session_namespace(&session.id),
                    );
                });
                success(opened)
            }
            wire::SESSION_CLOSE => {
                let params: DesktopSessionRequest = decode(request)?;
                self.sessions.close(owner, &params.session_id)?;
                crate::builtin_tools::desktop::invalidate_reference_session(&session_namespace(
                    &params.session_id,
                ));
                success(json!({"session_id": params.session_id, "closed": true}))
            }
            wire::WINDOWS => {
                let params: DesktopSessionRequest = decode(request)?;
                let session = self.sessions.active(owner, &params.session_id)?;
                let output = self
                    .observe(
                        principal,
                        Some(session),
                        TOOLS[0],
                        json!({"action": "window_list"}),
                    )
                    .await?;
                observation(output)
            }
            wire::SNAPSHOT => {
                let params: DesktopSnapshotRequest = decode(request)?;
                validate_pid(params.pid)?;
                let session = self.sessions.active(owner, &params.session_id)?;
                self.snapshot(principal, session, params.pid, params.window_id)
                    .await
            }
            wire::ACT => {
                let params: DesktopActRequest = decode(request)?;
                let receipt = match self.sessions.admit_action(owner, &params)? {
                    DesktopActionAdmission::Existing(receipt) => receipt,
                    DesktopActionAdmission::New(ticket) => {
                        let capability = Arc::clone(self);
                        let worker = ticket.clone();
                        let until = Instant::now() + RESPONSE_WAIT;
                        tokio::spawn(async move {
                            capability.run_action(principal, worker, params).await
                        });
                        ticket.wait(until).await
                    }
                };
                let error = match receipt.state {
                    DesktopReceiptState::Succeeded => None,
                    DesktopReceiptState::Pending => {
                        Some(command_error(DesktopErrorCode::ActionPending))
                    }
                    _ => receipt.error.clone(),
                };
                Ok(DesktopResponse {
                    data: Some(json!(receipt)),
                    error,
                })
            }
            wire::BATCH => {
                // Measure the received plan before deserialization can discard unknown fields.
                let plan = request
                    .params
                    .as_ref()
                    .and_then(|params| params.get("plan"))
                    .ok_or(DesktopErrorCode::InvalidInput)?;
                if !wire::batch_json_fits_limit(plan) {
                    return Err(DesktopErrorCode::InvalidInput);
                }
                let params: DesktopBatchRequest = decode(request)?;
                let admission = self.sessions.admit_batch(owner, &params, || {
                    let scope = session_namespace(&params.session_id);
                    let tokens = params
                        .plan
                        .actions
                        .iter()
                        .map(|action| action.element.as_str());
                    if crate::builtin_tools::desktop::all_references_resolve(&scope, tokens) {
                        Ok(())
                    } else {
                        Err(DesktopErrorCode::StaleReference)
                    }
                })?;
                let receipt = match admission {
                    DesktopBatchAdmission::Existing(receipt) => receipt,
                    DesktopBatchAdmission::New(ticket) => {
                        let capability = Arc::clone(self);
                        let worker = ticket.clone();
                        let until = Instant::now() + RESPONSE_WAIT;
                        tokio::spawn(async move {
                            capability.run_batch(principal, worker, params.plan).await;
                        });
                        ticket.wait(until).await
                    }
                };
                let error = if receipt.state == DesktopReceiptState::Pending {
                    Some(command_error(DesktopErrorCode::ActionPending))
                } else {
                    receipt.error.clone()
                };
                Ok(DesktopResponse {
                    data: Some(json!(receipt)),
                    error,
                })
            }
            wire::VERIFY => {
                let params: DesktopVerifyRequest = decode(request)?;
                validate_pid(params.pid)?;
                let session = self.sessions.active(owner, &params.session_id)?;
                self.verify(principal, session, params).await
            }
            wire::SCREENSHOT => {
                let params: DesktopScreenshotRequest = decode(request)?;
                let session = self.sessions.active(owner, &params.session_id)?;
                let input = match params.target {
                    wire::DesktopCaptureTarget::Display { display_id } => {
                        json!({"action": "screenshot", "display_id": display_id})
                    }
                    wire::DesktopCaptureTarget::Window { pid, window_id } => {
                        validate_pid(pid)?;
                        if window_id == 0 {
                            return Err(DesktopErrorCode::InvalidInput);
                        }
                        json!({"action": "screenshot", "pid": pid, "window_id": window_id})
                    }
                };
                let mut output = self
                    .observe(principal, Some(session), TOOLS[0], input)
                    .await?;
                // A screenshot carries one image. Return the bytes that the
                // scoped service moved into the model image channel.
                if let ([image], Some(payload)) = (
                    output.metadata.images.as_mut_slice(),
                    output.value.pointer_mut("/data/image_base64"),
                ) {
                    *payload = Value::String(std::mem::take(&mut image.data));
                }
                observation(output)
            }
            _ => Err(DesktopErrorCode::InvalidInput),
        }
    }

    fn available(&self, tool: &str) -> bool {
        self.tools.canonical_registry().is_some_and(|registry| {
            registry
                .canonical_publication()
                .capture_entry(tool)
                .is_some_and(|lease| matches!(lease.entry().descriptor.source, ToolSource::Builtin))
        })
    }

    async fn observe(
        &self,
        principal: PairedDesktopPrincipal,
        session: Option<DesktopSession>,
        tool: &str,
        input: Value,
    ) -> Result<ToolOutput, DesktopErrorCode> {
        principal.with_active(|| ())?;
        let cancel = session
            .as_ref()
            .map_or_else(CancellationToken::new, |session| {
                session.cancellation.clone()
            });
        let service = self.service(
            DesktopInvocation {
                principal,
                session,
                ticket: None,
                capture: None,
            },
            tool,
        )?;
        let identity = CallIdentity {
            turn_id: uuid::Uuid::new_v4(),
            call_id: uuid::Uuid::new_v4().to_string(),
        };
        with_call_identity(
            Some(identity),
            service.execute_with_cancel(tool, input, cancel),
        )
        .await
        .map_err(tool_error_code)
    }

    fn service(
        &self,
        invocation: DesktopInvocation,
        tool: &str,
    ) -> Result<ScopedToolService, DesktopErrorCode> {
        if !self.available(tool) {
            return Err(DesktopErrorCode::CapabilityUnavailable);
        }
        let service = ScopedToolService::new(
            self.tools.clone(),
            TOOLS.into_iter().map(str::to_owned).collect(),
        )
        .with_live_builtin_allowlist(&TOOLS)
        .with_exec_tier(ExecTier::Auto)
        .with_structured_rpc_transport()
        .with_desktop_invocation(invocation);
        Ok(match &self.approvals {
            Some(approvals) => service.with_operator_approval(approvals.clone()),
            None => service,
        })
    }

    async fn snapshot(
        &self,
        principal: PairedDesktopPrincipal,
        session: DesktopSession,
        pid: i32,
        window_id: Option<u64>,
    ) -> Result<DesktopResponse, DesktopErrorCode> {
        let output = self
            .observe(
                principal,
                Some(session),
                TOOLS[1],
                json!({"pid": pid, "window_id": window_id}),
            )
            .await?;
        observation(output)
    }

    async fn verify(
        &self,
        principal: PairedDesktopPrincipal,
        session: DesktopSession,
        params: DesktopVerifyRequest,
    ) -> Result<DesktopResponse, DesktopErrorCode> {
        let output = self
            .observe(
                principal,
                Some(session),
                TOOLS[0],
                json!({
                    "action": "verify_state", "pid": params.pid, "window_id": params.window_id,
                    "expect": params.expect, "timeout_ms": params.timeout_ms,
                    "stable_samples": params.stable_samples,
                }),
            )
            .await?;
        let mut result = observation(output)?;
        if result.error.is_none() {
            result.error = match result
                .data
                .as_ref()
                .and_then(|data| data["status"].as_str())
            {
                Some("satisfied") => None,
                Some("unsatisfied") => Some(command_error(DesktopErrorCode::VerifyMismatch)),
                _ => Some(command_error(DesktopErrorCode::VerifyUnknown)),
            };
        }
        Ok(result)
    }

    async fn run_batch(
        &self,
        principal: PairedDesktopPrincipal,
        batch: DesktopBatchTicket,
        plan: DesktopBatchPlan,
    ) {
        for (index, action) in plan.actions.into_iter().enumerate() {
            let ticket = principal
                .with_active(|| batch.start_step(index))
                .and_then(|value| value);
            let ticket = match ticket {
                Ok(ticket) => ticket,
                Err(code) => {
                    batch.finish(
                        DesktopReceiptState::Refused,
                        Some(command_error(code)),
                        None,
                    );
                    return;
                }
            };
            let current = ticket.current();
            self.run_action(
                principal.clone(),
                ticket.clone(),
                DesktopActRequest {
                    session_id: current.session_id,
                    request_id: current.request_id,
                    element: action.element,
                    mutation: action.mutation,
                },
            )
            .await;
            let receipt = ticket.current();
            let state = receipt.state;
            let error = receipt.error.clone();
            batch.record_step(index, receipt);
            if state != DesktopReceiptState::Succeeded {
                batch.finish(state, error, None);
                return;
            }
        }
        let Some(observe) = plan.observe else {
            batch.finish(DesktopReceiptState::Succeeded, None, None);
            return;
        };
        let result = self.batch_observe(principal, &batch.session, observe).await;
        let response = result.unwrap_or_else(|code| DesktopResponse {
            data: None,
            error: Some(command_error(code)),
        });
        let (state, error, observation) = match response.error {
            Some(error) => (
                DesktopReceiptState::Failed,
                Some(error.clone()),
                DesktopBatchObservationReceipt::Failed {
                    error,
                    data: response.data,
                    recovery: None,
                },
            ),
            None => (
                DesktopReceiptState::Succeeded,
                None,
                DesktopBatchObservationReceipt::Completed {
                    data: response.data,
                    recovery: None,
                },
            ),
        };
        batch.finish(state, error, Some(observation));
    }

    async fn batch_observe(
        &self,
        principal: PairedDesktopPrincipal,
        session: &DesktopSession,
        observe: DesktopBatchObservation,
    ) -> Result<DesktopResponse, DesktopErrorCode> {
        let session = self.sessions.active(&principal.user_id, &session.id)?;
        let result = match observe {
            DesktopBatchObservation::Snapshot { pid, window_id } => {
                self.snapshot(principal.clone(), session, pid, window_id)
                    .await
            }
            DesktopBatchObservation::Verify {
                pid,
                window_id,
                expect,
                timeout_ms,
                stable_samples,
            } => {
                let request = DesktopVerifyRequest {
                    session_id: session.id.clone(),
                    pid,
                    window_id,
                    expect,
                    timeout_ms,
                    stable_samples,
                };
                self.verify(principal.clone(), session, request).await
            }
        }?;
        principal.with_active(|| result)
    }

    async fn run_action(
        &self,
        principal: PairedDesktopPrincipal,
        ticket: DesktopActionTicket,
        params: DesktopActRequest,
    ) {
        let cancel = CancellationToken::new();
        let execute =
            self.execute_action(principal.clone(), ticket.clone(), params, cancel.clone());
        tokio::pin!(execute);
        let result = tokio::select! {
            result = &mut execute => result,
            () = ticket.wait_for_claim_or_settlement() => {
                if ticket.current().state == DesktopReceiptState::Refused {
                    ticket.approval_cancel.cancel();
                    cancel.cancel();
                }
                execute.await
            },
            code = wait_for_pre_submission_refusal(&principal, &ticket) => {
                if ticket.refuse_before_submission(command_error(code))
                    || ticket.current().state == DesktopReceiptState::Refused
                {
                    ticket.approval_cancel.cancel();
                    cancel.cancel();
                }
                execute.await
            }
        };
        let claimed = ticket.current().delivery != DesktopDelivery::Undelivered;
        match result {
            Ok(output) if claimed && output.success => {
                let effect = output
                    .data
                    .as_ref()
                    .and_then(|value| serde_json::from_value(value["effect"].clone()).ok());
                ticket.settle(DesktopReceiptState::Succeeded, effect, None);
            }
            Ok(output) => {
                let code = output_code(&output);
                let native_refusal = matches!(
                    output.data.as_ref().and_then(|data| data["code"].as_str()),
                    Some("prewrite_stale_reference" | "submission_refused")
                );
                settle_error(&ticket, claimed && !native_refusal, code);
            }
            Err(code) => settle_error(&ticket, claimed, code),
        }
    }

    async fn execute_action(
        &self,
        principal: PairedDesktopPrincipal,
        ticket: DesktopActionTicket,
        params: DesktopActRequest,
        cancel: CancellationToken,
    ) -> Result<DesktopOutput, DesktopErrorCode> {
        let invocation = DesktopInvocation {
            principal: principal.clone(),
            session: Some(ticket.session.clone()),
            ticket: Some(ticket),
            capture: None,
        };
        let service = self.service(invocation, TOOLS[0])?;
        let input = match params.mutation {
            AxMutation::SetValue { value } => {
                json!({"action": "set_value", "element": params.element, "text": value})
            }
            AxMutation::Perform { action } => {
                json!({"action": "ax_action", "element": params.element, "ax_action_name": action})
            }
        };
        let journal = ExecutionJournal::start_operation(TOOLS[0], Some(principal.user_id))
            .await
            .map_err(|_| DesktopErrorCode::OperationFailed)?;
        // Session cancellation ends approval and the unsubmitted native claim.
        // The already-submitted worker keeps its independent settlement lifetime.
        let result = ExecutionJournal::scope(
            Some(journal.clone()),
            service.execute_with_cancel(TOOLS[0], input, cancel),
        )
        .await
        .map_err(|_| DesktopErrorCode::DeliveryUnknown)?
        .map_err(tool_error_code)
        .and_then(|output| {
            serde_json::from_value::<DesktopOutput>(output.value)
                .map_err(|_| DesktopErrorCode::DeliveryUnknown)
        });
        let succeeded = result.as_ref().is_ok_and(|output| output.success);
        let _ = journal.finish_operation(succeeded).await;
        result
    }
}

async fn wait_for_pre_submission_refusal(
    principal: &PairedDesktopPrincipal,
    ticket: &DesktopActionTicket,
) -> DesktopErrorCode {
    // The final native claim and SecurityStore changes are serialized. This
    // check also releases blocked preflight and approval calls after revocation.
    let mut recheck = tokio::time::interval(Duration::from_millis(250));
    loop {
        tokio::select! {
            biased;
            () = ticket.session.cancellation.cancelled() => return DesktopErrorCode::SessionUnavailable,
            () = tokio::time::sleep_until(ticket.deadline) => {
                return if Instant::now() >= ticket.session.expires {
                    DesktopErrorCode::SessionUnavailable
                } else {
                    DesktopErrorCode::ApprovalRefused
                };
            }
            _ = recheck.tick() => {
                if let Err(code) = principal.with_active(|| ()) {
                    return code;
                }
            }
        }
    }
}

fn decode<T: DeserializeOwned>(request: &JsonRpcRequest) -> Result<T, DesktopErrorCode> {
    serde_json::from_value(request.params.clone().unwrap_or_else(|| json!({})))
        .map_err(|_| DesktopErrorCode::InvalidInput)
}

fn validate_pid(pid: i32) -> Result<(), DesktopErrorCode> {
    (pid > 0)
        .then_some(())
        .ok_or(DesktopErrorCode::InvalidInput)
}

fn success(data: impl Serialize) -> Result<DesktopResponse, DesktopErrorCode> {
    let data = serde_json::to_value(data).map_err(|_| DesktopErrorCode::OperationFailed)?;
    Ok(DesktopResponse {
        data: Some(data),
        error: None,
    })
}

fn observation(output: ToolOutput) -> Result<DesktopResponse, DesktopErrorCode> {
    let output: DesktopOutput =
        serde_json::from_value(output.value).map_err(|_| DesktopErrorCode::OperationFailed)?;
    Ok(DesktopResponse {
        error: (!output.success).then(|| command_error(output_code(&output))),
        data: output.data,
    })
}

fn output_code(output: &DesktopOutput) -> DesktopErrorCode {
    use DesktopErrorCode as Code;
    let code = output.data.as_ref().and_then(|data| data.get("code"));
    if let Some(typed) = code.and_then(|code| serde_json::from_value(code.clone()).ok()) {
        return typed;
    }
    match code.and_then(Value::as_str) {
        Some("invalid_reference" | "conflicting_reference_target" | "invalid_input") => {
            Code::InvalidInput
        }
        Some("stale_reference" | "prewrite_stale_reference") => Code::StaleReference,
        Some("window_scope_unsupported") => Code::WindowScopeUnsupported,
        Some("ambiguous_target") => Code::AmbiguousTarget,
        Some("wrong_owner" | "target_unavailable" | "action_unsupported" | "element_disabled") => {
            Code::TargetUnavailable
        }
        Some("action_pending") => Code::ActionPending,
        Some("action_interrupted") => Code::ActionInterrupted,
        Some("native_action_unsettled" | "action_outcome_unknown") => Code::DeliveryUnknown,
        Some("reference_unsupported") => Code::CapabilityUnavailable,
        Some("submission_refused") => Code::PermissionDenied,
        _ => Code::OperationFailed,
    }
}

fn tool_error_code(error: ToolError) -> DesktopErrorCode {
    match error {
        ToolError::PermissionDenied { .. } => DesktopErrorCode::PermissionDenied,
        ToolError::NotFound { .. } => DesktopErrorCode::CapabilityUnavailable,
        _ => DesktopErrorCode::OperationFailed,
    }
}

fn settle_error(ticket: &DesktopActionTicket, may_have_written: bool, mut code: DesktopErrorCode) {
    // An enclosing failure after the claim is ambiguous unless the provider
    // supplied evidence of a refusal or a completed native call.
    let state = if may_have_written
        && matches!(
            code,
            DesktopErrorCode::DeliveryUnknown
                | DesktopErrorCode::OperationFailed
                | DesktopErrorCode::PermissionDenied
        ) {
        code = DesktopErrorCode::DeliveryUnknown;
        DesktopReceiptState::Unknown
    } else if may_have_written {
        DesktopReceiptState::Failed
    } else {
        if code == DesktopErrorCode::DeliveryUnknown {
            code = DesktopErrorCode::OperationFailed;
        }
        DesktopReceiptState::Refused
    };
    ticket.settle(state, None, Some(command_error(code)));
}

pub(super) fn command_error(code: DesktopErrorCode) -> DesktopCommandError {
    use DesktopErrorCode as Code;
    let (message, recovery) = match code {
        Code::InvalidInput => ("Invalid desktop arguments.", None),
        Code::PairingRequired => (
            "A user-bound paired operator device is required.",
            Some(DesktopRecovery::PairDevice),
        ),
        Code::PermissionDenied => ("Desktop permission was refused.", None),
        Code::CapabilityUnavailable => ("The requested desktop capability is unavailable.", None),
        Code::SessionUnavailable => (
            "The desktop session is unavailable.",
            Some(DesktopRecovery::OpenSession),
        ),
        Code::CapacityExceeded => ("Desktop capacity has been reached.", None),
        Code::RequestConflict => (
            "This action ID already names a different request.",
            Some(DesktopRecovery::LookupReceipt),
        ),
        Code::RequestUnavailable => ("The requested receipt is unavailable.", None),
        Code::StaleReference => (
            "The accessibility reference is stale.",
            Some(DesktopRecovery::TakeSnapshot),
        ),
        Code::WindowScopeUnsupported => ("The provider cannot observe this exact window.", None),
        Code::AmbiguousTarget => (
            "The desktop target is ambiguous.",
            Some(DesktopRecovery::PickWindow),
        ),
        Code::TargetUnavailable => ("The accessibility target or action is unavailable.", None),
        Code::ApprovalRefused => ("Single-use operator approval was refused or expired.", None),
        Code::ActionInterrupted => ("Escape interrupted the desktop batch.", None),
        Code::ActionPending => (
            "A desktop action is pending.",
            Some(DesktopRecovery::LookupReceipt),
        ),
        Code::DeliveryUnknown => (
            "The native action outcome is unknown.",
            Some(DesktopRecovery::VerifyState),
        ),
        Code::VerifyMismatch => ("The requested desktop condition was not satisfied.", None),
        Code::VerifyUnknown => (
            "The available desktop evidence did not establish the condition.",
            None,
        ),
        Code::OperationFailed | Code::TransportFailed => ("The desktop operation failed.", None),
    };
    DesktopCommandError {
        code,
        message: message.into(),
        recovery,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::capability::computer_use::{
        current_call, ComputerUseAdmission, ComputerUseCall, ComputerUseError, ComputerUseResidual,
        ComputerUseRuntime,
    };
    use crate::capability::ownership::OwnershipTree;
    use crate::gateway::security::{store::UserRole, DeviceTokenManager, SecurityStore};
    use crate::tools::handlers::{builtin::BuiltinHandler, ToolHandler};
    use crate::tools::registry::ToolHandlerRegistry;
    use crate::tools::service::{ToolDefinition, ToolOutput};

    struct FakeProvider;

    #[async_trait::async_trait]
    impl ComputerUseAdmission for FakeProvider {
        async fn acquire(
            self: Arc<Self>,
            _: CancellationToken,
            _: Instant,
        ) -> Result<ComputerUseCall, ComputerUseError> {
            Ok(ComputerUseCall::new(7, self))
        }
    }

    #[async_trait::async_trait]
    impl ComputerUseRuntime for FakeProvider {
        fn revision(&self) -> &str {
            "paired-test"
        }

        async fn retire(&self, _: Instant) -> Result<(), ComputerUseResidual> {
            Ok(())
        }
    }

    struct WindowListHandler(ToolDefinition);

    #[async_trait::async_trait]
    impl ToolHandler for WindowListHandler {
        fn definition(&self) -> ToolDefinition {
            self.0.clone()
        }

        async fn invoke(&self, input: Value) -> Result<ToolOutput, ToolError> {
            assert_eq!(input["action"], "window_list");
            crate::capability::computer_use::ensure_current_call(false).await?;
            assert_eq!(current_call().map(|call| call.generation()), Some(7));
            Ok(ToolOutput {
                value: json!(DesktopOutput {
                    success: true,
                    data: Some(json!({ "windows": [] })),
                    message: None,
                }),
                metadata: Default::default(),
            })
        }
    }

    #[tokio::test]
    async fn paired_builtin_availability_tracks_late_canonical_publication_and_withdrawal() {
        let canonical = Arc::new(ToolHandlerRegistry::new());
        let facade = ZahirFacade::new(canonical.as_ref().clone(), Arc::new(OwnershipTree::new()));
        let mut handlers = HandlerRegistry::new();
        register_handlers(&mut handlers, canonical.clone(), facade, None);
        let definition = BuiltinHandler::new(
            TOOLS[0].to_owned(),
            Arc::new(crate::builtin_tools::desktop::DesktopTool::new()),
        )
        .definition();
        canonical
            .register_computer_use(
                crate::tools::descriptor::ToolCapabilityDescriptor::from_definition(&definition, 0),
                Arc::new(WindowListHandler(definition)),
                Some(1200),
                Arc::new(FakeProvider),
            )
            .unwrap();
        let store = Arc::new(SecurityStore::in_memory().unwrap());
        store
            .create_user("operator", "Operator", UserRole::Admin)
            .unwrap();
        let tokens = DeviceTokenManager::new(store.clone());
        let ticket = tokens
            .create_bootstrap_ticket(None, Some("operator"))
            .unwrap();
        let token = tokens
            .exchange_bootstrap_ticket(&ticket, None, None, None)
            .unwrap();
        let row = tokens
            .validate_device_token(&token.device_token)
            .unwrap()
            .unwrap();
        let principal = PairedDesktopPrincipal {
            store,
            token_id: row.token_id,
            device_id: row.device_id,
            user_id: "operator".into(),
            connection_id: "paired-test".into(),
        };
        crate::gateway::caller_identity::with_verified_caller_identity(
            Some("operator".into()),
            Some("operator".into()),
            false,
            Some("paired-test".into()),
            Some("operator".into()),
            super::super::PAIRED_DESKTOP_PRINCIPAL.scope(Some(principal), async {
                let request =
                    JsonRpcRequest::new(wire::SESSION_OPEN, Some(json!({})), Some(json!(1)));
                let opened: DesktopResponse =
                    serde_json::from_value(handlers.handle(&request).await.result.unwrap())
                        .unwrap();
                let session_id = &opened.data.unwrap()["session_id"];
                let request = JsonRpcRequest::new(
                    wire::WINDOWS,
                    Some(json!({ "session_id": session_id })),
                    Some(json!(2)),
                );
                let result: DesktopResponse =
                    serde_json::from_value(handlers.handle(&request).await.result.unwrap())
                        .unwrap();
                assert!(result.error.is_none(), "{:?}", result.error);
                assert_eq!(result.data, Some(json!({ "windows": [] })));

                assert!(canonical.unregister(TOOLS[0]).is_some());
                let result: DesktopResponse =
                    serde_json::from_value(handlers.handle(&request).await.result.unwrap())
                        .unwrap();
                assert_eq!(
                    result.error.unwrap().code,
                    DesktopErrorCode::CapabilityUnavailable
                );
            }),
        )
        .await;
    }
}
