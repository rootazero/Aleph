//! Production cron job executor.
//!
//! Bridges `JobSnapshot` → `ExecutionAdapter` + `AgentRegistry` → `ExecutionResult`.

use std::collections::HashMap;
use tracing::{error, info, warn};
use uuid::Uuid;

use crate::gateway::agent_instance::{AgentInstance, AgentRegistry};
use crate::gateway::channel_registry::ChannelRegistry;
use crate::gateway::event_emitter::CollectingEventEmitter;
use crate::gateway::event_emitter::StreamEvent;
use crate::gateway::execution_adapter::ExecutionAdapter;
use crate::gateway::execution_engine::{ExecutionError, RunRequest, TaskMode};
use crate::gateway::reply_emitter::extract_final_response;
use crate::gateway::router::SessionKey;
use crate::scope::authority::{FireAuthority, FireSubject, Granted};
use crate::sync_primitives::Arc;
use crate::tasks::cron::config::{
    DeliveryStatus, ErrorReason, ExecutionResult, JobSnapshot, RunStatus, SessionTarget,
    TriggerSource,
};
use crate::tasks::cron::service::concurrency::PendingAlert;
use crate::tasks::cron::service::timer::{AlertDispatcherFn, JobExecutorFn};
use crate::tasks::shared::alert::failure_alert_payload;
use crate::tasks::shared::delivery::{DeliveryConfig, DeliveryEngine, DeliveryMode};
use crate::tasks::shared::retry_hint::{classify, RetryCategory, RetryHint};
/// Deferred channel registry reference — set after channels are initialized.
pub type ChannelRegistryCell = Arc<tokio::sync::OnceCell<Arc<ChannelRegistry>>>;

/// Build a `JobExecutorFn` closure that captures execution dependencies.
///
/// `default_max_iterations` is the cron-wide Think→Act cap (see
/// `CronConfig::default_max_iterations`) applied as
/// `RunRequest.max_iterations_override` so cron-driven runs are bounded
/// independently of the global `[execution] max_iterations` (default 1000).
/// `None` defers to the global default — useful for tests or deployments
/// that want no cron-specific tightening.
pub fn build_cron_executor_fn(
    execution_adapter: Arc<dyn ExecutionAdapter>,
    agent_registry: Arc<AgentRegistry>,
    channel_registry_cell: ChannelRegistryCell,
    default_max_iterations: Option<u32>,
) -> JobExecutorFn {
    Arc::new(move |snapshot: JobSnapshot| {
        let adapter = Arc::clone(&execution_adapter);
        let registry = Arc::clone(&agent_registry);
        let ch_cell = Arc::clone(&channel_registry_cell);
        let max_iter = default_max_iterations;
        Box::pin(
            async move { execute_cron_job(adapter, registry, ch_cell, snapshot, max_iter).await },
        )
    })
}

/// Build the alert dispatcher used by `run_timer_loop` to actually deliver
/// `PendingAlert`s.
///
/// Routes every alert through the shared [`DeliveryEngine`] (the same engine
/// the heartbeat loop uses), so a job's `failure_alert.target` is honoured for
/// **all** target kinds — Gateway, Webhook, and Memory — instead of only
/// Gateway. Previously this hand-rolled a Gateway-only match and silently
/// dropped Webhook/Memory targets even though both `DeliveryTarget`
/// implementations already exist.
#[must_use]
pub fn build_cron_alert_dispatcher_fn(delivery_engine: Arc<DeliveryEngine>) -> AlertDispatcherFn {
    Arc::new(move |alerts: Vec<PendingAlert>| {
        let engine = Arc::clone(&delivery_engine);
        Box::pin(async move {
            for alert in alerts {
                let target = alert.target;
                let payload = failure_alert_payload(
                    "cron",
                    &alert.job_name,
                    &alert.job_id,
                    &alert.message,
                    alert.locale,
                );
                let config = DeliveryConfig {
                    mode: DeliveryMode::Primary,
                    targets: vec![target],
                    fallback_target: None,
                };
                let outcomes = engine.deliver(&payload, &config).await;
                if outcomes.iter().any(|o| !o.success) {
                    warn!(
                        job_id = %alert.job_id,
                        ?outcomes,
                        "cron failure alert delivery reported failures"
                    );
                }
            }
        })
    })
}

/// What the fire-time authority resolver needs to know about a job. Cron
/// carries no author and no role: the job's owner is the person checked, and
/// an absent carry is what a clock-driven run has always had.
fn fire_subject(snapshot: &JobSnapshot) -> FireSubject<'_> {
    FireSubject {
        owner: snapshot.owner_user_id.as_deref(),
        scope: snapshot.scope_id.as_deref(),
        author: None,
        carried_role: None,
    }
}

