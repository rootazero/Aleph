//! A retry is a fresh authorized projection of the same run. Only overflow
//! retries spend a slot and require a measured reduction of the failed input.

use super::{
    compactor::ContextCompactor,
    request::{FittedRequest, Preflight, RequestHistory},
};
use crate::context::budget::ContextBudget;
use crate::context::fabric::{ContextFabric, ContextFabricError};
use crate::error::AlephError;
use crate::guardrails::GuardrailRegistry;
use crate::providers::adapter::{ProviderResponse, StopReason};
use crate::providers::llm_retry::{classify, RetryVerdict};
use crate::providers::message::UnifiedMessage;
use crate::session::events::{SessionEvent, TurnId};
use crate::session::service::{SessionError, SessionId, SessionService};
use crate::sync_primitives::{Arc, AtomicU64, Ordering};
use crate::tool_metadata::ToolDefinition;
use tokio::sync::Mutex;
use tokio_util::sync::CancellationToken;

/// Shared by provider errors, explicit stops and silent overflow, across turns.
pub const MAX_REACTIVE_COMPACT_ATTEMPTS: u32 = 2;

pub struct RescueCx<'a> {
    pub(crate) pending_media: Option<&'a crate::media::processor::PendingMedia>,
    pub session_id: &'a SessionId,
    pub service: &'a dyn SessionService,
    pub guardrails: Option<&'a GuardrailRegistry>,
    pub compactor: Option<&'a ContextCompactor>,
    pub turn_id: TurnId,
    pub watermark: &'a AtomicU64,
    pub system_prompt: &'a str,
    pub tools: Option<&'a [ToolDefinition]>,
    pub budget_tool_tokens: usize,
    /// Only turn-local messages. History-derived notices are rendered anew.
    pub suffix: Vec<UnifiedMessage>,
    /// Never restore a known overflowing input on an empty or resume retry.
    pub overflow_ceiling: usize,
    pub originals_only: bool,
    pub started: std::time::Instant,
    pub fabric: Option<&'a ContextFabric>,
    pub budget: Option<&'a Arc<Mutex<ContextBudget>>>,
}

/// The turn driver's side of the rescue: the handles on private run state the
/// algorithm cannot own itself (a token counter, a trace sink, a terminate
/// reason, and the per-run rescue slots).
#[async_trait::async_trait]
pub trait RescueHost: Sync {
    /// The driver's fatal-error type. Only `From<AlephError>` is required, so
    /// this module never names the harness's error enum.
    type Fatal: From<AlephError> + Send;

    /// Preserve the driver's fatal cancellation identity without issuing a call.
    fn cancelled(&self) -> Self::Fatal;

    /// Issue one LLM call with `messages`, raced against cancellation and the
    /// driver's per-turn timeout. Outer `Err` is driver-fatal (cancelled /
    /// stalled); inner `Err` is the provider's own error.
    async fn call_llm(
        &self,
        cx: &RescueCx<'_>,
        messages: &[UnifiedMessage],
        parent_cancel: &CancellationToken,
    ) -> Result<Result<ProviderResponse, AlephError>, Self::Fatal>;

    /// Atomically claim a rescue slot. `true` at most
    /// [`MAX_REACTIVE_COMPACT_ATTEMPTS`] times per run across all retry paths.
    fn reserve_rescue_slot(&self) -> bool;

    /// Fold a discarded response's billed tokens into the run totals. Every
    /// response this module drops was still a real round-trip the provider
    /// billed, and each must be accounted exactly once.
    fn account_discarded_tokens(&self, response: &ProviderResponse);

    /// Record one rescue attempt (trace/observability only).
    fn note_rescue_attempt(&self, token_gap: Option<usize>, succeeded: bool);

    /// The rescue is spent and the error is about to surface — set the run's
    /// terminate reason accordingly.
    fn mark_rescue_exhausted(&self);
}

/// True when a provider response carries no usable content at all — no text,
/// no `tool_calls`, no thinking. Local twin of the harness's
/// `is_empty_response` (kept separate so this layer names no harness path).
fn response_is_empty(response: &ProviderResponse) -> bool {
    response.text_content().trim().is_empty()
        && response.tool_calls.is_empty()
        && response.thinking.as_deref().unwrap_or("").trim().is_empty()
}

