use std::collections::VecDeque;
use std::time::Duration;

use aleph_harness_runtime::{Limit, Turn, TurnDriver, TurnError};
use async_trait::async_trait;
use tokio_util::sync::CancellationToken;

use super::phases::PhaseGate;
use super::think::{GraceReason, MAX_OUTPUT_TOKENS_RECOVERY_LIMIT};
use super::{AgentHarness, HarnessCallback, HarnessError, Ordering, SessionEvent, SessionId};
use crate::harness::trait_def::{TurnState, TurnStep};
use crate::orchestrator::dispatch::TerminateReason;
use crate::verification::{ToolCallSummary, TOOL_HISTORY_WINDOW};

pub(super) struct NativeControl<'a> {
    harness: &'a AgentHarness,
    callback: &'a mut dyn HarnessCallback,
    history: VecDeque<ToolCallSummary>,
    /// Turns in a row whose response was cut off before it finished.
    truncated_turns: u32,
    /// The last turn was cut off: its tool calls never ran, so its tail says
    /// nothing about whether tools are failing.
    last_turn_truncated: bool,
}

impl<'a> NativeControl<'a> {
    pub(super) fn new(harness: &'a AgentHarness, callback: &'a mut dyn HarnessCallback) -> Self {
        Self {
            harness,
            callback,
            history: VecDeque::with_capacity(TOOL_HISTORY_WINDOW),
            truncated_turns: 0,
            last_turn_truncated: false,
        }
    }

    pub(super) async fn staged_turn(
        &mut self,
        session: &SessionId,
        iterations: usize,
        tool_calls: usize,
        cancel: &CancellationToken,
        gate: &PhaseGate,
    ) -> Result<TurnStep, HarnessError> {
        self.harness
            .run_turn_staged(
                session,
                self.callback,
                iterations,
                tool_calls,
                &mut self.history,
                cancel,
                Some(gate),
            )
            .await
    }

    pub(super) fn turn_result(
        &mut self,
        result: Result<TurnStep, HarnessError>,
    ) -> Result<Turn<SessionId>, TurnError<HarnessError>> {
        match result {
            Ok(TurnStep {
                state: TurnState::Done,
                ..
            }) => Ok(Turn::Done),
            Ok(TurnStep {
                executed,
                vetoed,
                split_child,
                truncated,
                state: TurnState::Continue,
            }) => {
                self.last_turn_truncated = truncated;
                self.truncated_turns = if truncated {
                    self.truncated_turns + 1
                } else {
                    0
                };
                if self.truncated_turns > MAX_OUTPUT_TOKENS_RECOVERY_LIMIT {
                    self.harness
                        .set_terminate_reason(TerminateReason::MaxOutputTokensExhausted);
                    return Ok(Turn::Done);
                }
                Ok(Turn::Continue {
                    executed,
                    vetoed,
                    split_child,
                })
            }
            Err(HarnessError::StalledTurn { elapsed }) => Err(TurnError::TimedOut(elapsed)),
            Err(HarnessError::Cancelled) => Err(TurnError::Failed(self.cancelled())),
            Err(error) => Err(TurnError::Failed(error)),
        }
    }
}

