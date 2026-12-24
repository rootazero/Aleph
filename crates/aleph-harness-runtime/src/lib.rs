//! Shared control flow for the native and companion Harnesses.

mod agent;
mod ports;
pub use agent::*;
pub use async_trait::async_trait;
pub use serde_json::Value;

pub use ports::{Limit, Turn, TurnContext, TurnDriver, TurnError, TurnOrder};

pub use tokio_util::sync::CancellationToken;

const MAX_FOLLOWUP_CONTINUATIONS: usize = 8;

#[derive(Debug, Clone)]
pub struct HarnessRunRequest<S> {
    pub session: S,
    pub max_iterations: Option<usize>,
    pub consecutive_failure_cap: Option<usize>,
    pub verifier_veto_cap: usize,
}

#[derive(Debug)]
pub struct HarnessOutcome<S, E> {
    pub session: S,
    pub reply_boundary: Option<u64>,
    pub iterations: usize,
    pub tool_calls: usize,
    pub result: Result<Completion, E>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Completion {
    Completed,
    HitLimit,
}

pub struct HarnessLoop;

impl HarnessLoop {
    pub async fn run<P: TurnDriver + ?Sized>(
        &self,
        request: HarnessRunRequest<P::Session>,
        ports: &mut P,
        cancel: &CancellationToken,
    ) -> Result<HarnessOutcome<P::Session, P::Error>, P::Error> {
        let mut session = request.session;
        let mut reply_boundary = ports.attach(&session).await;
        let mut counts = RunCounts::default();
        let result = loop {
            if cancel.is_cancelled() {
                break Err(ports.cancelled());
            }
            if request
                .max_iterations
                .is_some_and(|max| counts.iterations >= max)
            {
                ports
                    .finish_limit(
                        &session,
                        counts.iterations,
                        Limit::Iterations(counts.iterations),
                        cancel,
                    )
                    .await;
                break Ok(Completion::HitLimit);
            }
            if let Some(elapsed) = ports.stall_elapsed().await {
                ports
                    .finish_limit(&session, counts.iterations, Limit::Stall(elapsed), cancel)
                    .await;
                break Ok(Completion::HitLimit);
            }
            let turn = ports
                .advance(TurnContext {
                    session: &session,
                    iterations: counts.iterations,
                    tool_calls: counts.tool_calls,
                    cancel,
                })
                .await;
            match turn {
                Err(TurnError::TimedOut(elapsed)) => {
                    ports
                        .finish_limit(
                            &session,
                            counts.iterations,
                            Limit::TurnTimeout(elapsed),
                            cancel,
                        )
                        .await;
                    break Ok(Completion::HitLimit);
                }
                Err(TurnError::Failed(error)) => break Err(error),
                Ok(Turn::Continue {
                    executed,
                    vetoed,
                    split_child,
                }) => {
                    let split = split_child.is_some();
                    if let Some(child) = split_child {
                        session = child;
                        reply_boundary = ports.attach(&session).await;
                        ports.reset_prompt_boundary().await;
                    }
                    ports.record_activity().await;
                    counts.iterations = counts.iterations.saturating_add(1);
                    counts.tool_calls = counts.tool_calls.saturating_add(executed);
                    if !vetoed && !split {
                        // An unreadable tail ends the run, but through the
                        // outcome: the caller still settles and reports it.
                        let errors = match ports.tool_errors_in_turn(&session).await {
                            Ok(errors) => errors,
                            Err(error) => break Err(error),
                        };
                        match counts.observe_tool_errors(
                            errors,
                            executed,
                            request.consecutive_failure_cap,
                        ) {
                            FailureAction::Warn => ports.warn_consecutive_failures(&session).await,
                            FailureAction::Finish => {
                                let limit = Limit::ConsecutiveFailures(counts.failure_turns);
                                ports
                                    .finish_limit(&session, counts.iterations, limit, cancel)
                                    .await;
                                break Ok(Completion::HitLimit);
                            }
                            FailureAction::Continue => {}
                        }
                    }
                    if counts.observe_verifier(vetoed)
                        && counts.verifier_vetoes >= request.verifier_veto_cap
                    {
                        let limit = Limit::VerifierVeto(counts.verifier_vetoes);
                        ports
                            .finish_limit(&session, counts.iterations, limit, cancel)
                            .await;
                        break Ok(Completion::HitLimit);
                    }
                }
                Ok(Turn::Done) => {
                    // A user message can commit while the model is emitting its final answer.
                    if ports.hit_limit()
                        || counts.followups >= MAX_FOLLOWUP_CONTINUATIONS
                        || !ports.has_unanswered_user_message(&session).await
                    {
                        break Ok(Completion::Completed);
                    }
                    counts.followups += 1;
                    ports.record_activity().await;
                    counts.iterations = counts.iterations.saturating_add(1);
                }
            }
        };
        Ok(HarnessOutcome {
            session,
            reply_boundary,
            iterations: counts.iterations,
            tool_calls: counts.tool_calls,
            result,
        })
    }
}

#[derive(Default)]
struct RunCounts {
    iterations: usize,
    tool_calls: usize,
    failure_turns: usize,
    verifier_vetoes: usize,
    followups: usize,
}

enum FailureAction {
    Continue,
    Warn,
    Finish,
}

impl RunCounts {
    fn observe_tool_errors(
        &mut self,
        errors: usize,
        executed: usize,
        cap: Option<usize>,
    ) -> FailureAction {
        if errors == 0 {
            self.failure_turns = 0;
        } else if errors > executed {
            self.failure_turns = self.failure_turns.saturating_add(1);
            if let Some(cap) = cap {
                if self.failure_turns >= cap {
                    return FailureAction::Finish;
                }
                if cap > 1 && self.failure_turns == cap - 1 {
                    return FailureAction::Warn;
                }
            }
        }
        FailureAction::Continue
    }

    fn observe_verifier(&mut self, vetoed: bool) -> bool {
        self.verifier_vetoes = if vetoed {
            self.verifier_vetoes.saturating_add(1)
        } else {
            0
        };
        vetoed
    }
}
