use std::time::Duration;

use aleph_harness_runtime::{
    Completion, HarnessLoop, HarnessRunRequest, Limit, Turn, TurnDriver, TurnError,
};
use aleph_protocol::subagents_provider::{
    ChildHandle, ChildOutcome, HarnessCompletion, HarnessLimit, HarnessOperation, HarnessReply,
    HostOperation, HostResult, ProviderFault, StartChild, TurnPhase,
};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use crate::host::HostClient;

const CLEANUP_TIMEOUT: Duration = Duration::from_secs(4);

pub(crate) async fn run(
    host: HostClient,
    request: StartChild,
    cancel: CancellationToken,
) -> ChildOutcome {
    let child = request.child.handle;
    let deadline = tokio::time::sleep(Duration::from_millis(request.settings.timeout_ms));
    let mut run = Box::pin(run_harness(&host, request, &cancel));
    let (outcome, timed_out) = tokio::select! {
        outcome = &mut run => (outcome, false),
        _ = deadline => {
            cancel.cancel();
            (run.await, true)
        }
    };
    let cleanup_token = CancellationToken::new();
    let cleanup = host.call(child, HostOperation::CloseScope, &cleanup_token, None);
    match tokio::time::timeout(CLEANUP_TIMEOUT, cleanup).await {
        Ok(Ok(HostResult::Ack)) => {}
        Ok(Err(error)) => return ChildOutcome::Failed(error),
        Ok(Ok(_)) => return ChildOutcome::Failed(unexpected_reply()),
        Err(_) => {
            return ChildOutcome::Failed(ProviderFault::EffectOutcomeUnknown(
                "child scope cleanup timed out".into(),
            ))
        }
    }
    match outcome {
        Ok((text, turns)) => ChildOutcome::Completed { text, turns },
        Err(ProviderFault::Cancelled) if timed_out => {
            ChildOutcome::Failed(ProviderFault::DeadlineExceeded)
        }
        Err(ProviderFault::Cancelled) => ChildOutcome::Cancelled,
        Err(error) => ChildOutcome::Failed(error),
    }
}

async fn run_harness(
    host: &HostClient,
    request: StartChild,
    cancel: &CancellationToken,
) -> Result<(String, u32), ProviderFault> {
    let child = request.child.handle;
    let HostResult::Opened { session } = host
        .call(child, HostOperation::OpenScope, cancel, None)
        .await?
    else {
        return Err(unexpected_reply());
    };
    let mut ports = WorkerPorts {
        host,
        child,
        cancel,
        hit_limit: false,
        fault: None,
    };
    let settings = request.settings;
    let outcome = HarnessLoop
        .run(
            HarnessRunRequest {
                session,
                max_iterations: settings.max_turns.map(|value| value as usize),
                consecutive_failure_cap: settings
                    .consecutive_failure_cap
                    .map(|value| value as usize),
                verifier_veto_cap: settings.verifier_veto_cap as usize,
            },
            &mut ports,
            cancel,
        )
        .await?;
    let result = match ports.fault {
        Some(error) => Err(error),
        None => outcome.result,
    };
    let completion = result.map(|end| match end {
        Completion::Completed => HarnessCompletion::Completed,
        Completion::HitLimit => HarnessCompletion::HitLimit,
    });
    let iterations = wire_count(outcome.iterations);
    let finalize = HostOperation::Harness(HarnessOperation::Finalize {
        session: outcome.session,
        reply_boundary: outcome.reply_boundary,
        iterations,
        tools: wire_count(outcome.tool_calls),
        outcome: completion.clone(),
    });
    let cleanup = CancellationToken::new();
    let reply = tokio::time::timeout(CLEANUP_TIMEOUT, host.call(child, finalize, &cleanup, None))
        .await
        .map_err(|_| {
            ProviderFault::EffectOutcomeUnknown("child finalization timed out".into())
        })??;
    completion?;
    let HostResult::Harness(HarnessReply::Finalized { text }) = reply else {
        return Err(unexpected_reply());
    };
    Ok((text, iterations))
}

struct WorkerPorts<'a> {
    host: &'a HostClient,
    child: ChildHandle,
    cancel: &'a CancellationToken,
    hit_limit: bool,
    fault: Option<ProviderFault>,
}

impl WorkerPorts<'_> {
    async fn exchange(&self, operation: HarnessOperation) -> Result<HostResult, ProviderFault> {
        if let Some(error) = &self.fault {
            return Err(error.clone());
        }
        self.host
            .call(
                self.child,
                HostOperation::Harness(operation),
                self.cancel,
                None,
            )
            .await
    }

    async fn query<T>(
        &mut self,
        operation: HarnessOperation,
        read: impl FnOnce(HostResult) -> Option<T> + Send,
    ) -> Option<T> {
        match self
            .exchange(operation)
            .await
            .and_then(|reply| read(reply).ok_or_else(unexpected_reply))
        {
            Ok(value) => Some(value),
            Err(error) => {
                self.fault.get_or_insert(error);
                None
            }
        }
    }

    async fn notify(&mut self, operation: HarnessOperation) {
        self.query(operation, |reply| {
            matches!(reply, HostResult::Ack).then_some(())
        })
        .await;
    }
}