/// Turn the fire-time verdict into either the run metadata this fire runs
/// under (built from the granted attribution by [`build_cron_metadata`]), or
/// the result that is its fire-log record of why it did not run.
///
/// The deactivation sweep (`CronService::pause_all_owned_by`) stays the
/// primary; this catches what it structurally cannot — a second admin
/// re-enabling a walled principal's job, a freeze that raced the clock, and
/// (new in round 11) an owner DEMOTED since scheduling, whose run is capped
/// at member.
///
/// - `Refused`: CONFIRMED walled or dangling owner — disable the job
///   (set-not-toggle) and fail permanently.
/// - `Unknown`: the users store could not be read. Ruling R-a: skip THIS
///   fire as a transient error — the job stays enabled (phase3 backs off an
///   error, it never disables) and the next fire asks again. This flips the
///   pre-round-11 "a read error lets the job run", which let a walled
///   owner's job run whenever the store hiccupped. The result is marked
///   `unadmitted`, so phase3 fires no chain successor for work that never
///   ran.
///
/// Returning the metadata rather than the `Granted` keeps the verdict and
/// the stamp in one place a unit test can see: there is no second step in
/// `execute_cron_job` that could stamp something other than the verdict.
async fn admit_cron_fire(
    snapshot: &JobSnapshot,
    authority: FireAuthority,
    started_at: i64,
) -> Result<HashMap<String, String>, ExecutionResult> {
    match authority {
        FireAuthority::Legacy => Ok(build_cron_metadata(
            snapshot,
            &Granted::legacy(&fire_subject(snapshot)),
        )),
        FireAuthority::Granted(granted) => Ok(build_cron_metadata(snapshot, &granted)),
        refused @ FireAuthority::Refused(_) => {
            let reason = format!(
                "{} ({}) — job disabled at fire time",
                refused.reason().unwrap_or_default(),
                snapshot.owner_user_id.as_deref().unwrap_or_default()
            );
            warn!(job_id = %snapshot.id, %reason, "cron: walled owner at fire time, disabling job");
            if let Some(svc) = crate::tasks::cron::global() {
                if let Err(e) = svc
                    .lock()
                    .await
                    .disable_walled_owner_job(&snapshot.id)
                    .await
                {
                    warn!(job_id = %snapshot.id, error = %e, "cron: failed to disable walled-owner job");
                }
            }
            Err(make_error_result(
                started_at,
                reason.clone(),
                ErrorReason::Permanent(reason),
                RetryHint::permanent(),
                snapshot.trigger_source,
            ))
        }
        unknown @ FireAuthority::Unknown(_) => {
            let reason = unknown.reason().unwrap_or_default();
            warn!(job_id = %snapshot.id, %reason, "cron: fire-time authority unknown, skipping this fire");
            Err(ExecutionResult {
                unadmitted: true,
                ..make_error_result(
                    started_at,
                    reason.clone(),
                    ErrorReason::Transient(reason),
                    RetryHint::transient(RetryCategory::ServerError),
                    snapshot.trigger_source,
                )
            })
        }
    }
}

/// Resolve which agent instance to run a cron job with. When `requested` is
/// missing from the registry, fall back to the registry's default agent
/// (the built-in "main", which cannot be deleted). Returns the resolved
/// instance, the id it resolved under (for session keying), and whether a
/// fallback occurred. Returns `None` only when even the default is absent
/// (should not happen in production — "main" is built-in).
async fn resolve_cron_agent(
    registry: &AgentRegistry,
    requested: &str,
) -> Option<(Arc<AgentInstance>, String, bool)> {
    if let Some(agent) = registry.get(requested).await {
        return Some((agent, requested.to_string(), false));
    }
    warn!(
        requested,
        "cron agent missing, falling back to default agent"
    );
    let agent = registry.get_default().await?;
    let used = agent.id().to_string();
    Some((agent, used, true))
}