/// Silent truncated-overflow detection (pi `overflow.ts` Case 3 parity —
/// Xiaomi MiMo / z.ai-class providers). Some providers never raise a
/// context-overflow error: once the INPUT alone fills the window they return
/// `stop_reason=length` with ZERO output and a usage report showing the full
/// prompt. The discriminator: `MaxTokens` + no output at all + the provider's
/// own `prompt_tokens_total` already met/exceeded the compaction budget. A
/// `MaxTokens` stop WITH partial text is the genuine output-cap case (the
/// caller's resume-nudge loop owns it) and returns false here; with no usage
/// or no wired budget there is nothing trustworthy to judge on → false.
async fn is_silent_truncated_overflow(
    response: &ProviderResponse,
    budget: Option<&Arc<Mutex<ContextBudget>>>,
) -> bool {
    if !matches!(response.stop_reason, StopReason::MaxTokens) || !response_is_empty(response) {
        return false;
    }
    match (budget, response.usage.as_ref()) {
        (Some(budget), Some(usage)) => {
            let budget_tokens = budget.lock().await.token_budget();
            budget_tokens > 0 && usage.prompt_tokens_total() >= budget_tokens
        }
        _ => false,
    }
}

impl<'a> RescueCx<'a> {
    async fn project_retry(
        &mut self,
        previous: &[UnifiedMessage],
        overflow: bool,
        cancel: &CancellationToken,
    ) -> anyhow::Result<(FittedRequest, RequestHistory<'a>)> {
        let mut compacted = false;
        loop {
            anyhow::ensure!(!cancel.is_cancelled(), "context retry cancelled");
            let mut history = match RequestHistory::load_for_request(
                self.service,
                self.fabric,
                self.session_id,
                self.originals_only,
            )
            .await
            {
                Err(e) if matches!(e.downcast_ref(), Some(SessionError::FoldChanged)) => continue,
                result => result?,
            };
            // A concurrent answer or execution belongs to the journal. Never
            // issue a replacement decision for work already in progress.
            let sent = self.watermark.load(Ordering::Relaxed);
            anyhow::ensure!(
                !history
                    .events
                    .iter()
                    .rev()
                    .take_while(|r| r.seq > sent)
                    .any(|r| matches!(
                        r.event,
                        SessionEvent::RunStarted { .. }
                            | SessionEvent::RunFinished { .. }
                            | SessionEvent::AssistantMessage { .. }
                            | SessionEvent::ToolCallRequested { .. }
                            | SessionEvent::ToolExecutionTracked { .. }
                            | SessionEvent::ToolExecutionAdmitted { .. }
                            | SessionEvent::ToolExecutionSettled { .. }
                            | SessionEvent::ToolResult { .. }
                            | SessionEvent::ToolError { .. }
                    )),
                "run advanced during model request"
            );
            if let Err(reason) = history.screen(self.guardrails, self.pending_media).await {
                if !history.current(self.service, self.session_id).await? {
                    continue;
                }
                anyhow::bail!("input guardrail blocked retry: {reason}");
            }
            let (mut messages, transient) = history.render();
            messages.extend_from_slice(&self.suffix);
            let tail = transient + self.suffix.len();
            if let Preflight::Reload = history
                .preflight(
                    self.service,
                    self.session_id,
                    &mut messages,
                    tail,
                    self.budget.map(Arc::as_ref),
                    self.system_prompt,
                    self.budget_tool_tokens,
                    self.compactor,
                    cancel,
                )
                .await?
            {
                continue;
            }
            anyhow::ensure!(!cancel.is_cancelled(), "context retry cancelled");
            if overflow && !compacted && history.can_fold() {
                if history
                    .fold_or_reload(
                        self.service,
                        self.session_id,
                        self.compactor,
                        cancel,
                        &mut self.originals_only,
                    )
                    .await?
                {
                    compacted = !self.originals_only;
                    continue;
                }
            }
            let persisted = messages.len() - tail;
            let mut ceiling = self.overflow_ceiling;
            let candidate = if let Some(budget) = self.budget {
                let guard = budget.lock().await;
                // Measure both complete payloads under the same calibration.
                if overflow {
                    let before = guard
                        .peek_pressure(previous, self.system_prompt, self.budget_tool_tokens)
                        .used_tokens;
                    ceiling = ceiling.min(
                        before
                            .checked_sub(1)
                            .ok_or_else(|| anyhow::anyhow!("no smaller context window"))?,
                    );
                }
                history.fit_retry(
                    &guard,
                    self.system_prompt,
                    self.budget_tool_tokens,
                    messages,
                    persisted,
                    ceiling,
                )
            } else {
                Ok(messages.into())
            };
            // A stale capacity failure is also retriable. Publish neither a
            // stale failure nor a watermark for a request that was not sent.
            if !history.current(self.service, self.session_id).await? {
                continue;
            }
            let request = candidate?;
            if let Some(budget) = self.budget {
                let Ok(mut guard) = budget.try_lock() else {
                    continue;
                };
                guard.note_compaction_effect(
                    &request.messages,
                    self.system_prompt,
                    self.budget_tool_tokens,
                );
            }
            self.overflow_ceiling = ceiling;
            self.turn_id = history
                .events
                .iter()
                .rev()
                .find_map(|r| match r.event {
                    SessionEvent::TurnStarted { turn_id, .. } => Some(turn_id),
                    _ => None,
                })
                .unwrap_or(self.turn_id);
            self.watermark.store(
                history.events.last().map_or(0, |r| r.seq),
                Ordering::Relaxed,
            );
            return Ok((request, history));
        }
    }
}

