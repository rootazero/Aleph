//! Act phase — tool-call execution with caching, guardrails, and an
//! opencode-parity parallel fast path.
//!
//! [`AgentHarness::act`] **partitions** the batch into contiguous,
//! order-preserving groups that are each internally resource-disjoint (see
//! [`crate::tools::concurrency::partition_parallel_groups`]) and runs the groups
//! one after another, so three reads followed by one `bash` parallelize the
//! reads and serialize only across the conflict boundary. A single call,
//! disabled parallelism, a within-batch duplicate, private input, or a batch
//! with no group of two runs as one serial group.
//!
//! The serial loop runs in input order. A group of two or more calls goes to
//! [`AgentHarness::act_parallel`], which executes them concurrently via
//! `buffer_unordered`. Live "done" callbacks fire in COMPLETION order (a fast
//! read is not head-of-line blocked behind a slow sibling, and its duration is
//! its real wall clock), each after its result is committed. Only the failure
//! memo is updated in input order.
//!
//! A wired guardrail registry no longer forces a serial fall-back. The
//! tool-call guardrail (Block / Sanitize / Pass) is applied sequentially in
//! `act_parallel`'s PASS 0 — the same prep/execute split Pi uses (sequential
//! validate + approval, then concurrent execute) — so guardrailed deployments
//! keep the parallel fast path. Block reuses the cross-batch-dedup
//! None-future plumbing (the call is skipped and the guardrail emits its own
//! `ToolError`); Sanitize rewrites the args the execute phase runs.
//!
//! A batch that aborts still answers every call it holds; see `act`.
//!
//! ## Cooperative steer checkpoint
//!
//! Before dispatching each group, Act re-checks `AgentHarness::has_unanswered_user_message`. If a
//! non-synthetic user message arrived after this turn's prompt boundary
//! (the `last_prompt_seq` watermark) — the user changed their mind
//! mid-batch — the remaining not-yet-started tools are skipped, each gets a
//! synthetic "deferred" `ToolResult` (so the `tool_use`↔`tool_result`
//! pairing the provider requires stays intact), and Act returns. The next
//! Think surfaces the new message + deferred results; the model decides to
//! pivot or re-issue (R7). In-flight tools are never killed (use `/stop` /
//! `Interrupt` mode for that). When gateway-side `mid_turn_steering` is off
//! no message is injected mid-turn, so the predicate never fires and
//! behaviour is unchanged.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use futures::future::BoxFuture;
use futures::stream;
use futures::StreamExt;

/// What one tool execute resolves to, before any event emission.
type ExecOutcome = Result<ToolOutput, crate::tools::service::ToolError>;
type JournaledOutcome =
    Result<(ExecOutcome, Option<serde_json::Value>), crate::session::SessionError>;

/// How long an aborting parallel group waits for calls already in flight.
const GROUP_ABORT_WAIT: Duration = Duration::from_secs(5);

/// RAII guard that calls `end_turn` on drop so per-turn budget state is
/// always released even when `act()` exits early via `?`.
struct TurnBudgetGuard<'a> {
    budget: Option<&'a crate::tools::turn_budget::TurnResultBudget>,
    turn_id: &'a crate::tools::turn_budget::TurnId,
}

impl<'a> Drop for TurnBudgetGuard<'a> {
    fn drop(&mut self) {
        if let Some(budget) = self.budget {
            budget.end_turn(self.turn_id);
        }
    }
}

use super::{AgentHarness, ToolCallGuardOutcome};
use crate::harness::callback::HarnessCallback;
use crate::harness::trait_def::HarnessError;
use crate::providers::adapter::NativeToolCall;
use crate::session::events::{now_ms, SessionEvent, ToolOutput, TurnId};
use crate::session::service::SessionId;
use crate::session::tool_execution::{call_key, ToolExecutionKey};
use crate::sync_primitives::{Arc, AtomicBool, Ordering};
use crate::thinker::nudges::{CROSS_BATCH_REFUSED_CAUSE, DEFERRED_TOOL_RESULT_REASON};
use crate::tools::execution_journal::ExecutionJournal;
use crate::tools::service::ToolDefinition;
use tokio_util::sync::CancellationToken;

impl AgentHarness {
    /// Act phase: run every `tool_call`, emitting a `ToolCallRequested` event
    /// before it and either a `ToolResult` or `ToolError` event after.
    ///
    /// Tool failures are persisted as `SessionEvent::ToolError` and do NOT
    /// abort the batch — all tool calls in the batch are attempted. The next
    /// Think turn will see failures via `tool_result.is_error=true` (produced
    /// by the prompt assembler) and can decide whether to retry or give up.
    ///
    /// A storage failure does abort the batch. Every call still gets an answer:
    /// a requested call from its execution record, the rest as not executed.
    ///
    /// Returns the number of tool calls that succeeded (not errored).
    pub(crate) async fn act(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        tool_calls: Vec<NativeToolCall>,
        callback: &mut dyn HarnessCallback,
        iteration: usize,
        run_cancel: &CancellationToken,
    ) -> Result<usize, HarnessError> {
        // Layer 3 turn-budget boundary. `begin_turn` is idempotent — re-entering
        // the same `TurnId` is a no-op, so this is safe even if the caller
        // somehow loops on the same turn. `end_turn` is always called via the
        // RAII `TurnBudgetGuard` so per-turn state is released on every exit
        // (including a group's `?` early return). The guard spans ALL groups so
        // per-turn spill state is never reset between them.
        let budget_turn_id = crate::tools::turn_budget::TurnId::new(turn_id);
        if let Some(budget) = self.deps.turn_budget.as_ref() {
            budget.begin_turn(budget_turn_id);
        }
        let _budget_guard = TurnBudgetGuard {
            budget: self.deps.turn_budget.as_ref().map(|v| v.as_ref()),
            turn_id: &budget_turn_id,
        };

        let call_ids: Vec<String> = tool_calls.iter().map(|call| call.id.clone()).collect();
        let result = self
            .dispatch_batch(
                session_id,
                turn_id,
                tool_calls,
                callback,
                iteration,
                &budget_turn_id,
                run_cancel,
            )
            .await;
        if result.is_err() {
            self.answer_aborted_batch(session_id, turn_id, &call_ids)
                .await;
        }
        result
    }