async fn execute_cron_job(
    adapter: Arc<dyn ExecutionAdapter>,
    registry: Arc<AgentRegistry>,
    channel_registry_cell: ChannelRegistryCell,
    snapshot: JobSnapshot,
    max_iterations_override: Option<u32>,
) -> ExecutionResult {
    let started_at = chrono::Utc::now().timestamp_millis();

    // Fire-time authority (round-5 ④, generalised in round 11): re-ask the
    // users table at TRIGGER time through the one resolver every background
    // executor shares. See `admit_cron_fire` for the stopping arms.
    let authority = crate::scope::authority::resolve(&fire_subject(&snapshot));
    let metadata = match admit_cron_fire(&snapshot, authority, started_at).await {
        Ok(metadata) => metadata,
        Err(result) => return result,
    };

    // Resolve agent, defaulting to "main" when unset and gracefully falling
    // back to the built-in default when the bound agent was deleted.
    let requested_agent = snapshot.agent_id.as_deref().unwrap_or("main");
    let (agent, resolved_agent_id, fell_back) =
        match resolve_cron_agent(&registry, requested_agent).await {
            Some(resolved) => resolved,
            None => {
                warn!(job_id = %snapshot.id, requested = %requested_agent,
                    "cron job: neither requested agent nor default 'main' is registered");
                return make_error_result(
                    started_at,
                    "built-in 'main' agent is not registered".to_string(),
                    ErrorReason::Permanent("built-in 'main' agent is not registered".to_string()),
                    RetryHint::permanent(),
                    snapshot.trigger_source,
                );
            }
        };
    let agent_id = resolved_agent_id.as_str();

    // Build task_id: Main sessions share by job_id, Isolated sessions get a unique suffix
    let task_id = match snapshot.session_target {
        SessionTarget::Main => snapshot.id.clone(),
        SessionTarget::Isolated => format!("{}-{}", snapshot.id, started_at),
    };

    let session_key = SessionKey::task(agent_id, "cron", &task_id);

    // Build prompt with cron context injected
    let prompt = build_cron_prompt(&snapshot);

    let timeout_secs = snapshot.timeout_ms.map(|ms| (ms / 1000).max(1) as u64);

    // System-initiated: cron has no parent run, so there is no project
    // context to inherit. Round-3 follow-up: add an optional
    // `project_root` field to the job snapshot so scheduled jobs can be
    // bound to a specific project folder.
    let request = RunRequest {
        run_id: Uuid::new_v4().to_string(),
        input: prompt,
        session_key,
        timeout_secs,
        metadata,
        attachments: Vec::new(),
        pending_media: Arc::new(tokio::sync::Mutex::new(Vec::new())),
        workspace_override: None,
        max_iterations_override,
        model_override: None,
        telecom_public: None,
        telecom_authority: None,
    };

    let collector = Arc::new(CollectingEventEmitter::new());
    let emitter: Arc<dyn crate::gateway::event_emitter::EventEmitter + Send + Sync> =
        Arc::clone(&collector) as _;

    info!(
        job_id = %snapshot.id,
        agent_id,
        trigger = snapshot.trigger_source.as_str(),
        "executing cron job"
    );

    match adapter.execute(request, agent, emitter).await {
        Ok(()) => {
            let ended_at = chrono::Utc::now().timestamp_millis();

            // Extract final response from collected events (shared with the
            // group-chat broadcaster via `reply_emitter::extract_final_response`).
            let events = collector.events().await;
            let final_response = extract_final_response(&events);

            // P3: when the harness reports
            // `BudgetExhaustedPartialResult`, persist the partial text
            // to the carry-over file so the next firing of this job
            // resumes from where we left off. We use the stable label
            // exposed via `RunSummary.terminate_reason` rather than the
            // typed enum because cron only sees the gateway-side wire
            // form. The label is single-source from
            // `TerminateReason::as_static_str()`.
            let mut wrote_carryover = false;
            if let Some((label, detail)) = extract_terminate_reason(&events) {
                if label == crate::orchestrator::dispatch::BUDGET_PARTIAL_RESULT_LABEL {
                    if let Some(ref text) = final_response {
                        // Prefer the granular cap label exposed via
                        // `terminate_detail` (`"hit_max_iterations"` /
                        // `"context_budget_exhausted"` /
                        // `"max_output_tokens_exhausted"`); fall back to
                        // the umbrella token when an older binary on the
                        // emitter side did not populate the detail field.
                        let reason = detail.unwrap_or_else(|| label.clone());
                        let record =
                            crate::tasks::cron::carryover::CarryOver::new(text.clone(), reason);
                        if let Err(e) = crate::tasks::cron::carryover::write(&snapshot.id, &record)
                        {
                            warn!(
                                job_id = %snapshot.id,
                                error = %e,
                                "failed to persist cron carryover; \
                                 next firing will start without resume context",
                            );
                        } else {
                            wrote_carryover = true;
                            info!(
                                job_id = %snapshot.id,
                                "cron job hit budget cap with partial result; \
                                 wrote carryover for next run",
                            );
                        }
                    }
                }
            }

            // If this run did not itself produce a fresh carryover, ensure any
            // prior one is gone. The read-time clear in `build_cron_prompt` is
            // best-effort; if it failed (transient FS error), this idempotent
            // post-run clear stops a stale partial from being re-injected into
            // a later, already-completed run. `clear` is a no-op when absent.
            if !wrote_carryover {
                if let Err(e) = crate::tasks::cron::carryover::clear(&snapshot.id) {
                    warn!(
                        job_id = %snapshot.id,
                        error = %e,
                        "failed to clear stale cron carryover post-run",
                    );
                }
            }

            // Honour ALEPH_* protocol tokens at the delivery boundary. The
            // Background-paradigm prompt (`ProtocolTokensLayer`) teaches the
            // model to answer with these sentinels when there is nothing worth
            // notifying; without this gate the literal token text would reach
            // the user's channel. History (`ExecutionResult.output`) keeps the
            // raw text for auditability — only delivery is filtered.
            let deliverable = final_response.as_deref().and_then(deliverable_text);

            // Deliver response to source channel if available
            let delivery_status = if let (Some(ref ch_id), Some(ref conv_id)) = (
                &snapshot.source_channel_id,
                &snapshot.source_conversation_id,
            ) {
                match deliverable {
                    Some(ref response_text) => {
                        deliver_to_channel(
                            &channel_registry_cell,
                            ch_id,
                            conv_id,
                            response_text,
                            &snapshot.id,
                            snapshot.locale.as_deref(),
                        )
                        .await
                    }
                    // `NotRequested`, not `NotDelivered`: the agent chose to say
                    // nothing. Collapsing "nobody wanted a message" into "the
                    // message was lost" is what made the delivery outcome
                    // unusable as a failure signal in the first place.
                    None if final_response.is_some() => {
                        info!(job_id = %snapshot.id, "cron job replied with a silent protocol token, suppressing delivery");
                        DeliveryStatus::NotRequested
                    }
                    None => {
                        info!(job_id = %snapshot.id, "cron job produced no response text, skipping delivery");
                        DeliveryStatus::NotRequested
                    }
                }
            } else {
                // No channel/conversation on the job at all.
                DeliveryStatus::NotRequested
            };

            // A configured delivery that did not arrive is a failed run. It
            // used to be recorded as `Ok` with the outcome parked in a side
            // field nothing downstream read: `consecutive_errors` reset to
            // zero, no alert, no backoff, no retry — a daily briefing whose
            // channel was down simply stopped arriving, silently, forever.
            // Transient by construction: the agent turn itself succeeded, so
            // the existing backoff ladder is the right next step, not parking.
            let delivery_failed = delivery_status.delivery_failed();
            ExecutionResult {
                started_at,
                ended_at,
                duration_ms: ended_at.saturating_sub(started_at),
                status: if delivery_failed {
                    RunStatus::Error
                } else {
                    RunStatus::Ok
                },
                output: if fell_back {
                    Some(prepend_fallback_note(final_response, requested_agent))
                } else {
                    final_response
                },
                error: delivery_failed
                    .then(|| "result delivery failed: no target accepted the payload".to_string()),
                error_reason: delivery_failed
                    .then(|| ErrorReason::Transient("result delivery failed".to_string())),
                delivery_status: Some(delivery_status),
                trigger_source: snapshot.trigger_source,
                retry_hint: delivery_failed.then(|| {
                    RetryHint::transient(crate::tasks::shared::retry_hint::RetryCategory::Network)
                }),
                unadmitted: false,
            }
        }
        Err(ExecutionError::Timeout) => {
            error!(job_id = %snapshot.id, "cron job timed out");
            let ended_at = chrono::Utc::now().timestamp_millis();
            ExecutionResult {
                started_at,
                ended_at,
                duration_ms: ended_at.saturating_sub(started_at),
                status: RunStatus::Timeout,
                output: None,
                error: Some("job execution timed out".to_string()),
                error_reason: Some(ErrorReason::Transient("timeout".to_string())),
                delivery_status: None,
                trigger_source: snapshot.trigger_source,
                retry_hint: Some(classify("timeout")),
                unadmitted: false,
            }
        }
        Err(ExecutionError::AgentBusy(msg)) => {
            warn!(job_id = %snapshot.id, %msg, "cron job skipped: agent busy");
            let ended_at = chrono::Utc::now().timestamp_millis();
            // Agent-busy is a temporary local-side condition, treat as transient
            // network-shaped backpressure regardless of the message text.
            let hint =
                RetryHint::transient(crate::tasks::shared::retry_hint::RetryCategory::Overloaded);
            ExecutionResult {
                started_at,
                ended_at,
                duration_ms: ended_at.saturating_sub(started_at),
                status: RunStatus::Skipped,
                output: None,
                error: Some(format!("agent busy: {msg}")),
                error_reason: Some(ErrorReason::Transient(msg)),
                delivery_status: None,
                trigger_source: snapshot.trigger_source,
                retry_hint: Some(hint),
                unadmitted: false,
            }
        }
        Err(e) => {
            error!(job_id = %snapshot.id, error = %e, "cron job failed");

            let err_text = e.to_string();
            let hint = classify(&err_text);

            // NO inline delivery here. This arm used to push
            // "❌ Cron job execution failed … {err_text}" straight to the
            // source conversation, which had three consequences, all bad:
            //
            //  1. It bypassed the alert gate entirely — no `failure_alert.after`
            //     threshold, no `cooldown_ms`, no `TRANSIENT_ALERT_FLOOR`. That
            //     floor's own doc says it is "what keeps an 8am 429 blip from
            //     firing a 'failed 3 times' alarm"; this path woke the user on
            //     failure number one, so the floor never applied in production.
            //  2. It double-notified: phase3 synthesises a default alert at the
            //     same channel/conversation when `notify_on_failure_default` is
            //     on, so a permanent failure sent two differently-worded
            //     messages from two different code paths.
            //  3. It shipped the raw flattened error chain to the user, which
            //     is exactly what `ExecutionError::user_receipt` exists to
            //     prevent — and this was the fourth surface that skipped it.
            //
            // The text is not lost: it goes into `ExecutionResult.error` →
            // `job.state.last_error`, which the alert renderer already includes.
            // Timeout and failure now notify through the same single gate.

            // Match historical behaviour: errors that look transient stay
            // `Transient`; otherwise mark `Permanent` so phase3 can short-circuit
            // retries instead of hammering with backoff.
            let error_reason = if hint.retryable {
                ErrorReason::Transient(err_text.clone())
            } else {
                ErrorReason::Permanent(err_text.clone())
            };
            make_error_result(
                started_at,
                err_text,
                error_reason,
                hint,
                snapshot.trigger_source,
            )
        }
    }
}

