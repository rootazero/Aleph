//! Executes scoped Harness phases requested by an admitted Subagents worker.

use std::time::{Duration, Instant};

use aleph_harness_runtime::{Completion, HarnessOutcome, HarnessPorts, Limit, Turn, TurnError};
use aleph_protocol::subagents_provider::{
    HarnessCompletion, HarnessLimit, HarnessOperation, HarnessReply, HostOperation, HostResult,
    ProviderFault, TurnPhase,
};
use tokio::sync::{mpsc, oneshot};
use tokio_util::sync::CancellationToken;

use super::control::NativeControl;
use super::phases::{PhaseGate, TurnPhase as Boundary};
use super::{AgentHarness, HarnessCallback, HarnessError, SessionId};
use crate::session::service::SessionError;

pub(crate) struct HarnessCall {
    pub(crate) operation: HostOperation,
    pub(crate) cancel: CancellationToken,
    pub(crate) reply: oneshot::Sender<Result<HostResult, ProviderFault>>,
}

impl AgentHarness {
    pub(crate) fn remote_settings(
        &self,
        timeout_ms: u64,
        model: aleph_protocol::subagents_provider::ModelTarget,
    ) -> aleph_protocol::subagents_provider::ExecutionSettings {
        aleph_protocol::subagents_provider::ExecutionSettings {
            max_turns: self.deps.max_iterations.map(wire_count),
            timeout_ms,
            consecutive_failure_cap: self.deps.consecutive_failure_cap.map(wire_count),
            verifier_veto_cap: wire_count(self.deps.robustness_profile.steer_max),
            model,
            // Tool schemas remain on the Core side of the typed Act phase.
            tools: Vec::new(),
        }
    }

    /// Keep the real session, model and tool services in this caller's Core scope.
    pub(crate) async fn serve_child_harness(
        &self,
        mut session: SessionId,
        callback: &mut dyn HarnessCallback,
        calls: &mut mpsc::Receiver<HarnessCall>,
        cancel: &CancellationToken,
    ) -> Result<(), ProviderFault> {
        let _ = self.started_at.set(Instant::now());
        let mut control = NativeControl::new(self, callback);
        let mut reply_boundary = None;
        let mut opened = false;
        let mut finalized = false;
        let mut turn = 0_u64;
        let mut last_failure = None;
        let mut deferred = None;
        loop {
            let call = match deferred.take() {
                Some(call) => call,
                None => tokio::select! {
                    biased;
                    _ = cancel.cancelled() => return Err(ProviderFault::Cancelled),
                    call = calls.recv() => call.ok_or_else(disconnected)?,
                },
            };
            let HarnessCall {
                operation,
                cancel: call_cancel,
                reply,
            } = call;
            let session_key = session.to_key_string();
            let result = match operation {
                HostOperation::OpenScope if !opened => {
                    opened = true;
                    Ok(HostResult::Opened {
                        session: session_key,
                    })
                }
                HostOperation::CloseScope => {
                    let _ = reply.send(Ok(HostResult::Ack));
                    return Ok(());
                }
                _ if !opened || finalized => Err(invalid_phase()),
                HostOperation::Attach { session: requested } if requested == session_key => control
                    .attach(&session)
                    .await
                    .map(|head_seq| {
                        reply_boundary = Some(head_seq);
                        HostResult::Attached {
                            session: session_key,
                            head_seq,
                        }
                    })
                    .ok_or_else(|| ProviderFault::Unavailable("child session unavailable".into())),
                HostOperation::Harness(HarnessOperation::BeginTurn {
                    session: requested,
                    iterations,
                    tools,
                }) if requested == session_key => {
                    turn = turn.checked_add(1).ok_or_else(invalid_phase)?;
                    let phase = drive_turn(
                        &mut control,
                        &session,
                        calls,
                        call_cancel,
                        reply,
                        TurnRequest {
                            ordinal: turn,
                            iterations: iterations as usize,
                            tools: tools as usize,
                            owner: cancel,
                        },
                    )
                    .await;
                    if let Some(split) = phase.split {
                        session = split;
                        reply_boundary = None;
                    }
                    last_failure = phase.error;
                    deferred = phase.next;
                    continue;
                }
                HostOperation::Harness(HarnessOperation::Finalize {
                    session: requested,
                    reply_boundary: boundary,
                    iterations,
                    tools,
                    outcome,
                }) if requested == session_key && boundary == reply_boundary => {
                    finalized = true;
                    let outcome = HarnessOutcome {
                        session: session.clone(),
                        reply_boundary,
                        iterations: iterations as usize,
                        tool_calls: tools as usize,
                        result: outcome
                            .map(|completion| match completion {
                                HarnessCompletion::Completed => Completion::Completed,
                                HarnessCompletion::HitLimit => Completion::HitLimit,
                            })
                            .map_err(|fault| {
                                if fault == ProviderFault::Cancelled {
                                    control.cancelled()
                                } else {
                                    last_failure.take().unwrap_or_else(|| {
                                        HarnessError::Llm(crate::error::AlephError::network(
                                            "Subagents worker ended early",
                                        ))
                                    })
                                }
                            }),
                    };
                    let (_, text) = self.finish_run(outcome).await;
                    Ok(report(HarnessReply::Finalized {
                        text: text.unwrap_or_default(),
                    }))
                }
                HostOperation::Harness(operation) => {
                    control_call(
                        &mut control,
                        &session,
                        &session_key,
                        operation,
                        &call_cancel,
                    )
                    .await
                }
                _ => Err(invalid_phase()),
            };
            let _ = reply.send(result);
        }
    }
}