#[async_trait]
impl TurnDriver for NativeControl<'_> {
    type Session = SessionId;
    type Error = HarnessError;

    async fn attach(&mut self, session: &SessionId) -> Option<u64> {
        self.harness
            .deps
            .session
            .attach(session.clone())
            .await
            .ok()
            .map(|handle| handle.head_seq)
    }

    async fn reset_prompt_boundary(&mut self) {
        self.harness.last_prompt_seq.store(0, Ordering::Relaxed);
    }

    async fn stall_elapsed(&mut self) -> Option<Duration> {
        let tracker = self.harness.stall_tracker.as_ref()?;
        if tracker.is_stalled().await {
            Some(tracker.elapsed().await)
        } else {
            None
        }
    }

    async fn record_activity(&mut self) {
        self.harness.record_activity().await;
    }

    fn cancelled(&mut self) -> HarnessError {
        self.harness
            .set_terminate_reason(TerminateReason::Cancelled);
        HarnessError::Cancelled
    }

    async fn advance(
        &mut self,
        ctx: aleph_harness_runtime::TurnContext<'_, Self::Session>,
    ) -> Result<Turn<Self::Session>, TurnError<Self::Error>> {
        let aleph_harness_runtime::TurnContext {
            session,
            iterations,
            tool_calls,
            cancel,
        } = ctx;
        let result = self
            .harness
            .run_turn_internal(
                session,
                self.callback,
                iterations,
                tool_calls,
                &mut self.history,
                cancel,
            )
            .await;
        self.turn_result(result)
    }

    async fn tool_errors_in_turn(&mut self, session: &SessionId) -> Result<usize, HarnessError> {
        if self.last_turn_truncated {
            return Ok(0);
        }
        let prompt_seq = self.harness.last_prompt_seq.load(Ordering::Relaxed);
        let events = self
            .harness
            .deps
            .session
            .get_events(session, Some(prompt_seq.saturating_add(1)), None)
            .await
            .map_err(HarnessError::Session)?;
        let last_assistant = events
            .iter()
            .rposition(|record| matches!(record.event, SessionEvent::AssistantMessage { .. }))
            .unwrap_or(0);
        Ok(events[last_assistant..]
            .iter()
            .filter(|record| matches!(record.event, SessionEvent::ToolError { .. }))
            .count())
    }

    async fn warn_consecutive_failures(&mut self, session: &SessionId) {
        let warning = SessionEvent::synthetic_user(
            uuid::Uuid::new_v4(),
            crate::thinker::nudges::SOFT_FAILURE_WARNING.to_string(),
        );
        if let Err(error) = self.harness.deps.session.emit_event(session, warning).await {
            tracing::warn!(?session, ?error, "soft-failure warning emit failed");
        }
    }

    fn hit_limit(&mut self) -> bool {
        self.harness.hit_limit()
    }

    async fn has_unanswered_user_message(&mut self, session: &SessionId) -> bool {
        let reopened = !crate::tools::directory_transition::ready()
            && self.harness.has_unanswered_user_message(session).await;
        if reopened {
            // The loop answers the message: the degraded turn before it is
            // not how the run ends, and the truncation streak starts over.
            self.truncated_turns = 0;
            self.harness.clear_terminate_reason();
        }
        reopened
    }

    async fn finish_limit(
        &mut self,
        session: &SessionId,
        iterations: usize,
        limit: Limit,
        cancel: &CancellationToken,
    ) {
        let (reason, grace) = match limit {
            Limit::Stall(elapsed) => (
                TerminateReason::StallTimeout {
                    elapsed_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
                },
                None,
            ),
            Limit::TurnTimeout(elapsed) => (
                TerminateReason::TurnTimeout {
                    phase: "Think".into(),
                    elapsed_ms: elapsed.as_millis().try_into().unwrap_or(u64::MAX),
                },
                None,
            ),
            Limit::ConsecutiveFailures(count) => (
                TerminateReason::ConsecutiveFailureCap {
                    consecutive: count.try_into().unwrap_or(u32::MAX),
                },
                Some(GraceReason::ConsecutiveFailureCap),
            ),
            Limit::VerifierVeto(count) => (
                TerminateReason::VerifierVeto {
                    vetos: count.try_into().unwrap_or(u32::MAX),
                },
                Some(GraceReason::VerifierVeto),
            ),
            Limit::Iterations(count) => (
                TerminateReason::HitMaxIterations {
                    used: count.try_into().unwrap_or(u32::MAX),
                },
                Some(GraceReason::MaxIterations),
            ),
        };
        if grace.is_none() {
            tracing::warn!(
                ?session,
                ?limit,
                "Harness watchdog tripped; forcing completion"
            );
        } else if !matches!(limit, Limit::Iterations(_)) {
            tracing::warn!(?session, ?limit, "forcing Harness completion");
        }
        let grace = grace.unwrap_or(GraceReason::Timeout);
        self.harness
            .force_done(session, self.callback, iterations, reason, grace, cancel)
            .await;
    }
}