/// Run metadata for a cron job: traceability keys, the origin route when the job
/// has one, and the `unattended` fail-closed marker when it does not.
///
/// An approval prompt is deliverable only when BOTH halves of the origin route
/// survive into the run — `TurnContext::is_channel_routable` demands a non-empty
/// channel AND conversation before `FallbackApprovalRequester` takes the channel
/// path. Without both, a confirm-gated tool (the default `Auto` tier already asks
/// on `vault_*` / `*_delete` / destructive `file_ops`) publishes an approval card
/// into the void and parks the whole job on it for the 120 s approval timeout
/// before failing anyway — and a job with a shorter `timeout_ms` simply dies
/// there. The marker makes that gate fail CLOSED instead: an immediate deny, with
/// a hint the model sees and can work around in the same turn.
///
/// A job that DOES carry a full origin route is deliberately left unmarked: its
/// approval is genuinely deliverable (the bridge reaches the registered channel
/// and the user can `/approve` from Telegram), and the marker would auto-deny a
/// human-in-the-loop path that works today.
///
/// `granted` is the fire-time authority verdict from [`admit_cron_fire`];
/// it owns the scope keys and the `caller_role` ceiling.
fn build_cron_metadata(snapshot: &JobSnapshot, granted: &Granted) -> HashMap<String, String> {
    let mut metadata = HashMap::new();
    if let Some(locale) = &snapshot.locale {
        metadata.insert("locale".to_owned(), locale.clone());
    }
    metadata.insert("cron_job_id".to_string(), snapshot.id.clone());
    metadata.insert(
        "trigger_source".to_string(),
        snapshot.trigger_source.as_str().to_string(),
    );
    if let Some(ref ch) = snapshot.source_channel_id {
        metadata.insert("source_channel_id".to_string(), ch.clone());
        // Also set channel_id so ExecutionEngine populates SessionContext.channel,
        // which downstream tools (message, agent management) rely on.
        metadata.insert("channel_id".to_string(), ch.clone());
    }
    if let Some(ref conv_id) = snapshot.source_conversation_id {
        metadata.insert("conversation_id".to_string(), conv_id.clone());
    }
    let approval_is_routable =
        snapshot.source_channel_id.is_some() && snapshot.source_conversation_id.is_some();
    if !approval_is_routable {
        metadata.insert(
            crate::gateway::execution_engine::UNATTENDED_KEY.to_string(),
            "true".to_string(),
        );
    }
    // Attribution: cron has no completing run to inherit metadata from
    // (this run IS the first), so the scope, and the member ceiling when
    // the owner has been demoted, come from the fire-time authority
    // verdict — the ONE derivation shared with every background executor.
    // A legacy (pre-P1) job resolves to `Granted::legacy`, whose persisted
    // pair is empty, so nothing is stamped: the run stays unscoped, zero
    // behaviour change.
    granted.stamp(&mut metadata);
    TaskMode {
        declared: snapshot.execution_mode,
        inherited: None,
    }
    .stamp(&mut metadata);
    metadata
}

/// Build the final prompt string, injecting cron context header and
/// (if present) the previous run's `BudgetExhaustedPartialResult` carry-over.
///
/// The carry-over prefix is wrapped in `<carryover reason=...>` tags so
/// the LLM recognises it as harness-supplied resume context, not a fresh
/// instruction from the user.
fn build_cron_prompt(snapshot: &JobSnapshot) -> String {
    let mut parts = Vec::new();

    parts.push(format!("[Cron Task: {}]", snapshot.id));

    if snapshot.source_channel_id.is_some() {
        parts.push(
            "You are executing a scheduled task. Produce your final answer as plain text — \
             the runtime will deliver it to the user who created this task automatically. \
             Do NOT call any messaging tool to send the result."
                .to_string(),
        );
    }

    // P3: pick up partial work from the previous BudgetExhaustedPartialResult
    // run, if any. `read` returns Ok(None) for the common "no prior partial"
    // case; surface IO errors as warnings rather than blocking the run — a
    // broken carry-over file should not break the job.
    //
    // Do NOT clear the carry-over here. Doing so before `adapter.execute`
    // runs would discard the partial progress if the execution itself
    // fails (timeout / panic / permanent error), forcing the next firing
    // to start over from zero. The post-run branch in `execute_cron_job`
    // is the single point that either replaces the file with a fresh
    // partial (BudgetExhaustedPartialResult path) or deletes it
    // idempotently when the run completed cleanly.
    match crate::tasks::cron::carryover::read(&snapshot.id) {
        Ok(Some(record)) => {
            let prefix = crate::tasks::cron::carryover::render_prefix(&record);
            if !prefix.is_empty() {
                parts.push(prefix);
            }
        }
        Ok(None) => {}
        Err(e) => {
            warn!(
                job_id = %snapshot.id,
                error = %e,
                "failed to read cron carryover; proceeding without resume context",
            );
        }
    }

    parts.push(String::new()); // blank line separator
    parts.push(snapshot.prompt.clone());

    parts.join("\n")
}