/// Empty replies and output continuations use the same request builder as
/// overflow recovery, but neither of them implies input pressure.
pub(crate) async fn retry_after_output<H: RescueHost>(
    host: &H,
    cx: &mut RescueCx<'_>,
    request: &mut FittedRequest,
    cancel: &CancellationToken,
) -> Result<ProviderResponse, H::Fatal> {
    let call = retry(host, cx, request, cancel, false).await?;
    drain_context_overflow(host, call, &mut false, cx, request, cancel).await
}

pub(crate) async fn retry<H: RescueHost>(
    host: &H,
    cx: &mut RescueCx<'_>,
    request: &mut FittedRequest,
    cancel: &CancellationToken,
    mut overflow: bool,
) -> Result<Result<ProviderResponse, AlephError>, H::Fatal> {
    loop {
        let (projected, history) = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(host.cancelled()),
            result = cx.project_retry(&request.messages, overflow, cancel) => {
                if cancel.is_cancelled() || matches!(result.as_ref().err().and_then(|e| e.downcast_ref()), Some(ContextFabricError::Cancelled)) {
                    return Err(host.cancelled());
                }
                result.map_err(|error| AlephError::other(format!("context retry failed: {error}")))?
            },
        };
        *request = projected;
        let call = host.call_llm(cx, &request.messages, cancel);
        if let Some(result) = history
            .dispatch_model(cx.service, cx.session_id, call)
            .await?
        {
            return result;
        }
        // The failed input already established the ceiling. A stale attempt spent no window.
        overflow = false;
    }
}

/// Drain each provider result before the empty-reply or continuation loop
/// can mistake a second silent overflow for a new output failure.
pub(crate) async fn drain_context_overflow<H: RescueHost>(
    host: &H,
    mut call: Result<ProviderResponse, AlephError>,
    streamed: &mut bool,
    cx: &mut RescueCx<'_>,
    request: &mut FittedRequest,
    cancel: &CancellationToken,
) -> Result<ProviderResponse, H::Fatal> {
    let mut attempted = None;
    loop {
        let (error, gap) = match call {
            Ok(response) => {
                let explicit = response.stop_reason == StopReason::ContextWindowExceeded;
                if !explicit
                    && !tokio::select! {
                        biased;
                        silent = is_silent_truncated_overflow(&response, cx.budget) => silent,
                        _ = cancel.cancelled() => {
                            host.account_discarded_tokens(&response);
                            return Err(host.cancelled());
                        }
                    }
                {
                    if let Some(gap) = attempted {
                        host.note_rescue_attempt(gap, true);
                    }
                    return Ok(response);
                }
                host.account_discarded_tokens(&response);
                if !response.tool_calls.is_empty() {
                    if let Some(gap) = attempted {
                        host.note_rescue_attempt(gap, false);
                    }
                    host.mark_rescue_exhausted();
                    return Err(
                        AlephError::other("context overflow with unresolved tool calls").into(),
                    );
                }
                (
                    AlephError::provider("model_context_window_exceeded: context window is full"),
                    None,
                )
            }
            Err(error) => match classify(&error.to_string()) {
                RetryVerdict::CompactAndRetry { token_gap } => (error, token_gap),
                _ => {
                    if let Some(gap) = attempted {
                        host.note_rescue_attempt(gap, false);
                    }
                    return Err(error.into());
                }
            },
        };
        if let Some(gap) = attempted {
            host.note_rescue_attempt(gap, false);
        }
        if cancel.is_cancelled() {
            return Err(host.cancelled());
        }
        if cx.budget.is_none() || !host.reserve_rescue_slot() {
            host.mark_rescue_exhausted();
            return Err(error.into());
        }
        *streamed = false;
        attempted = Some(gap);
        call = match retry(host, cx, request, cancel, true).await {
            Ok(call) => call,
            Err(error) => {
                host.note_rescue_attempt(gap, false);
                if !cancel.is_cancelled() {
                    host.mark_rescue_exhausted();
                }
                return Err(error);
            }
        };
    }
}