    /// Answer every call an aborted batch left open. The log decides, because a
    /// write whose outcome is unknown may or may not have landed: a recorded
    /// request is repaired from its execution evidence, and a call the log never
    /// mentions is closed as not executed.
    async fn answer_aborted_batch(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call_ids: &[String],
    ) {
        let session = &self.deps.session;
        let repaired = session.repair_tool_calls(session_id, turn_id, call_ids);
        if let Err(error) = repaired.await {
            tracing::warn!(?session_id, %error, "aborted batch: call repair failed");
        }
        let turn_start = self.last_prompt_seq.load(Ordering::Relaxed) + 1;
        let recorded = match session.get_events(session_id, Some(turn_start), None).await {
            Ok(recorded) => recorded,
            Err(error) => {
                tracing::warn!(?session_id, %error, "aborted batch: log read failed");
                return;
            }
        };
        let mentioned: HashSet<_> = recorded
            .iter()
            .filter_map(|record| call_key(&record.event))
            .collect();
        let unstarted: Vec<String> = call_ids
            .iter()
            .filter(|call_id| !mentioned.contains(&(turn_id, call_id.as_str())))
            .cloned()
            .collect();
        let reason = "the run aborted before this call started";
        self.close_unexecuted_tool_uses(session_id, turn_id, &unstarted, reason)
            .await;
    }

    /// Partition the batch and run its groups in input order.
    #[allow(clippy::too_many_arguments)]
    async fn dispatch_batch(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        tool_calls: Vec<NativeToolCall>,
        callback: &mut dyn HarnessCallback,
        iteration: usize,
        budget_turn_id: &crate::tools::turn_budget::TurnId,
        run_cancel: &CancellationToken,
    ) -> Result<usize, HarnessError> {
        let parallel_enabled = matches!(self.deps.parallel_tool_concurrency, Some(n) if n >= 2);
        let has_private_input = tool_calls
            .iter()
            .any(|call| crate::builtin_tools::bash_jsonl::is_private(&call.name, &call.arguments));
        let mut groups = Vec::new();
        let mut canonical: Vec<String> = Vec::new();
        if parallel_enabled && tool_calls.len() >= 2 && !has_private_input {
            // Signatures and claims are computed once per batch; `act_parallel`
            // reuses the signatures.
            let mut claims = Vec::with_capacity(tool_calls.len());
            for call in &tool_calls {
                canonical.push(super::canonical_json_string(&call.arguments));
                claims.push(
                    self.deps
                        .tools
                        .call_concurrency_claim(&call.name, &call.arguments)
                        .await,
                );
            }
            // The serial memo owns within-batch duplicates.
            let mut seen = HashSet::new();
            let has_duplicate = tool_calls
                .iter()
                .zip(&canonical)
                .any(|(call, canon)| !seen.insert((call.name.as_str(), canon.as_str())));
            if !has_duplicate {
                groups = crate::tools::concurrency::partition_parallel_groups(&claims);
            }
        }
        // Without a group of two, one serial group does the same work with one
        // memo and one offered-tool snapshot.
        if !groups.iter().any(|&(start, end)| end - start >= 2) {
            groups = vec![(0, tool_calls.len())];
            canonical.clear();
        }

        let mut executed_count: usize = 0;
        let mut remaining = tool_calls.into_iter();
        for (start, end) in groups {
            // Cancel checkpoint. Without it `/stop` still walks every remaining
            // group: each call is logged, dispatched into an instant
            // cancellation error and logged again, and the model reads those
            // phantom failures next turn. Closing the pending blocks supplies
            // the tool_use↔result pairing dispatch would have.
            if run_cancel.is_cancelled() {
                let pending: Vec<String> = remaining.by_ref().map(|call| call.id).collect();
                let reason = "the run was cancelled before this call started";
                self.close_unexecuted_tool_uses(session_id, turn_id, &pending, reason)
                    .await;
                break;
            }
            let parallel = end - start >= 2 && !canonical.is_empty();
            // Listing tools may wait on health probes, so it comes before the
            // steer check.
            let offered_defs = if parallel {
                Vec::new()
            } else {
                self.deps.tools.dispatchable_list().await
            };
            // Cooperative steer checkpoint, once per group: each check is a
            // seq-ranged store read, and a parallel group is not interruptible
            // mid-flight by design. A newer user message defers everything still
            // pending. R7/R10: mechanical, no intent judgement here.
            if self.has_unanswered_user_message(session_id).await {
                let deferred: Vec<NativeToolCall> = remaining.by_ref().collect();
                self.emit_deferred_tool_results(session_id, turn_id, &deferred)
                    .await?;
                if let Some(ref tracker) = self.stall_tracker {
                    tracker.record_activity().await;
                }
                break;
            }
            let group: Vec<NativeToolCall> = remaining.by_ref().take(end - start).collect();
            executed_count += if parallel {
                self.act_parallel(
                    session_id,
                    turn_id,
                    group,
                    callback,
                    iteration,
                    budget_turn_id,
                    run_cancel,
                    &canonical[start..end],
                )
                .await?
            } else {
                self.act_serial(
                    session_id,
                    turn_id,
                    group,
                    callback,
                    iteration,
                    budget_turn_id,
                    run_cancel,
                    &offered_defs,
                )
                .await?
            };
        }
        Ok(executed_count)
    }