/// Extract the harness's terminate label + granular detail from the
/// collected events.
///
/// Returns `(label, detail)` where:
/// - `label` is `RunSummary.terminate_reason` — the umbrella static
///   token (`"completed"`, `"budget_exhausted_partial_result"`, ...).
///   Used to gate the carry-over write path.
/// - `detail` is `RunSummary.terminate_detail` — populated only when
///   the umbrella variant collapses a granular cap label. For
///   `BudgetExhaustedPartialResult` this is e.g. `"hit_max_iterations"`
///   so the carry-over file records *which* budget fired, not just
///   "some budget".
///
/// `None` when no `RunComplete` event was observed.
fn extract_terminate_reason(events: &[StreamEvent]) -> Option<(String, Option<String>)> {
    for event in events.iter().rev() {
        if let StreamEvent::RunComplete { summary, .. } = event {
            if let Some(label) = &summary.terminate_reason {
                return Some((label.clone(), summary.terminate_detail.clone()));
            }
        }
    }
    None
}

/// Map a run's final text to what (if anything) should reach the channel.
///
/// ALEPH_* protocol tokens (taught by `ProtocolTokensLayer` on the
/// Background paradigm) are the model's way to opt out of user
/// notification: silent variants suppress delivery, `NEEDS_ATTENTION`
/// delivers just its payload. Normal text passes through unchanged.
fn deliverable_text(text: &str) -> Option<String> {
    use crate::thinker::protocol_tokens::ProtocolToken;
    match ProtocolToken::parse(text) {
        Some(ProtocolToken::NeedsAttention(msg)) => Some(msg),
        Some(_) => None,
        None => Some(text.to_string()),
    }
}

/// Deliver the cron job response to the source channel via `ChannelRegistry`.
async fn deliver_to_channel(
    cell: &ChannelRegistryCell,
    channel_id: &str,
    conversation_id: &str,
    text: &str,
    job_id: &str,
    locale: Option<&str>,
) -> DeliveryStatus {
    let registry = match cell.get() {
        Some(r) => r,
        None => {
            warn!(
                job_id,
                "cron delivery skipped: ChannelRegistry not yet initialized"
            );
            return DeliveryStatus::NotDelivered;
        }
    };

    let ch_id = crate::gateway::channel::ChannelId::new(channel_id);
    // Cron's copy of `execute::notify_origin`'s leg, masked for the same
    // reason: a cron job is unattended by definition, and its delivery text can
    // carry provider error material. See that function's doc for the full
    // three-leg census and for what this does NOT close.
    let masker = crate::exec::masker::SecretMasker::new();
    let message = crate::tasks::shared::delivery::outbound_message(
        conversation_id,
        masker.mask(text),
        locale,
    );

    match registry.send(&ch_id, message).await {
        Ok(_) => {
            info!(
                job_id,
                channel_id, conversation_id, "cron job result delivered"
            );
            DeliveryStatus::Delivered
        }
        Err(e) => {
            error!(job_id, channel_id, conversation_id, error = %e, "cron delivery failed");
            DeliveryStatus::NotDelivered
        }
    }
}

/// Bilingual note prepended to a cron run's persisted output when the
/// requested agent was missing and the run fell back to the default agent.
fn fallback_note(requested: &str) -> String {
    aleph_i18n::notifications::agent_fallback(crate::gateway::i18n::delivery_locale(), requested)
}

/// Prepend [`fallback_note`] to a run's output. When the run produced no text,
/// the note becomes the entire output so the fallback stays visible in run
/// history.
fn prepend_fallback_note(output: Option<String>, requested: &str) -> String {
    let note = fallback_note(requested);
    match output {
        Some(text) => format!("{note}\n{text}"),
        None => note,
    }
}

/// Build an error `ExecutionResult`.
fn make_error_result(
    started_at: i64,
    error: String,
    reason: ErrorReason,
    retry_hint: RetryHint,
    trigger_source: TriggerSource,
) -> ExecutionResult {
    let ended_at = chrono::Utc::now().timestamp_millis();
    ExecutionResult {
        started_at,
        ended_at,
        duration_ms: ended_at.saturating_sub(started_at),
        status: RunStatus::Error,
        output: None,
        error: Some(error),
        error_reason: Some(reason),
        delivery_status: None,
        trigger_source,
        retry_hint: Some(retry_hint),
        unadmitted: false,
    }
}