struct TurnRequest<'a> {
    ordinal: u64,
    iterations: usize,
    tools: usize,
    owner: &'a CancellationToken,
}

#[derive(Default)]
struct TurnResult {
    split: Option<SessionId>,
    error: Option<HarnessError>,
    next: Option<HarnessCall>,
}

async fn drive_turn(
    control: &mut NativeControl<'_>,
    session: &SessionId,
    calls: &mut mpsc::Receiver<HarnessCall>,
    mut call_cancel: CancellationToken,
    mut reply: oneshot::Sender<Result<HostResult, ProviderFault>>,
    request: TurnRequest<'_>,
) -> TurnResult {
    let cancel = request.owner.child_token();
    let (tx, mut phases) = mpsc::channel(1);
    let gate = PhaseGate(tx);
    let step = control.staged_turn(session, request.iterations, request.tools, &cancel, &gate);
    tokio::pin!(step);
    loop {
        tokio::select! {
            biased;
            result = &mut step => {
                let (result, hit_limit) = result;
                let (wire, completed) = match result {
                    Ok(Turn::Done) => (Ok(TurnPhase::Done { hit_limit }), TurnResult::default()),
                    Ok(Turn::Continue { executed, vetoed, split_child }) => (
                        Ok(TurnPhase::Continue { executed: wire_count(executed), vetoed, split_child: split_child.as_ref().map(SessionId::to_key_string) }),
                        TurnResult { split: split_child, ..TurnResult::default() },
                    ),
                    Err(TurnError::TimedOut(elapsed)) => (Ok(TurnPhase::ThinkTimeout { elapsed_ms: millis(elapsed) }), TurnResult::default()),
                    Err(TurnError::Failed(error)) => (Err(fault(&error)), TurnResult { error: Some(error), ..TurnResult::default() }),
                };
                let _ = reply.send(wire.map(|phase| report(HarnessReply::Turn(phase))));
                return completed;
            }
            phase = phases.recv() => {
                let Some(phase) = phase else { return TurnResult::default() };
                let (operation, response) = match phase.phase {
                    Boundary::Model => (HarnessOperation::InvokeModel { turn: request.ordinal }, TurnPhase::Model { turn: request.ordinal }),
                    Boundary::Tools => (HarnessOperation::ExecuteTools { turn: request.ordinal }, TurnPhase::Tools { turn: request.ordinal }),
                };
                let _ = reply.send(Ok(report(HarnessReply::Turn(response))));
                let next = tokio::select! {
                    biased;
                    _ = cancel.cancelled() => None,
                    next = calls.recv() => next,
                };
                match next {
                    Some(HarnessCall { operation: HostOperation::Harness(actual), cancel: next_cancel, reply: next_reply }) if actual == operation => {
                        call_cancel = next_cancel;
                        reply = next_reply;
                        let _ = phase.resume.send(());
                    }
                    next => return TurnResult { next, ..TurnResult::default() },
                }
            }
            _ = call_cancel.cancelled(), if !cancel.is_cancelled() => cancel.cancel(),
        }
    }
}