    /// Emit a synthetic `ToolResult` for each tool call the cooperative steer
    /// checkpoint skipped. Every `tool_use` block in the turn's
    /// `AssistantMessage` must have a matching `tool_result` or the provider
    /// rejects the next request, so a skipped call still gets a result — one
    /// whose body says, in the only channel the model reads, that the call did
    /// not run: `{"deferred": true, "reason": …, "tool": …}`.
    ///
    /// R10-safe: pure mechanical bookkeeping. Whether a deferred call is
    /// re-run is the model's decision next Think, not the harness's.
    pub(crate) async fn emit_deferred_tool_results(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        calls: &[NativeToolCall],
    ) -> Result<(), HarnessError> {
        // Emit a `ToolResult` (not `ToolError`) so the next Think sees
        // these calls as "ran with output `{"deferred": true}`" — that
        // matches the model-visible contract (`ToolError` would prompt the
        // model to think the tool itself failed, which is wrong: the
        // harness chose not to run it because a newer user message
        // arrived). The `deferred: true` marker is the audit signal; the
        // rest of the output shape is left to the model to inspect.
        for call in calls {
            let value = serde_json::json!({
                "deferred": true,
                "reason": DEFERRED_TOOL_RESULT_REASON,
                "tool": call.name,
            });
            let event = SessionEvent::ToolResult {
                turn_id,
                call_id: call.id.clone(),
                output: crate::session::events::ToolOutput {
                    value,
                    metadata: crate::session::events::ToolOutputMetadata::default(),
                },
                at: now_ms(),
            };
            self.deps.session.emit_event(session_id, event).await?;
        }
        Ok(())
    }