// ── Tests ────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tasks::cron::config::{SessionTarget, TriggerSource};

    fn make_test_snapshot() -> JobSnapshot {
        JobSnapshot {
            locale: None,
            id: "test-job-1".to_string(),
            agent_id: Some("main".to_string()),
            source_channel_id: Some("discord:general".to_string()),
            source_conversation_id: Some("123456".to_string()),
            prompt: "Check the weather".to_string(),
            execution_mode: None,
            timeout_ms: Some(300_000),
            session_target: SessionTarget::Isolated,
            marked_at: 1_000_000,
            trigger_source: TriggerSource::Schedule,
            owner_user_id: None,
            scope_id: None,
        }
    }

    #[tokio::test]
    async fn cron_reloads_mode_on_new_fire() {
        use crate::config::types::policies::SessionMode::{Design, Work};
        use crate::tasks::cron::service::concurrency::{phase1_mark_due_jobs, phase3_writeback};
        use crate::tasks::cron::service::ops::CronJobUpdates;
        use crate::tasks::cron::{CronConfig, CronJob, CronService, ScheduleKind};

        let dir = tempfile::tempdir().unwrap();
        let service = CronService::new(CronConfig {
            db_path: dir.path().join("cron.db").to_string_lossy().into_owned(),
            ..Default::default()
        })
        .unwrap();
        let schedule = ScheduleKind::Every {
            every_ms: 60_000,
            anchor_ms: None,
        };
        let mut job = CronJob::new("brief", "main", "summarise", schedule);
        job.execution_mode = Some(Work);
        let id = service.add_job(job).await.unwrap();
        let state = service.state();
        let clock = state.clock.as_ref();
        for mode in [Work, Design] {
            service.run_job(&id).await.unwrap();
            let snapshots = phase1_mark_due_jobs(&state.store, clock, 300_000)
                .await
                .unwrap();
            let [snapshot] = snapshots.as_slice() else {
                panic!("expected one fire")
            };
            if mode == Work {
                let edit = CronJobUpdates {
                    execution_mode: Some(Some(Design)),
                    ..Default::default()
                };
                service.update_job(&id, edit).await.unwrap();
            }
            let metadata = admit_cron_fire(snapshot, FireAuthority::Legacy, snapshot.marked_at)
                .await
                .unwrap();
            assert_eq!(
                metadata.get("task_execution_mode").map(String::as_str),
                Some(mode.id())
            );
            let result = ExecutionResult {
                status: RunStatus::Ok,
                started_at: snapshot.marked_at,
                ended_at: snapshot.marked_at,
                duration_ms: 0,
                output: None,
                error: None,
                error_reason: None,
                delivery_status: None,
                trigger_source: snapshot.trigger_source,
                retry_hint: None,
                unadmitted: false,
            };
            phase3_writeback(&state.store, clock, &[(id.clone(), result)], false)
                .await
                .unwrap();
        }
    }

    #[test]
    fn test_build_cron_prompt_with_channel() {
        let snapshot = make_test_snapshot();
        let prompt = build_cron_prompt(&snapshot);
        assert!(prompt.contains("[Cron Task: test-job-1]"));
        assert!(prompt.contains("scheduled task"));
        assert!(prompt.contains("Do NOT call any messaging tool"));
        assert!(prompt.contains("Check the weather"));
    }

    #[test]
    fn test_build_cron_prompt_without_channel() {
        let mut snapshot = make_test_snapshot();
        snapshot.source_channel_id = None;
        let prompt = build_cron_prompt(&snapshot);
        assert!(prompt.contains("[Cron Task: test-job-1]"));
        assert!(!prompt.contains("scheduled task"));
        assert!(prompt.contains("Check the weather"));
    }

    /// The wiring guard for the fail-closed marker. A clock-driven job with no
    /// origin channel has nobody to answer an approval card, so the run must be
    /// marked unattended — otherwise a confirm-gated tool parks the whole job on
    /// the 120 s approval timeout.
    #[test]
    fn a_channelless_cron_job_runs_unattended() {
        use crate::gateway::execution_engine::UNATTENDED_KEY;
        let mut snapshot = make_test_snapshot();
        snapshot.source_channel_id = None;
        snapshot.source_conversation_id = None;
        assert_eq!(
            build_cron_metadata(&snapshot, &legacy(&snapshot))
                .get(UNATTENDED_KEY)
                .map(String::as_str),
            Some("true")
        );

        // Half a route is not a route: `is_channel_routable` needs both.
        let mut half = make_test_snapshot();
        half.source_conversation_id = None;
        assert!(build_cron_metadata(&half, &legacy(&half)).contains_key(UNATTENDED_KEY));
    }

    /// The negative half: a job with a full origin route CAN reach the user
    /// (`/approve` from the channel), so marking it would auto-deny a working
    /// human-in-the-loop path.
    #[test]
    fn a_channel_bound_cron_job_keeps_its_approval_route() {
        use crate::gateway::execution_engine::UNATTENDED_KEY;
        let snapshot = make_test_snapshot();
        let metadata = build_cron_metadata(&snapshot, &legacy(&snapshot));
        assert!(!metadata.contains_key(UNATTENDED_KEY));
        assert_eq!(
            metadata.get("channel_id").map(String::as_str),
            Some("discord:general")
        );
        assert_eq!(
            metadata.get("conversation_id").map(String::as_str),
            Some("123456")
        );
    }

    /// `u-owner` (active Admin), `u-alice` (active Member), `u-walled`
    /// (deactivated Member).
    fn users() -> crate::gateway::security::store::SecurityStore {
        use crate::gateway::security::store::{SecurityStore, UserRole, UserStatus};
        let store = SecurityStore::in_memory().unwrap();
        store
            .create_user("u-alice", "Alice", UserRole::Member)
            .unwrap();
        store
            .create_user("u-walled", "Walled", UserRole::Member)
            .unwrap();
        store
            .update_user("u-walled", None, None, Some(UserStatus::Deactivated))
            .unwrap();
        store
    }

    fn owned_snapshot(owner: &str) -> JobSnapshot {
        let mut snapshot = make_test_snapshot();
        snapshot.owner_user_id = Some(owner.to_string());
        snapshot.scope_id = Some(format!("personal:{owner}"));
        snapshot
    }

    fn legacy(snapshot: &JobSnapshot) -> Granted {
        Granted::legacy(&fire_subject(snapshot))
    }

    /// A confirmed walled owner: this fire does not run, the result is a
    /// PERMANENT error whose text is the fire-log record of why.
    #[tokio::test]
    async fn a_walled_owners_fire_is_refused_permanently() {
        let snapshot = owned_snapshot("u-walled");
        let authority =
            crate::scope::authority::resolve_with(Some(&users()), &fire_subject(&snapshot));
        let result = admit_cron_fire(&snapshot, authority, 0)
            .await
            .expect_err("a walled owner must not fire");
        assert_eq!(result.status, RunStatus::Error);
        assert!(matches!(
            result.error_reason,
            Some(ErrorReason::Permanent(_))
        ));
        assert!(!result.retry_hint.expect("hint").retryable);
        let text = result.error.expect("fire log text");
        assert!(
            text.contains("principal deactivated") && text.contains("u-walled"),
            "{text}"
        );
    }

    /// R-a: a users-store READ error skips this fire as a TRANSIENT error —
    /// phase3 backs it off and never touches `enabled` for an error — and
    /// the fire log says why. Before round 11 this arm let the job run.
    #[tokio::test]
    async fn an_unknown_authority_skips_the_fire_and_keeps_the_job_retryable() {
        let store = users();
        store
            .conn
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .execute("DROP TABLE users", [])
            .unwrap();
        let snapshot = owned_snapshot("u-alice");
        let authority =
            crate::scope::authority::resolve_with(Some(&store), &fire_subject(&snapshot));
        let result = admit_cron_fire(&snapshot, authority, 0)
            .await
            .expect_err("an unknown authority must not run the job");
        assert!(matches!(
            result.error_reason,
            Some(ErrorReason::Transient(_))
        ));
        assert!(
            result.retry_hint.expect("hint").retryable,
            "must stay on the backoff ladder"
        );
        assert!(
            result.unadmitted,
            "phase3 must fire no chain successor for it"
        );
        assert!(result.error.unwrap().starts_with("authority unknown: "));
    }

    /// N4: a demoted (now Member) owner's job runs as a member, not as the
    /// operator an absent caller_role means.
    #[tokio::test]
    async fn a_member_owners_job_runs_with_a_member_ceiling() {
        let snapshot = owned_snapshot("u-alice");
        let authority =
            crate::scope::authority::resolve_with(Some(&users()), &fire_subject(&snapshot));
        let metadata = admit_cron_fire(&snapshot, authority, 0)
            .await
            .expect("active owner fires");
        assert_eq!(
            metadata.get("caller_role").map(String::as_str),
            Some("member")
        );
        assert_eq!(
            crate::spend::principal_from_metadata(&metadata),
            crate::spend::Principal::User("u-alice".to_string())
        );
    }

    /// An active admin's job is byte-identical to before: no caller_role.
    #[tokio::test]
    async fn an_admin_owners_job_carries_no_caller_role() {
        let snapshot = owned_snapshot(crate::gateway::security::store::OWNER_USER_ID);
        let authority =
            crate::scope::authority::resolve_with(Some(&users()), &fire_subject(&snapshot));
        let metadata = admit_cron_fire(&snapshot, authority, 0)
            .await
            .expect("admin fires");
        assert!(!metadata.contains_key("caller_role"));
    }

    /// `Legacy` through the real admission path: an owner-less job gets
    /// exactly the metadata it got before the resolver existed — the
    /// traceability and route keys, no scope keys, no caller_role.
    #[tokio::test]
    async fn a_legacy_fire_keeps_the_pre_resolver_metadata() {
        let snapshot = make_test_snapshot();
        let metadata = admit_cron_fire(&snapshot, FireAuthority::Legacy, 0)
            .await
            .expect("a legacy job fires");
        let expected: HashMap<String, String> = [
            ("cron_job_id", "test-job-1"),
            ("trigger_source", TriggerSource::Schedule.as_str()),
            ("source_channel_id", "discord:general"),
            ("channel_id", "discord:general"),
            ("conversation_id", "123456"),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
        assert_eq!(metadata, expected);
    }

    /// `build_cron_metadata` stamps owner/scope from the `Granted` it is
    /// handed (here the legacy one, i.e. the snapshot's persisted pair) —
    /// the fire path has no completing run to inherit metadata from, so the
    /// attribution comes from the fire-time verdict.
    #[test]
    fn owned_snapshot_emits_scope_metadata_keys() {
        let mut snapshot = make_test_snapshot();
        snapshot.owner_user_id = Some("u-alice".to_string());
        snapshot.scope_id = Some("personal:u-alice".to_string());
        let metadata = build_cron_metadata(&snapshot, &legacy(&snapshot));
        assert_eq!(
            metadata
                .get(crate::scope::OWNER_META_KEY)
                .map(String::as_str),
            Some("u-alice")
        );
        assert_eq!(
            metadata
                .get(crate::scope::SCOPE_META_KEY)
                .map(String::as_str),
            Some("personal:u-alice")
        );
    }

    /// The whole chain, from the RPC face to the money: a job created through
    /// `cron.create` fires with its creator's principal.
    ///
    /// The two tests above pin `build_cron_metadata` against a hand-filled
    /// snapshot, which proves the rehydration but says nothing about whether
    /// anything ever fills those columns. This one starts at the creating
    /// face, goes through the store, through `phase1_mark_due_jobs`'s real
    /// snapshot, and ends on the `Principal` the spend ledger would charge.
    /// Before the RPC face stamped, this ended on `Unattributed`.
    #[tokio::test]
    async fn a_job_created_over_the_rpc_face_fires_with_its_creators_principal() {
        use crate::tasks::cron::service::concurrency::phase1_mark_due_jobs;
        use crate::tasks::cron::store::CronStore;
        use crate::tasks::cron::{CronConfig, CronService};
        use crate::tasks::shared::clock::testing::FakeClock;

        let dir = tempfile::TempDir::new().unwrap();
        let db_path = dir.path().join("cron.db");
        let service = CronService::new(CronConfig {
            db_path: db_path.to_string_lossy().to_string(),
            ..CronConfig::default()
        })
        .unwrap();
        let cron = std::sync::Arc::new(tokio::sync::Mutex::new(service));

        let request = crate::gateway::protocol::JsonRpcRequest {
            jsonrpc: "2.0".to_string(),
            id: Some(serde_json::json!(1)),
            method: "cron.create".to_string(),
            params: Some(serde_json::json!({
                "name": "billed-job",
                "agent_id": "main",
                "prompt": "work",
                "schedule_kind": { "kind": "every", "every_ms": 60_000 },
            })),
        };
        let response = crate::scope::with_scope(
            Some(crate::scope::ScopeAttribution::personal("u-payer")),
            crate::gateway::handlers::cron::handle_create(request, cron.clone()),
        )
        .await;
        assert!(
            response.error.is_none(),
            "precondition: create must succeed"
        );

        // A fresh store off the same file: the fire path reads what was
        // persisted, not what the handler happened to hold in memory.
        let store = std::sync::Arc::new(tokio::sync::Mutex::new(CronStore::load(db_path).unwrap()));
        let clock = FakeClock::new(chrono::Utc::now().timestamp_millis() + 600_000);
        let snapshots = phase1_mark_due_jobs(&store, &clock, 300_000).await.unwrap();
        let snapshot = snapshots
            .iter()
            .find(|s| s.prompt.contains("work"))
            .expect("the due job must produce a snapshot");

        let metadata = build_cron_metadata(snapshot, &legacy(snapshot));
        assert_eq!(
            crate::scope::ScopeAttribution::from_persisted(
                metadata
                    .get(crate::scope::OWNER_META_KEY)
                    .map(String::as_str),
                metadata
                    .get(crate::scope::SCOPE_META_KEY)
                    .map(String::as_str),
            ),
            Some(crate::scope::ScopeAttribution::personal("u-payer")),
            "the beat must carry a rehydratable attribution for its creator"
        );
        assert_eq!(
            crate::spend::principal_from_metadata(&metadata),
            crate::spend::Principal::User("u-payer".to_string()),
            "the run this job fires must be billed to the person who scheduled \
             it, not to @unattributed"
        );
    }

    /// A legacy (pre-P1) job with no owner/scope columns emits neither key —
    /// the run stays unscoped, zero behavior change.
    #[test]
    fn legacy_unowned_snapshot_emits_no_scope_metadata() {
        let snapshot = make_test_snapshot();
        let metadata = build_cron_metadata(&snapshot, &legacy(&snapshot));
        assert!(!metadata.contains_key(crate::scope::OWNER_META_KEY));
        assert!(!metadata.contains_key(crate::scope::SCOPE_META_KEY));
    }

    /// Fail-closed: an owner present with an unparseable/incoherent scope_id

    /// must not emit a half-written attribution (mirrors
    /// `ScopeAttribution::from_persisted`'s own "never guess" contract).
    #[test]
    fn incoherent_snapshot_emits_no_scope_metadata() {
        let mut snapshot = make_test_snapshot();
        snapshot.owner_user_id = Some("u-alice".to_string());
        snapshot.scope_id = None;
        let metadata = build_cron_metadata(&snapshot, &legacy(&snapshot));
        assert!(!metadata.contains_key(crate::scope::OWNER_META_KEY));
        assert!(!metadata.contains_key(crate::scope::SCOPE_META_KEY));
    }

    #[test]
    fn fallback_note_names_requested_agent() {
        let n = fallback_note("oldie");
        assert!(n.contains("oldie"), "note must name the missing agent");
        assert!(n.contains("main"), "note must mention the fallback target");
    }

    #[test]
    fn prepend_fallback_note_prefixes_existing_output() {
        let out = prepend_fallback_note(Some("done".to_string()), "oldie");
        let expected = format!("{}\n{}", fallback_note("oldie"), "done");
        assert_eq!(out, expected);
    }

    #[test]
    fn prepend_fallback_note_uses_note_as_output_when_output_is_none() {
        let out = prepend_fallback_note(None, "oldie");
        assert_eq!(out, fallback_note("oldie"));
    }

    #[test]
    fn deliverable_text_suppresses_silent_protocol_tokens() {
        assert_eq!(deliverable_text("ALEPH_SILENT_COMPLETE"), None);
        assert_eq!(deliverable_text("  ALEPH_NO_REPLY \n"), None);
        assert_eq!(deliverable_text("ALEPH_HEARTBEAT_OK"), None);
    }

    #[test]
    fn deliverable_text_unwraps_needs_attention_payload() {
        assert_eq!(
            deliverable_text("ALEPH_NEEDS_ATTENTION: disk at 95%").as_deref(),
            Some("disk at 95%")
        );
    }

    #[test]
    fn deliverable_text_passes_normal_text_through() {
        // Mixed content is a normal reply, not a token (tokens must be the
        // entire message) — it must reach the channel untouched.
        assert_eq!(
            deliverable_text("All good. ALEPH_HEARTBEAT_OK").as_deref(),
            Some("All good. ALEPH_HEARTBEAT_OK")
        );
        assert_eq!(
            deliverable_text("Weather: sunny, 22°C").as_deref(),
            Some("Weather: sunny, 22°C")
        );
    }

    async fn test_registry_with_main() -> (tempfile::TempDir, AgentRegistry) {
        use crate::gateway::agent_instance::AgentInstanceConfig;
        use crate::gateway::session_store::sqlite_backend::{
            SqliteSessionStore, SqliteSessionStoreConfig,
        };
        use crate::gateway::session_store::SessionStore;

        let temp = tempfile::tempdir().unwrap();
        let store: Arc<dyn SessionStore> = Arc::new(
            SqliteSessionStore::new(SqliteSessionStoreConfig {
                db_path: temp.path().join("s.db"),
                ..Default::default()
            })
            .unwrap(),
        );
        let registry = AgentRegistry::new(); // default_agent = "main"
        let main = AgentInstance::new(
            AgentInstanceConfig {
                agent_id: "main".to_string(),
                workspace: temp.path().join("ws"),
                agent_dir: temp.path().join("agents/main"),
                ..Default::default()
            },
            store,
        )
        .unwrap();
        registry.register(main).await;
        (temp, registry)
    }

    #[tokio::test]
    async fn resolve_uses_requested_agent_when_present() {
        let (_t, registry) = test_registry_with_main().await;
        let (inst, used, fell_back) = resolve_cron_agent(&registry, "main").await.unwrap();
        assert_eq!(inst.id(), "main");
        assert_eq!(used, "main");
        assert!(!fell_back);
    }

    #[tokio::test]
    async fn resolve_falls_back_to_default_when_missing() {
        let (_t, registry) = test_registry_with_main().await;
        let (inst, used, fell_back) = resolve_cron_agent(&registry, "ghost").await.unwrap();
        assert_eq!(inst.id(), "main");
        assert_eq!(used, "main");
        assert!(fell_back);
    }

    #[tokio::test]
    async fn resolve_returns_none_when_default_absent() {
        let registry = AgentRegistry::new(); // empty: no "main"
        assert!(resolve_cron_agent(&registry, "ghost").await.is_none());
    }
}