async fn control_call(
    control: &mut NativeControl<'_>,
    session: &SessionId,
    session_key: &str,
    operation: HarnessOperation,
    cancel: &CancellationToken,
) -> Result<HostResult, ProviderFault> {
    match operation {
        HarnessOperation::ResetPromptBoundary => control.reset_prompt_boundary().await,
        HarnessOperation::StallElapsed => {
            return Ok(report(HarnessReply::StallElapsed(
                control.stall_elapsed().await.map(millis),
            )))
        }
        HarnessOperation::RecordActivity => control.record_activity().await,
        HarnessOperation::ToolErrors { session: requested } if requested == session_key => {
            let count = control
                .tool_errors_in_turn(session)
                .await
                .map_err(|error| fault(&error))?;
            return Ok(report(HarnessReply::ToolErrors(wire_count(count))));
        }
        HarnessOperation::WarnConsecutiveFailures { session: requested }
            if requested == session_key =>
        {
            control.warn_consecutive_failures(session).await
        }
        HarnessOperation::HitLimit => {
            return Ok(report(HarnessReply::HitLimit(control.hit_limit())))
        }
        HarnessOperation::HasFollowup { session: requested } if requested == session_key => {
            return Ok(report(HarnessReply::HasFollowup(
                control.has_unanswered_user_message(session).await,
            )))
        }
        HarnessOperation::FinishLimit {
            session: requested,
            iterations,
            reason,
        } if requested == session_key => {
            let limit = match reason {
                HarnessLimit::Stall(ms) => Limit::Stall(Duration::from_millis(ms)),
                HarnessLimit::ThinkTimeout(ms) => Limit::TurnTimeout(Duration::from_millis(ms)),
                HarnessLimit::ConsecutiveFailures(count) => {
                    Limit::ConsecutiveFailures(count as usize)
                }
                HarnessLimit::VerifierVeto(count) => Limit::VerifierVeto(count as usize),
                HarnessLimit::Iterations(count) => Limit::Iterations(count as usize),
                HarnessLimit::CostBudget => return Err(invalid_phase()),
            };
            control
                .finish_limit(session, iterations as usize, limit, cancel)
                .await;
        }
        _ => return Err(invalid_phase()),
    }
    Ok(HostResult::Ack)
}

fn fault(error: &HarnessError) -> ProviderFault {
    match error {
        HarnessError::Cancelled => ProviderFault::Cancelled,
        HarnessError::Session(SessionError::AppendOutcomeUnknown(_)) => {
            ProviderFault::AppendOutcomeUnknown(error.to_string())
        }
        _ => ProviderFault::Unavailable(error.to_string()),
    }
}

fn wire_count(value: usize) -> u32 {
    value.try_into().unwrap_or(u32::MAX)
}

fn millis(value: Duration) -> u64 {
    value.as_millis().try_into().unwrap_or(u64::MAX)
}

fn report(reply: HarnessReply) -> HostResult {
    HostResult::Harness(reply)
}

fn invalid_phase() -> ProviderFault {
    ProviderFault::InvalidRequest("Subagents host phase is not allowed for this child".into())
}

fn disconnected() -> ProviderFault {
    ProviderFault::Unavailable("Subagents worker disconnected".into())
}