    /// Run one group in input order. Tool failures are persisted as
    /// `SessionEvent::ToolError` and do not stop the group. Returns the number
    /// of tool calls that succeeded (not errored).
    #[allow(clippy::too_many_arguments)]
    async fn act_serial(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        tool_calls: Vec<NativeToolCall>,
        callback: &mut dyn HarnessCallback,
        iteration: usize,
        budget_turn_id: &crate::tools::turn_budget::TurnId,
        run_cancel: &CancellationToken,
        offered_defs: &[ToolDefinition],
    ) -> Result<usize, HarnessError> {
        let mut executed_count: usize = 0;

        // Within-batch idempotency memo. Scoped to this single dispatch group:
        // duplicate calls inside one group are deduplicated, but a legitimate
        // cross-turn repeat (e.g. `read_file` after `write_file`, or any
        // time-varying tool such as `get_current_time`) always re-executes
        // against fresh state instead of replaying a stale result.
        let mut tool_call_cache: HashMap<(String, String), ToolOutput> = HashMap::new();

        // Offered-tool snapshot for tool-name repair. An unknown name yields a
        // conservative `Global` concurrency claim, so a typo always lands here.
        let offered_names: Vec<&str> = offered_defs.iter().map(|d| d.name.as_str()).collect();

        let mut remaining = tool_calls.into_iter();
        while let Some(mut call) = remaining.next() {
            if run_cancel.is_cancelled() {
                let pending: Vec<String> = std::iter::once(call)
                    .chain(remaining)
                    .map(|call| call.id)
                    .collect();
                let reason = "the run was cancelled before this call started";
                self.close_unexecuted_tool_uses(session_id, turn_id, &pending, reason)
                    .await;
                break;
            }
            // G3 (opencode-inspired): mechanical tool-name auto-repair via the
            // unified resolver (`tools::name_repair`). Models emit names that
            // miss the offered set by case (`Read`→`read`), separator
            // (`web.search`↔`web_search`), or a single-edit typo (`web_serch`→
            // `web_search`); without repair the call bounces through ToolError
            // before the model self-corrects. The resolver is conservative —
            // exact match is a no-op, and every loose tier abstains on
            // ambiguity — so it never mis-routes between two similar tools.
            // R10-safe: mechanical identifier repair against a fixed offered
            // set, not intent inference; downstream guardrails/approval still
            // gate the resolved call.
            let private_input =
                crate::builtin_tools::bash_jsonl::project_arguments(&call.name, &call.arguments)
                    .map(|projected| std::mem::replace(&mut call.arguments, projected));
            // Private input requires the exact tool name and never goes to a name repairer.
            if let Some(repair) = private_input
                .is_none()
                .then(|| crate::tools::name_repair::repair_tool_name(&call.name, &offered_names))
                .flatten()
            {
                if repair.tier != crate::tools::name_repair::RepairTier::Exact
                    && repair.name != call.name
                {
                    tracing::debug!(
                        original = %call.name,
                        repaired = %repair.name,
                        tier = ?repair.tier,
                        "tool name auto-repaired",
                    );
                    call.name = repair.name;
                }
            }
            // Structured tool-start event (id + name + args).
            callback.on_tool_call_start(&call.id, &call.name, &call.arguments);
            let started = Instant::now();
            self.emit(|| crate::harness::trace::LoopTraceEvent::ToolCallStarted {
                iteration,
                call: crate::harness::trace::ToolCallStartEvent {
                    tool_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    input: call.arguments.clone(),
                },
            });
            let request = SessionEvent::tool_call_requested(
                turn_id,
                call.id.clone(),
                call.name.clone(),
                call.arguments.clone(),
                private_input
                    .is_none()
                    .then(|| {
                        self.deps
                            .tool_descriptor_lookup
                            .as_ref()
                            .and_then(|lookup| lookup.tool_call_identity(&call.name))
                    })
                    .flatten(),
            );
            let journal = self
                .record_tool_request(session_id, turn_id, &call.id, request)
                .await?;

            // Stage 5b (#9): Tool-call guardrail (Block skips THIS call).
            if let Some(registry) = self.deps.guardrails.as_ref() {
                if private_input.is_some()
                    && registry.is_enabled()
                    && registry.tool_call_count() > 0
                {
                    self.emit_tool_error(
                        session_id,
                        turn_id,
                        &call,
                        crate::tools::service::ToolError::PermissionDenied {
                            name: call.name.clone(),
                            reason:
                                "the active tool-call guardrail cannot process private JSONL input"
                                    .into(),
                        },
                        started,
                        iteration,
                        callback,
                    )
                    .await?;
                    continue;
                }
                match self
                    .apply_tool_call_guardrail(
                        registry, session_id, turn_id, &call, started, iteration, callback,
                    )
                    .await?
                {
                    ToolCallGuardOutcome::Pass => {}
                    ToolCallGuardOutcome::Sanitize(args) => call.arguments = args,
                    ToolCallGuardOutcome::Block => {
                        if let Some(ref tracker) = self.stall_tracker {
                            tracker.record_activity().await;
                        }
                        continue;
                    }
                }
            }

            // Within-batch dedup: identical (tool_name, canonical_args) pairs
            // inside this single tool batch return the first result without
            // re-executing. The memo is per-`act()` call, so a cross-turn
            // repeat always re-runs against fresh state.
            let cache_key = private_input.is_none().then(|| {
                (
                    call.name.clone(),
                    super::canonical_json_string(&call.arguments),
                )
            });

            // Cross-batch dedup: refuse identical (tool, args) that already
            // failed earlier in this run. The synthesized ToolError nudges
            // the LLM to pivot instead of looping on the same deterministic
            // failure (sandbox-blocked URL, quota-exhausted API, etc.). The
            // failure set is cleared whenever any tool succeeds.
            if cache_key
                .as_ref()
                .is_some_and(|(name, args)| self.is_recent_failure(name, args))
            {
                tracing::warn!(
                    tool = %call.name,
                    call_id = %call.id,
                    "cross-batch dedup: refusing identical repeat of a previously-failed call",
                );
                self.emit_cross_batch_refusal(
                    session_id, turn_id, &call, started, iteration, callback,
                )
                .await?;
                continue;
            }

            if let Some(cached) = cache_key.as_ref().and_then(|key| tool_call_cache.get(key)) {
                tracing::warn!(
                    tool = %call.name,
                    call_id = %call.id,
                    "duplicate tool call deduplicated within batch (no re-execution)",
                );
                executed_count = executed_count.saturating_add(1);
                let mut output = cached.clone();
                output.metadata.latency_ms = 0;
                // Live "done" event for the memo-hit (no re-execution but the
                // model observed a result). Keeps the broadcast stream's
                // ToolStart↔ToolEnd symmetry intact for deduplicated calls.
                // 0 ms — nothing was executed (mirrors the trace event below).
                self.deps
                    .session
                    .emit_event(
                        session_id,
                        SessionEvent::ToolResult {
                            turn_id,
                            call_id: call.id.clone(),
                            output: output.clone(),
                            at: now_ms(),
                        },
                    )
                    .await?;
                callback.on_tool_call_done(&call.id, Some(&output), None, 0);
                let memo_value = self.deps.trace_sink.as_ref().map(|_| output.value.clone());
                self.emit(
                    || crate::harness::trace::LoopTraceEvent::ToolCallCompleted {
                        iteration,
                        call: crate::harness::trace::ToolCallEndEvent {
                            tool_id: call.id.clone(),
                            tool_name: call.name.clone(),
                            input: call.arguments.clone(),
                            duration_ms: 0,
                            scratchpad_completion_seq: None,
                        },
                        result: crate::tools::runtime::ToolResult::Success {
                            output: memo_value.unwrap_or_default(),
                        },
                    },
                );
                // Memo-hit invocations cost 0 ms; record them anyway so the
                // tool count on the timeline matches what the agent actually
                // observed (the model saw a result come back).
                self.push_tool_invocation(call.id.clone(), call.name.clone(), 0, true, None);
                if let Some(ref tracker) = self.stall_tracker {
                    tracker.record_activity().await;
                }
                continue;
            }

            // Fork a per-call cancel token from the run's parent so a
            // selective tool-level abort (or run-wide cancel) drops THIS
            // call's future without affecting earlier completed events.
            let call_cancel = run_cancel.child_token();
            // Gap B follow-up — surface this call's per-call token to the
            // gateway via the in-flight registry so `tools.cancel_call` can
            // fire it by `tool_call_id`. The guard removes the entry on drop
            // (normal completion, `?` early-return, or panic alike).
            let _in_flight_guard = self
                .deps
                .in_flight_tool_calls
                .as_ref()
                .map(|reg| reg.register(&call.id, &call.name, call_cancel.clone()));
            // The tool layer owns the wall clock below approval; the task-local
            // identity keeps approval records exact, and owned futures satisfy
            // the spawned-runtime `Send` boundary.
            let inner = {
                let tools = self.deps.tools.clone();
                let name = call.name.clone();
                let args = call.arguments.clone();
                // BoxFuture erases the task-local future's spawned-runtime HRTB.
                let fut: BoxFuture<'static, JournaledOutcome> =
                    Box::pin(crate::context::fabric::tool_admission::with_tool_admission(
                        self.deps.context_fabric.clone(),
                        session_id.to_key_string(),
                        call_cancel.clone(),
                        crate::approval::with_call_identity(
                            Some(crate::approval::CallIdentity {
                                turn_id,
                                call_id: call.id.clone(),
                            }),
                            ExecutionJournal::scope(journal, async move {
                                match private_input {
                                    Some(input) => (
                                        tools.execute_shell_jsonl(&name, input, call_cancel).await,
                                        None,
                                    ),
                                    None => {
                                        tools
                                            .execute_with_cancel_effective(&name, args, call_cancel)
                                            .await
                                    }
                                }
                            }),
                        ),
                    ));
                fut.await
            };
            let (outcome, effective_input) = inner?;
            // Keep the older input marker for compatibility tool services.
            if let Some(eff) = effective_input {
                self.deps
                    .session
                    .emit_event(
                        session_id,
                        SessionEvent::tool_call_effective_input(turn_id, call.id.clone(), eff),
                    )
                    .await?;
            }
            match outcome {
                Ok(mut output) => {
                    executed_count = executed_count.saturating_add(1);
                    if let Some(cache_key) = cache_key {
                        self.apply_turn_budget(budget_turn_id, &call, &mut output);
                        tool_call_cache.insert(cache_key, output.clone());
                    }
                    // Cross-batch dedup: a single success clears the failure
                    // set — the LLM has demonstrably pivoted to a working
                    // strategy.
                    self.clear_failures();
                    let dur_ms: u64 = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
                    self.persist_tool_success(
                        session_id,
                        turn_id,
                        &call,
                        output.clone(),
                        dur_ms,
                        iteration,
                    )
                    .await?;
                    callback.on_tool_call_done(&call.id, Some(&output), None, dur_ms);
                }
                Err(e) => {
                    // Do NOT abort — continue processing remaining tool calls.
                    // The error is persisted to session log; the next Think
                    // turn will see it as tool_result(is_error=true).
                    //
                    // Only a NON-retryable failure enters the cross-batch memo.
                    // A wall-clock `Timeout` (or a `Transport` blip) says nothing
                    // about the call, and banning it refused the very retry the
                    // error text invites on the very next batch.
                    if let Some((name, args)) = cache_key.filter(|_| !e.is_retryable()) {
                        self.record_failure(name, args);
                    }
                    self.emit_tool_error(
                        session_id, turn_id, &call, e, started, iteration, callback,
                    )
                    .await?;
                }
            }

            // Record activity after each tool execution completes so the stall
            // tracker is reset for each progress event.
            if let Some(ref tracker) = self.stall_tracker {
                tracker.record_activity().await;
            }
        }

        Ok(executed_count)
    }
}