#[async_trait]
impl TurnDriver for WorkerPorts<'_> {
    type Session = String;
    type Error = ProviderFault;

    async fn attach(&mut self, session: &String) -> Option<u64> {
        let reply = self
            .host
            .call(
                self.child,
                HostOperation::Attach {
                    session: session.clone(),
                },
                self.cancel,
                None,
            )
            .await;
        match reply {
            Ok(HostResult::Attached {
                session: attached,
                head_seq,
            }) if attached == *session => Some(head_seq),
            other => {
                self.fault
                    .get_or_insert_with(|| other.err().unwrap_or_else(unexpected_reply));
                None
            }
        }
    }

    async fn reset_prompt_boundary(&mut self) {
        self.notify(HarnessOperation::ResetPromptBoundary).await;
    }

    async fn stall_elapsed(&mut self) -> Option<Duration> {
        self.query(HarnessOperation::StallElapsed, |reply| match reply {
            HostResult::Harness(HarnessReply::StallElapsed(elapsed)) => {
                Some(elapsed.map(Duration::from_millis))
            }
            _ => None,
        })
        .await
        .flatten()
    }

    async fn record_activity(&mut self) {
        self.notify(HarnessOperation::RecordActivity).await;
    }

    fn cancelled(&mut self) -> ProviderFault {
        ProviderFault::Cancelled
    }

    async fn advance(
        &mut self,
        ctx: aleph_harness_runtime::TurnContext<'_, Self::Session>,
    ) -> Result<Turn<Self::Session>, TurnError<Self::Error>> {
        let aleph_harness_runtime::TurnContext {
            session,
            iterations,
            tool_calls: tools,
            ..
        } = ctx;
        let mut order = aleph_harness_runtime::TurnOrder::default();
        let mut reply = self
            .exchange(HarnessOperation::BeginTurn {
                session: session.clone(),
                iterations: wire_count(iterations),
                tools: wire_count(tools),
            })
            .await
            .map_err(TurnError::Failed)?;
        if let HostResult::Harness(HarnessReply::Turn(TurnPhase::Model { turn })) = reply {
            if !order.model(turn) {
                return Err(TurnError::Failed(unexpected_reply()));
            }
            reply = self
                .exchange(HarnessOperation::InvokeModel { turn })
                .await
                .map_err(TurnError::Failed)?;
        }
        if let HostResult::Harness(HarnessReply::Turn(TurnPhase::Tools { turn })) = reply {
            if !order.tools(turn) {
                return Err(TurnError::Failed(unexpected_reply()));
            }
            reply = self
                .exchange(HarnessOperation::ExecuteTools { turn })
                .await
                .map_err(TurnError::Failed)?;
        }
        match reply {
            HostResult::Harness(HarnessReply::Turn(TurnPhase::Done { hit_limit })) => {
                self.hit_limit = hit_limit;
                Ok(Turn::Done)
            }
            HostResult::Harness(HarnessReply::Turn(TurnPhase::Continue {
                executed,
                vetoed,
                split_child,
            })) => Ok(Turn::Continue {
                executed: executed as usize,
                vetoed,
                split_child,
            }),
            HostResult::Harness(HarnessReply::Turn(TurnPhase::ThinkTimeout { elapsed_ms })) => {
                Err(TurnError::TimedOut(Duration::from_millis(elapsed_ms)))
            }
            _ => Err(TurnError::Failed(unexpected_reply())),
        }
    }

    async fn tool_errors_in_turn(&mut self, session: &String) -> Result<usize, ProviderFault> {
        match self
            .exchange(HarnessOperation::ToolErrors {
                session: session.clone(),
            })
            .await?
        {
            HostResult::Harness(HarnessReply::ToolErrors(count)) => Ok(count as usize),
            _ => Err(unexpected_reply()),
        }
    }

    async fn warn_consecutive_failures(&mut self, session: &String) {
        self.notify(HarnessOperation::WarnConsecutiveFailures {
            session: session.clone(),
        })
        .await;
    }

    fn hit_limit(&mut self) -> bool {
        self.hit_limit
    }

    async fn has_unanswered_user_message(&mut self, session: &String) -> bool {
        self.query(
            HarnessOperation::HasFollowup {
                session: session.clone(),
            },
            |reply| match reply {
                HostResult::Harness(HarnessReply::HasFollowup(value)) => Some(value),
                _ => None,
            },
        )
        .await
        .unwrap_or(false)
    }

    async fn finish_limit(
        &mut self,
        session: &String,
        iterations: usize,
        reason: Limit,
        _cancel: &CancellationToken,
    ) {
        let reason = match reason {
            Limit::Stall(elapsed) => {
                HarnessLimit::Stall(elapsed.as_millis().try_into().unwrap_or(u64::MAX))
            }
            Limit::TurnTimeout(elapsed) => {
                HarnessLimit::ThinkTimeout(elapsed.as_millis().try_into().unwrap_or(u64::MAX))
            }
            Limit::ConsecutiveFailures(turns) => {
                HarnessLimit::ConsecutiveFailures(wire_count(turns))
            }
            Limit::VerifierVeto(turns) => HarnessLimit::VerifierVeto(wire_count(turns)),
            Limit::Iterations(turns) => HarnessLimit::Iterations(wire_count(turns)),
        };
        self.notify(HarnessOperation::FinishLimit {
            session: session.clone(),
            iterations: wire_count(iterations),
            reason,
        })
        .await;
    }
}

fn wire_count(value: usize) -> u32 {
    value.try_into().unwrap_or(u32::MAX)
}

fn unexpected_reply() -> ProviderFault {
    ProviderFault::InvalidRequest("unexpected Core Harness response".into())
}