// =============================================================================
// Parallel fast path
// =============================================================================

impl AgentHarness {
    /// Parallel fast path. Pre-emits `ToolCallRequested` events in input
    /// order, dispatches the executes concurrently, and commits each result as
    /// it completes. The first commit failure aborts the group: queued calls do
    /// not start, running ones are cancelled and get [`GROUP_ABORT_WAIT`] to
    /// finish, and that first error is returned.
    ///
    /// Like the serial path, it owns no wall clock: each call's budget is
    /// enforced by the tool layer, below the approval gate.
    ///
    /// `canonical` carries the per-call canonical arg signatures pre-computed
    /// by `dispatch_batch` (aligned by index with `tool_calls`, pre-guardrail — PASS 0
    /// re-canonicalizes any guardrail-sanitised call).
    #[allow(clippy::too_many_arguments)]
    async fn act_parallel(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        tool_calls: Vec<NativeToolCall>,
        callback: &mut dyn HarnessCallback,
        iteration: usize,
        budget_turn_id: &crate::tools::turn_budget::TurnId,
        run_cancel: &CancellationToken,
        canonical: &[String],
    ) -> Result<usize, HarnessError> {
        let mut executed_count: usize = 0;

        // Cross-batch failures are probed in PASS 0 after guardrail
        // sanitisation, matching the serial path's canonical signature.
        // Skips emit the normal request plus synthetic error and never build a
        // PASS 1 future.
        let mut canonical_args: Vec<String> = canonical.to_vec();
        let mut skip: Vec<bool> = vec![false; tool_calls.len()];

        // PASS 0 records guardrail Block/Sanitize outcomes. Blocked calls
        // reuse the no-future path; sanitized args replace execution input,
        // while the request event retains the model's original input.
        let mut blocked: Vec<bool> = vec![false; tool_calls.len()];
        let mut sanitized: Vec<Option<serde_json::Value>> = vec![None; tool_calls.len()];

        // PASS 0 emits request/trace events and applies guardrails; its clock
        // only times synthetic-error paths, while dispatched calls are timed
        // by their own futures.
        let mut started_at: Vec<Instant> = Vec::with_capacity(tool_calls.len());
        let mut journals = Vec::with_capacity(tool_calls.len());
        for (idx, call) in tool_calls.iter().enumerate() {
            // Structured tool-start event (parallel path parity with serial).
            callback.on_tool_call_start(&call.id, &call.name, &call.arguments);
            started_at.push(Instant::now());
            self.emit(|| crate::harness::trace::LoopTraceEvent::ToolCallStarted {
                iteration,
                call: crate::harness::trace::ToolCallStartEvent {
                    tool_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    input: call.arguments.clone(),
                },
            });
            let request = SessionEvent::tool_call_requested(
                turn_id,
                call.id.clone(),
                call.name.clone(),
                call.arguments.clone(),
                self.deps
                    .tool_descriptor_lookup
                    .as_ref()
                    .and_then(|lookup| lookup.tool_call_identity(&call.name)),
            );
            journals.push(
                self.record_tool_request(session_id, turn_id, &call.id, request)
                    .await?,
            );

            // Stage 5b (#9): tool-call guardrail — applied here in the serial
            // PASS 0 (Pi-style prep phase) so the parallel execute pass below
            // stays guardrail-safe. Order matches the serial path: after the
            // request is logged, before cross-batch dedup.
            if let Some(registry) = self.deps.guardrails.as_ref() {
                match self
                    .apply_tool_call_guardrail(
                        registry,
                        session_id,
                        turn_id,
                        call,
                        started_at[idx],
                        iteration,
                        callback,
                    )
                    .await?
                {
                    ToolCallGuardOutcome::Pass => {}
                    ToolCallGuardOutcome::Sanitize(args) => {
                        // Execute the rewritten args; keep the canonical
                        // signature in sync so a later failure records the
                        // sanitised form (serial parity).
                        canonical_args[idx] = super::canonical_json_string(&args);
                        sanitized[idx] = Some(args);
                    }
                    ToolCallGuardOutcome::Block => {
                        // No future is needed for a settled guardrail refusal.
                        blocked[idx] = true;
                        if let Some(ref tracker) = self.stall_tracker {
                            tracker.record_activity().await;
                        }
                        continue;
                    }
                }
            }

            // Cross-batch dedup probe — evaluated here (post-guardrail) so it
            // sees the same canonical signature the serial path and
            // `record_failure` use: `canonical_args[idx]` reflects the
            // guardrail-sanitised args (updated above) when the call was
            // rewritten, the model's original otherwise. (A `Block` outcome
            // `continue`s above, so blocked indices keep `skip == false` and
            // are handled by the `blocked[idx]` plumbing instead.)
            skip[idx] = self.is_recent_failure(&call.name, &canonical_args[idx]);

            if skip[idx] {
                tracing::warn!(
                    tool = %call.name,
                    call_id = %call.id,
                    "cross-batch dedup (parallel): refusing identical repeat of a previously-failed call",
                );
                self.emit_cross_batch_refusal(
                    session_id,
                    turn_id,
                    call,
                    started_at[idx],
                    iteration,
                    callback,
                )
                .await?;
                continue;
            }
        }

        // PASS 1 dispatches live futures with bounded concurrency. A guardrail
        // rewrite invalidates the pre-admission claim, so it serializes.
        let cap = self.deps.parallel_tool_concurrency.unwrap_or(0).max(2);
        let rewritten = sanitized.iter().any(Option::is_some);
        let parallelism = if rewritten { 1 } else { cap };
        // Build futures only for live indices — skipped indices (cross-batch
        // dedup / guardrail Block) already emitted their synthetic ToolError
        // in PASS 0. Each future carries its original index to address its
        // request and failure memo entry.
        let mut live_futs: Vec<BoxFuture<'static, Option<(usize, JournaledOutcome, u64)>>> =
            Vec::with_capacity(tool_calls.len());
        // Separate from `run_cancel`: a user stop keeps its own path for calls
        // that are still queued.
        let abort = run_cancel.child_token();
        let aborting = Arc::new(AtomicBool::new(false));
        // Keep cancellation registrations alive while dispatches are in flight.
        let mut in_flight_guards: Vec<crate::tools::in_flight::InFlightGuard> = Vec::new();
        for (idx, (call, journal)) in tool_calls.iter().zip(journals).enumerate() {
            if skip[idx] || blocked[idx] {
                continue;
            }
            let tools = self.deps.tools.clone();
            let name = call.name.clone();
            // Guardrail-sanitised args win over the model's original (the
            // `ToolCallRequested` event already logged the original).
            let args = sanitized[idx]
                .take()
                .unwrap_or_else(|| call.arguments.clone());
            // Each parallel call owns a fresh child token, so a cancelled run
            // or an aborting group short-circuits every in-flight call.
            let call_cancel = abort.child_token();
            let aborting = aborting.clone();
            if let Some(reg) = self.deps.in_flight_tool_calls.as_ref() {
                in_flight_guards.push(reg.register(&call.id, &call.name, call_cancel.clone()));
            }
            // Ambient call identity (parallel parity with the serial path):
            // exact per-future scoping is what lets approval-gated calls share
            // a batch — each concurrent card stamps its own (turn, call.id).
            let identity = crate::approval::CallIdentity {
                turn_id,
                call_id: call.id.clone(),
            };
            let admission_fabric = self.deps.context_fabric.clone();
            let admission_session = session_id.to_key_string();
            live_futs.push(Box::pin(async move {
                if aborting.load(Ordering::SeqCst) {
                    return None;
                }
                // Start the wall clock on first poll, not admission.
                let started = Instant::now();
                let outcome = crate::context::fabric::tool_admission::with_tool_admission(
                    admission_fabric,
                    admission_session,
                    call_cancel.clone(),
                    crate::approval::with_call_identity(
                        Some(identity),
                        ExecutionJournal::scope(journal, async move {
                            tools
                                .execute_with_cancel_effective(&name, args, call_cancel)
                                .await
                        }),
                    ),
                )
                .await;
                let dur_ms = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
                Some((idx, outcome, dur_ms))
            }));
        }
        // Commit each completed call before publishing its result. Keep memo
        // transitions in request order, independent of the storage order.
        let mut memo_updates = vec![None; tool_calls.len()];
        let mut completions = stream::iter(live_futs).buffer_unordered(parallelism);
        let mut aborted: Option<(HarnessError, tokio::time::Instant)> = None;
        loop {
            let next = match &aborted {
                None => completions.next().await,
                Some((_, deadline)) => tokio::time::timeout_at(*deadline, completions.next())
                    .await
                    .unwrap_or(None),
            };
            let Some(completed) = next else { break };
            let Some((idx, outcome, dur_ms)) = completed else {
                continue;
            };
            let committed = self
                .commit_parallel_outcome(
                    session_id,
                    turn_id,
                    &tool_calls[idx],
                    outcome,
                    dur_ms,
                    callback,
                    iteration,
                    budget_turn_id,
                )
                .await;
            match committed {
                Ok(update) => {
                    executed_count += usize::from(update == Some(true));
                    memo_updates[idx] = update;
                }
                Err(error) if aborted.is_none() => {
                    aborting.store(true, Ordering::SeqCst);
                    abort.cancel();
                    aborted = Some((error, tokio::time::Instant::now() + GROUP_ABORT_WAIT));
                }
                Err(error) => tracing::warn!(?session_id, %error, "aborting group: commit failed"),
            }
            if let Some(ref tracker) = self.stall_tracker {
                tracker.record_activity().await;
            }
        }
        drop(in_flight_guards);
        for (idx, update) in memo_updates.into_iter().enumerate() {
            match update {
                Some(true) => self.clear_failures(),
                Some(false) => {
                    self.record_failure(tool_calls[idx].name.clone(), canonical_args[idx].clone())
                }
                None => {}
            }
        }

        aborted.map_or(Ok(executed_count), |(error, _)| Err(error))
    }

    /// Commit one finished parallel call, then publish it. Returns its failure
    /// memo transition: `true` clears the memo, `false` records the call.
    #[allow(clippy::too_many_arguments)]
    async fn commit_parallel_outcome(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call: &NativeToolCall,
        outcome: JournaledOutcome,
        dur_ms: u64,
        callback: &mut dyn HarnessCallback,
        iteration: usize,
        budget_turn_id: &crate::tools::turn_budget::TurnId,
    ) -> Result<Option<bool>, HarnessError> {
        let (exec, effective_input) = outcome?;
        if let Some(input) = effective_input {
            let marker = SessionEvent::tool_call_effective_input(turn_id, call.id.clone(), input);
            self.deps.session.emit_event(session_id, marker).await?;
        }
        match exec {
            Ok(output) => {
                let mut deliverable = output.clone();
                self.apply_turn_budget(budget_turn_id, call, &mut deliverable);
                self.persist_tool_success(
                    session_id,
                    turn_id,
                    call,
                    deliverable,
                    dur_ms,
                    iteration,
                )
                .await?;
                callback.on_tool_call_done(&call.id, Some(&output), None, dur_ms);
                Ok(Some(true))
            }
            Err(error) => {
                let retryable = error.is_retryable();
                let message = self.compose_tool_error_msg(call, &error);
                self.persist_tool_error(
                    session_id,
                    turn_id,
                    call,
                    &message,
                    retryable,
                    error.is_delivery_unavailable(),
                    dur_ms,
                    iteration,
                )
                .await?;
                callback.on_tool_call_done(&call.id, None, Some(&message), dur_ms);
                Ok((!retryable).then_some(false))
            }
        }
    }
}

// =============================================================================
// Shared helpers — used by both the serial path (`act_serial`) and the parallel
// fast path (`act_parallel`). Extracted to eliminate ~240 LOC of dual-
// maintenance risk: fixes to budget-spill semantics or event emission only
// have to land in one place.
// =============================================================================

impl AgentHarness {
    /// Apply Layer-3 turn budget: record this result and, when THIS call's
    /// result is the one spilled, rewrite `output.value` to what
    /// `result_processing::spill_replacement` leaves (so the LLM's next Think
    /// sees that, not the full text). No-op when budget is unset.
    fn apply_turn_budget(
        &self,
        budget_turn_id: &crate::tools::turn_budget::TurnId,
        call: &NativeToolCall,
        output: &mut ToolOutput,
    ) {
        let Some(budget) = self.deps.turn_budget.as_ref() else {
            return;
        };
        let text = crate::providers::message::value_as_model_text(&output.value).into_owned();
        let tokens = crate::context::budget::pressure::estimate_tokens_smart(&text);
        let record = crate::tools::turn_budget::TurnResult {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            tokens_in_context: tokens,
            in_context_text: text,
        };
        // `record` only ever spills the result it was just handed, so the
        // rewrite lands BEFORE the SessionEvent is emitted: the LLM sees the
        // marker instead of the full text.
        let spills = budget.record(budget_turn_id, record);
        let Some(spill) = spills.into_iter().find(|s| s.call_id == call.id) else {
            return;
        };
        output.value =
            serde_json::Value::String(crate::tools::result_processing::spill_replacement(
                self.deps.result_store.as_deref(),
                &spill.call_id,
                &spill.tool_name,
                &spill.original_text,
                self.deps.tools.recovery_tools(),
            ));
    }

    async fn record_tool_request(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call_id: &str,
        request: SessionEvent,
    ) -> Result<Option<ExecutionJournal>, HarnessError> {
        let journal = self.deps.tools.journals_tool_execution().then(|| {
            ExecutionJournal::new(
                self.deps.session.clone(),
                session_id.clone(),
                ToolExecutionKey {
                    turn_id,
                    call_id: call_id.to_owned(),
                },
            )
        });
        if let Some(journal) = &journal {
            journal.open(request).await?;
        } else {
            self.deps.session.emit_event(session_id, request).await?;
        }
        Ok(journal)
    }

    /// Commit a tool result and derive its trace and timeline entry.
    async fn persist_tool_success(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call: &NativeToolCall,
        mut output: ToolOutput,
        dur_ms: u64,
        iteration: usize,
    ) -> Result<(), HarnessError> {
        output.metadata.latency_ms = dur_ms;
        let output_value = self.deps.trace_sink.as_ref().map(|_| output.value.clone());
        let result_event = SessionEvent::ToolResult {
            turn_id,
            call_id: call.id.clone(),
            output,
            at: now_ms(),
        };
        self.deps
            .session
            .emit_event(session_id, result_event)
            .await?;
        self.emit(
            || crate::harness::trace::LoopTraceEvent::ToolCallCompleted {
                iteration,
                call: crate::harness::trace::ToolCallEndEvent {
                    tool_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    input: call.arguments.clone(),
                    duration_ms: dur_ms,
                    scratchpad_completion_seq: None,
                },
                result: crate::tools::runtime::ToolResult::Success {
                    output: output_value.unwrap_or_default(),
                },
            },
        );
        self.push_tool_invocation(call.id.clone(), call.name.clone(), dur_ms, true, None);
        Ok(())
    }

    /// Compose the LLM-facing error body for a failed tool call: the upstream
    /// Synthetic ToolError + emit + stall-tracker poke for a cross-batch
    /// dedup refusal. Both the serial `act` loop and the parallel `act_parallel`
    /// PASS 0 hit this when `(tool, args)` already failed earlier in the run;
    /// only the surrounding `tracing::warn!` differs (parallel suffix). The
    /// two callers do not share a future, so each must own its own `started`
    /// — the serial loop's per-call `Instant`, the parallel loop's
    /// `started_at[idx]`.
    async fn emit_cross_batch_refusal(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call: &NativeToolCall,
        started: Instant,
        iteration: usize,
        callback: &mut dyn HarnessCallback,
    ) -> Result<(), HarnessError> {
        let synthetic = crate::tools::service::ToolError::Execution {
            name: call.name.clone(),
            cause: CROSS_BATCH_REFUSED_CAUSE.to_string(),
        };
        self.emit_tool_error(
            session_id, turn_id, call, synthetic, started, iteration, callback,
        )
        .await?;
        if let Some(ref tracker) = self.stall_tracker {
            tracker.record_activity().await;
        }
        Ok(())
    }

    /// `to_string()` followed by a single-line persistence hint that names the
    /// error kind, recommends concrete alternative tools, and reminds the
    /// model the ladder must be climbed before giving up (the persistence
    /// doctrine in `thinker::layers::provider_guidance`). The composed text
    /// travels through `SessionEvent::ToolError.error` and is surfaced to the
    /// model as `tool_result(is_error=true)` in the very next Think turn —
    /// same channel claude-code uses, no new wiring required.
    fn compose_tool_error_msg(
        &self,
        call: &NativeToolCall,
        e: &crate::tools::service::ToolError,
    ) -> String {
        if e.is_delivery_unavailable() {
            return e.to_string();
        }
        let hint = crate::tools::fallback_registry::render_persistence_hint(e, &call.name);
        // `NotFound` carries zero routing signal on its own (the fallback
        // registry deliberately stays silent for it — the call shape, not the
        // tool choice, is wrong). Name repair already rewrote unambiguous
        // drift before dispatch, so reaching here means the name was either
        // unknown or ambiguous; surface the near-matches the repair tier had
        // to abstain from, so the model self-corrects in one turn instead of
        // groping via `list_tools`. Advisory text only — never auto-dispatch
        // (R7: the model picks).
        let did_you_mean = if let crate::tools::service::ToolError::NotFound { name } = e {
            let defs = self.deps.tools.metadata_schema();
            let offered: Vec<&str> = defs.iter().map(|d| d.name.as_str()).collect();
            let candidates = crate::tools::name_repair::suggest_candidates(name, &offered, 3);
            // Advertise no discovery tool: this said "call `list_tools`", which
            // production never registers, so the model looped on NotFound. Its
            // live tool array is already in context; the near-miss is the signal.
            if candidates.is_empty() {
                " No similarly-named tool is available.".to_string()
            } else {
                format!(" Did you mean: {}?", candidates.join(", "))
            }
        } else {
            String::new()
        };
        format!("{e}{hint}{did_you_mean}")
    }

    /// Commit the failed call's model-facing result before the live completion.
    async fn emit_tool_error(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call: &NativeToolCall,
        e: crate::tools::service::ToolError,
        started: Instant,
        iteration: usize,
        callback: &mut dyn HarnessCallback,
    ) -> Result<(), HarnessError> {
        let retryable = e.is_retryable();
        let error_msg = self.compose_tool_error_msg(call, &e);
        let dur_ms: u64 = started.elapsed().as_millis().try_into().unwrap_or(u64::MAX);
        self.persist_tool_error(
            session_id,
            turn_id,
            call,
            &error_msg,
            retryable,
            e.is_delivery_unavailable(),
            dur_ms,
            iteration,
        )
        .await?;
        callback.on_tool_call_done(&call.id, None, Some(&error_msg), dur_ms);
        Ok(())
    }

    /// Commit a tool error and derive its trace and timeline entry.
    #[allow(clippy::too_many_arguments)]
    async fn persist_tool_error(
        &self,
        session_id: &SessionId,
        turn_id: TurnId,
        call: &NativeToolCall,
        error_msg: &str,
        retryable: bool,
        delivery_unavailable: bool,
        dur_ms: u64,
        iteration: usize,
    ) -> Result<(), HarnessError> {
        let error_event = SessionEvent::ToolError {
            turn_id,
            call_id: call.id.clone(),
            error: error_msg.to_owned(),
            delivery_unavailable,
            at: now_ms(),
        };
        self.deps
            .session
            .emit_event(session_id, error_event)
            .await?;
        let error_for_trace = self.deps.trace_sink.as_ref().map(|_| error_msg.to_owned());
        self.emit(
            || crate::harness::trace::LoopTraceEvent::ToolCallCompleted {
                iteration,
                call: crate::harness::trace::ToolCallEndEvent {
                    tool_id: call.id.clone(),
                    tool_name: call.name.clone(),
                    input: call.arguments.clone(),
                    duration_ms: dur_ms,
                    scratchpad_completion_seq: None,
                },
                result: crate::tools::runtime::ToolResult::Error {
                    error: error_for_trace.unwrap_or_default(),
                    retryable,
                },
            },
        );
        self.push_tool_invocation(
            call.id.clone(),
            call.name.clone(),
            dur_ms,
            false,
            Some(error_msg.to_owned()),
        );
        Ok(())
    }
}
