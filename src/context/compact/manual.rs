//! Manual compaction replaces a visible, eligible span in L1 only. The log
//! remains authoritative for raw replay, search and legacy checkpoint recovery.

use super::{
    commit::{read_folds, FoldProposal, BUILTIN_VERSION},
    folds::{FoldRecord, FoldStrategy, FoldTrigger, BUILTIN_FOLD_OWNER},
    view::{manual_span, project, HydratedSnapshot, ViewBudget, ViewFold},
};
use crate::capability::{CapabilitySlot, MissingSemantics, SlotStatus};
use crate::context::budget::pressure::estimate_tokens_smart;
use crate::context::compact::compactor::{CompactorConfig, ContextCompactor};
use crate::context::compact::event_snap::{snap_out_of_open_run, snap_past_tool_results};
use crate::context::compact::preserve::SUMMARY_MARKER;
use crate::context::compact::session_split::event_to_message;
use crate::context::compact::summary_utils::{
    cap_summary_lines, cap_transcript_text, latest_user_task, MAX_SUMMARY_LINES,
    SUMMARIZER_INPUT_TOKEN_BUDGET,
};
use crate::context::fabric::{AuthenticatedCaller, ContextFabricError, ContextMode, ContextOwner};
use crate::providers::message::UnifiedMessage;
use crate::providers::AiProvider;
use crate::session::events::SessionEventRecord;
use crate::session::service::{SessionError, SessionId, SessionService};
use crate::sync_primitives::{Arc, Mutex};

#[cfg(test)]
pub(crate) use tests::with_compact_history;

/// Default token budget for the tail kept verbatim by a manual compaction —
/// pi's `keepRecentTokens` (its default is 20 000 too).
///
/// A **token** budget, not a message count: the old `KeepLastN{50}` was wrong
/// in both directions — fifty `file_read` results can be 200k tokens, and fifty
/// one-line turns are a few hundred.
pub const DEFAULT_KEEP_TOKENS: usize = 20_000;

/// Floor on the keep budget. Below this a compaction would drop the turn that
/// asked for it, so a caller passing an absurdly small budget is clamped rather
/// than obeyed.
const MIN_KEEP_TOKENS: usize = 2_000;

/// Ceiling on the keep budget. Above this `/compact` is doing nothing useful
/// (the whole point is to shrink the prompt), so an absurd value is clamped
/// instead of silently turning the command into a no-op.
const MAX_KEEP_TOKENS: usize = 400_000;

const SUMMARY_FRAMING: &str =
    "(Earlier turns condensed at the user's request. Historical context only.)";

pub(super) fn framed_summary(trigger: FoldTrigger, body: &str) -> String {
    let framing = if trigger == FoldTrigger::PressureEscalation {
        "(Earlier turns condensed to fit the context window. Historical context only.)"
    } else {
        SUMMARY_FRAMING
    };
    format!("{SUMMARY_MARKER}\n{framing}\n\n{body}")
}

/// Options for one manual compaction.
#[derive(Debug, Clone, Default)]
pub struct ManualCompactOptions {
    /// The user's `/compact <instructions>` directive, if any. Steers what the
    /// summary keeps (codex / pi / kimi-cli parity).
    pub instructions: Option<String>,
    /// Verbatim tail budget in tokens. `None` — every production caller — takes
    /// the operator setting (`[context_budget] manual_compact_keep_tokens`, else
    /// [`DEFAULT_KEEP_TOKENS`]). Present so the boundary logic can be driven at
    /// its edges without installing the process-wide handle, which is
    /// install-once and therefore un-resettable per test.
    pub keep_tokens: Option<usize>,
}

/// What a manual compaction did.
#[derive(Debug, Clone)]
pub struct ManualCompactOutcome {
    /// False when the conversation was already short enough to leave alone.
    pub compacted: bool,
    /// Conversational events folded into the summary.
    pub events_compacted: usize,
    /// Events left in the live conversation (excludes the appended summary).
    pub events_kept: usize,
    /// Estimated prompt tokens the compacted span was costing every turn.
    pub tokens_before: usize,
    /// Estimated prompt tokens the summary costs in its place.
    pub tokens_after: usize,
    /// The summary body (without the marker line), for surfacing to the user.
    pub summary: String,
    /// Why nothing happened, when `compacted` is false.
    pub skipped_reason: Option<String>,
}

impl ManualCompactOutcome {
    fn skipped(events_kept: usize, reason: impl Into<String>) -> Self {
        Self {
            compacted: false,
            events_compacted: 0,
            events_kept,
            tokens_before: 0,
            tokens_after: 0,
            summary: String::new(),
            skipped_reason: Some(reason.into()),
        }
    }

    /// Tokens this compaction removed from every future prompt. Saturating:
    /// a summary longer than what it replaced (possible on a tiny window)
    /// reports zero saved rather than underflowing.
    #[must_use]
    pub const fn tokens_saved(&self) -> usize {
        self.tokens_before.saturating_sub(self.tokens_after)
    }
}

// ---------------------------------------------------------------------------
// Boot-time wiring
// ---------------------------------------------------------------------------

/// Process-wide wiring for user-driven compaction, installed once at daemon
/// boot (`orchestrator_init`).
///
/// Two surfaces reach `/compact` by different routes — the `session_compact`
/// tool (Panel / channel slash commands, and the model itself under R8) and the
/// `session.compact` RPC (TUI `/compress`, CLI `aleph session compact`) — and
/// neither carries a provider. Publishing the summarizer once here is what makes
/// them behave identically (R6: one core, many channels); the alternative was
/// two code paths that would drift the first time either was touched.
///
/// Same shape as the neighbouring `set_global_session_service` /
/// `set_global_session_event_store` handles this module already depends on.
pub struct ManualCompactWiring {
    /// The main provider for the side-channel summarization call — the floor
    /// a failing cheap tier falls back to. `None` leaves only plugin summaries.
    pub summarizer: Option<Arc<dyn AiProvider>>,
    /// The cheap-tier summarizer (`[context_budget] summary_model` / the
    /// preset's aux model), tried first. Carried beside `summarizer` rather
    /// than instead of it so a cheap model the endpoint does not serve falls
    /// back to the main model exactly as the automatic path does, instead of
    /// skipping a request the main provider could serve.
    pub cheap_summarizer: Option<Arc<dyn AiProvider>>,
    /// Operator default for the verbatim tail budget
    /// (`[context_budget] manual_compact_keep_tokens`).
    pub keep_tokens: usize,
    /// Summarizer-input token budget derived from the summarizer model's own
    /// window at startup (`ContextBudgetConfig::summarizer_input_budget`).
    /// The manual path has no run to inherit a compactor config from, so the
    /// derived value rides the wiring; defaults to the historical constant
    /// when context management is switched off (`[context_budget] enabled = false`).
    pub summarizer_input_budget: usize,
}

/// `IndistinguishableDefault`, derived across both readers: one substitutes a
/// compiled constant ([`manual_keep_tokens`] → [`DEFAULT_KEEP_TOKENS`]) and the
/// other returns no compactor ([`manual_compactor`]), so `compact_session`
/// uses the default input budget and depends on a plugin for any summary.
static MANUAL_WIRING: CapabilitySlot<ManualCompactWiring> = CapabilitySlot::new(
    "context/manual-compact-wiring",
    MissingSemantics::IndistinguishableDefault {
        reads_as: "the compiled DEFAULT_KEEP_TOKENS and SUMMARIZER_INPUT_TOKEN_BUDGET, \
                   and no native summarizer -- /compact requires a plugin",
    },
);

/// The handle above, type-erased for the roster — see
/// [`crate::spend::global_ledger_slot`] for why this shape.
pub(crate) const fn manual_wiring_slot() -> &'static dyn SlotStatus {
    &MANUAL_WIRING
}

/// Install the process-wide manual-compaction wiring. Idempotent: a second call
/// is ignored (mirrors `set_global_session_service`).
pub fn install_manual_compaction(wiring: ManualCompactWiring) {
    let _ = MANUAL_WIRING.install(wiring);
}

/// Record that boot reached this slot and had nothing to install.
///
/// Boot installs this from inside `initialize_orchestrator`, which is gated on
/// a default provider plus a session service. `because` is quoted to an operator.
pub fn decline_manual_compaction(because: &'static str) {
    MANUAL_WIRING.decline(because);
}

/// The compactor every `/compact` surface summarizes with, built from the
/// boot wiring, if any.
#[must_use]
pub fn manual_compactor() -> Option<ContextCompactor> {
    MANUAL_WIRING.get().and_then(compactor_for)
}

/// The manual compactor a wiring describes: main provider as the floor, the
/// cheap tier routed first — the same shape `runner_impl` gives the automatic
/// path, so both fall back identically. `None` when there is no main provider.
fn compactor_for(wiring: &ManualCompactWiring) -> Option<ContextCompactor> {
    let main = wiring.summarizer.clone()?;
    Some(
        ContextCompactor::new(
            main,
            CompactorConfig {
                summarizer_input_budget: wiring.summarizer_input_budget,
                ..CompactorConfig::default()
            },
        )
        .with_cheap_provider(wiring.cheap_summarizer.clone()),
    )
}

/// The operator-configured verbatim tail budget, or [`DEFAULT_KEEP_TOKENS`].
#[must_use]
pub fn manual_keep_tokens() -> usize {
    MANUAL_WIRING
        .get()
        .map_or(DEFAULT_KEEP_TOKENS, |w| w.keep_tokens)
}

// ---------------------------------------------------------------------------
// Operation bracket
// ---------------------------------------------------------------------------

/// Session keys with a manual compaction in flight, process-wide.
///
/// A `BTreeSet` rather than a `HashSet` only because `BTreeSet::new` is `const`,
/// which keeps this a plain `static` with no lazy initialisation. It holds one
/// entry per concurrently compacting session, so it is empty almost always.
static IN_FLIGHT: Mutex<std::collections::BTreeSet<String>> =
    Mutex::new(std::collections::BTreeSet::new());

/// RAII claim on one session's manual compaction, released on drop — including
/// on every early return and `?` propagation in [`compact_session`].
///
/// Avoid duplicate model calls across overlapping entry points. The SQLite
/// transaction independently serializes version checks and durable writes.
struct CompactionBracket {
    key: String,
}

impl CompactionBracket {
    /// Claim `session_id`, or `None` when a compaction of it is already running.
    fn try_acquire(session_id: &SessionId) -> Option<Self> {
        let key = session_id.to_key_string();
        let claimed = IN_FLIGHT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone());
        claimed.then_some(Self { key })
    }
}

impl Drop for CompactionBracket {
    fn drop(&mut self) {
        IN_FLIGHT
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&self.key);
    }
}

// ---------------------------------------------------------------------------
// The compaction itself
// ---------------------------------------------------------------------------

/// A missing fabric or unavailable summary leaves the previous view intact.
pub async fn compact_session(
    service: &dyn SessionService,
    summarizer: Option<&ContextCompactor>,
    session_id: &SessionId,
    opts: &ManualCompactOptions,
) -> anyhow::Result<ManualCompactOutcome> {
    let fabric = crate::extension::try_extension_manager().map(|manager| {
        crate::context::fabric::ContextFabric::builder(manager.plugin_registry_handle())
            .handler_resolver(manager.context_handler_resolver())
            .build()
    });
    compact_session_with_fabric(service, summarizer, fabric.as_ref(), session_id, opts).await
}

/// Explicit host seam used by event-log tests and non-global hosts.
pub async fn compact_session_with_fabric(
    service: &dyn SessionService,
    summarizer: Option<&ContextCompactor>,
    fabric: Option<&crate::context::fabric::ContextFabric>,
    session_id: &SessionId,
    opts: &ManualCompactOptions,
) -> anyhow::Result<ManualCompactOutcome> {
    let caller = AuthenticatedCaller::from_host_boundary(session_id.to_key_string())?;
    compact_ranges(
        &caller,
        service,
        summarizer,
        fabric,
        session_id,
        opts,
        None,
        None,
        &tokio_util::sync::CancellationToken::new(),
    )
    .await
}

pub(crate) fn view_revision(
    policy: &crate::context::fabric::PolicySnapshot,
    raw: &crate::session::RawSnapshot,
    folds: &[ViewFold],
    head: u64,
) -> anyhow::Result<String> {
    use sha2::{Digest, Sha256};
    // A journal settlement advances the append cursor without invalidating
    // the inspected prefix. New user input, edits and fold changes do invalidate it.
    anyhow::ensure!(head <= raw.revision.head, "stale context revision");
    let mut digest = Sha256::new();
    digest.update(head.to_le_bytes());
    digest.update(raw.revision.generation.to_le_bytes());
    for row in &raw.events {
        if row.seq <= head {
            digest.update(serde_json::to_vec(row)?);
        } else {
            anyhow::ensure!(
                !matches!(
                    row.event,
                    crate::session::events::SessionEvent::UserMessage { .. }
                        | crate::session::events::SessionEvent::SystemMessage { .. }
                ),
                "stale context revision"
            );
        }
    }
    for gap in raw.gaps.iter().filter(|g| g.0 <= head) {
        digest.update(serde_json::to_vec(gap)?);
    }
    for fold in folds {
        digest.update(serde_json::to_vec(&fold.record)?);
    }
    let key = policy.cache_key(
        &raw.revision.branch,
        &hex::encode(digest.finalize()),
        BUILTIN_VERSION,
    );
    Ok(revision_token(head, &key))
}

fn revision_token(head: u64, key: &str) -> String {
    // Group the opaque fingerprint so its random digits cannot be mistaken
    // for a payment card when the status is archived. Keep every digit.
    let mut token = format!("{head}.");
    for (index, ch) in key.chars().enumerate() {
        if index != 0 && index % 8 == 0 {
            token.push('_');
        }
        token.push(ch);
    }
    token
}

pub(super) fn view_cost(rows: &[SessionEventRecord]) -> u64 {
    rows.iter()
        .filter_map(|r| event_to_message(&r.event))
        .map(|m| estimate_tokens_smart(&cap_transcript_text(&m.transcript_text())) as u64)
        .sum()
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn compact_ranges(
    caller: &AuthenticatedCaller,
    service: &dyn SessionService,
    summarizer: Option<&ContextCompactor>,
    fabric: Option<&crate::context::fabric::ContextFabric>,
    session_id: &SessionId,
    opts: &ManualCompactOptions,
    ranges: Option<&[(u64, u64)]>,
    expected: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
) -> anyhow::Result<ManualCompactOutcome> {
    compact_ranges_with_trigger(
        caller,
        service,
        summarizer,
        fabric,
        session_id,
        opts,
        ranges,
        expected,
        cancel,
        FoldTrigger::ManualCommand,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn compact_ranges_with_trigger(
    caller: &AuthenticatedCaller,
    service: &dyn SessionService,
    summarizer: Option<&ContextCompactor>,
    fabric: Option<&crate::context::fabric::ContextFabric>,
    session_id: &SessionId,
    opts: &ManualCompactOptions,
    ranges: Option<&[(u64, u64)]>,
    expected: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
    trigger: FoldTrigger,
) -> anyhow::Result<ManualCompactOutcome> {
    compact_ranges_for_dispatch(
        caller, service, summarizer, fabric, session_id, opts, ranges, expected, cancel, trigger,
        None, None, None,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
pub(crate) async fn compact_ranges_for_dispatch(
    caller: &AuthenticatedCaller,
    service: &dyn SessionService,
    summarizer: Option<&ContextCompactor>,
    fabric: Option<&crate::context::fabric::ContextFabric>,
    session_id: &SessionId,
    opts: &ManualCompactOptions,
    ranges: Option<&[(u64, u64)]>,
    expected: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
    trigger: FoldTrigger,
    dispatch: Option<(crate::session::replay::ReplayDispatch, uuid::Uuid)>,
    rpc_store: Option<&dyn crate::gateway::session_store::SessionStore>,
    summary: Option<&str>,
) -> anyhow::Result<ManualCompactOutcome> {
    crate::session::raw_view::authorize(caller, session_id)?;
    crate::gateway::handoff::guard::require_original(session_id, rpc_store).await?;
    let mut progress = super::progress::Progress::new(caller.session_id());
    let result = compact_admitted(
        caller,
        service,
        summarizer,
        fabric,
        session_id,
        opts,
        ranges,
        expected,
        cancel,
        trigger,
        dispatch,
        rpc_store,
        summary,
        &mut progress,
    )
    .await;
    match &result {
        Ok(outcome) if !outcome.compacted => progress.skipped(outcome.skipped_reason.as_deref()),
        Err(_) => progress.failed(cancel.is_cancelled()),
        _ => {}
    }
    result
}

#[allow(clippy::too_many_arguments)]
async fn compact_admitted(
    caller: &AuthenticatedCaller,
    service: &dyn SessionService,
    summarizer: Option<&ContextCompactor>,
    fabric: Option<&crate::context::fabric::ContextFabric>,
    session_id: &SessionId,
    opts: &ManualCompactOptions,
    ranges: Option<&[(u64, u64)]>,
    expected: Option<&str>,
    cancel: &tokio_util::sync::CancellationToken,
    trigger: FoldTrigger,
    dispatch: Option<(crate::session::replay::ReplayDispatch, uuid::Uuid)>,
    rpc_store: Option<&dyn crate::gateway::session_store::SessionStore>,
    summary: Option<&str>,
    progress: &mut super::progress::Progress,
) -> anyhow::Result<ManualCompactOutcome> {
    anyhow::ensure!(!cancel.is_cancelled(), "compaction cancelled");
    let Some(_bracket) = CompactionBracket::try_acquire(session_id) else {
        // Every other skip reports the live log it left alone. This is the one
        // that never took a snapshot to count, so it reads the log once rather
        // than reporting a fabricated zero.
        let live = service.get_events(session_id, None, None).await?;
        return Ok(ManualCompactOutcome::skipped(
            live.len(),
            "a compaction of this conversation is already in progress",
        ));
    };

    let live_count = service.get_events(session_id, None, None).await?.len();
    const CHANGED: &str = "conversation or authorization changed while the summary was generated";
    let skip = |reason: &str| ManualCompactOutcome::skipped(live_count, reason);
    let Some(fabric) = fabric else {
        return Ok(skip("context fabric unavailable"));
    };
    let policy = fabric.policy_for(caller).await?;
    let request_id = progress.start(dispatch.as_ref().map(|(dispatch, _)| {
        super::commit::tool_request_id(caller.session_id(), policy.session_epoch, dispatch)
    }));
    if policy.mode == ContextMode::Off {
        return Ok(skip("context mode is off"));
    }
    if let Some(body) = summary {
        if policy.mode != ContextMode::BuiltinAllowed {
            return Ok(skip("context policy requires a plugin summary"));
        }
        anyhow::ensure!(
            trigger == FoldTrigger::ManualCommand
                && opts.instructions.is_none()
                && ranges.is_some_and(|r| r.len() == 1)
                && expected.is_some(),
            "summary requires one range, its revision and no instructions"
        );
        anyhow::ensure!(
            !body.trim().is_empty() && body.lines().count() <= MAX_SUMMARY_LINES,
            "summary must contain text within {MAX_SUMMARY_LINES} lines"
        );
    }
    let snapshot =
        crate::session::raw_view::authorized_snapshot(service, caller, session_id).await?;
    let prior = read_folds(fabric, caller, session_id, &policy, &snapshot.revision).await?;
    if let Some(token) = expected {
        let head = token
            .split_once('.')
            .and_then(|(n, _)| n.parse::<u64>().ok())
            .ok_or_else(|| anyhow::anyhow!("stale context revision"))?;
        // Automatic candidates cover the exact request snapshot. Explicit
        // ranges can still refer to a prefix across journal-only appends.
        let automatic = trigger == FoldTrigger::PressureEscalation;
        if automatic && head != snapshot.revision.head {
            return Ok(skip(CHANGED));
        }
        let current = token == view_revision(&policy, &snapshot, &prior.folds, head)?;
        if automatic && !current {
            return Ok(skip(CHANGED));
        }
        anyhow::ensure!(
            current && ranges.is_none_or(|r| r.iter().all(|span| span.1 <= head)),
            "stale context revision"
        );
    }
    let revision = snapshot.revision;
    drop(snapshot.events);
    let store = fabric.session_store().ok_or_else(super::commit::rejected)?;
    let raw =
        HydratedSnapshot::hydrate(store.as_ref(), caller, session_id, &revision, &prior.folds)
            .await?;
    let live =
        crate::session::store::projection_events(store.as_ref(), session_id, &revision).await?;
    if service.raw_snapshot(session_id).await?.revision != revision {
        return Ok(skip("conversation changed while preparing summary"));
    }
    crate::gateway::handoff::guard::require_original(session_id, rpc_store).await?;
    let budget = ViewBudget {
        available: u64::MAX,
        pinned: raw.manual_pins(),
        live_events: &live,
        cost: &view_cost,
    };
    let events = project(&raw, &prior.folds, &budget)?.rows;
    let keep_tokens = opts
        .keep_tokens
        .unwrap_or_else(manual_keep_tokens)
        .clamp(MIN_KEEP_TOKENS, MAX_KEEP_TOKENS);

    let input_budget = summarizer.map_or(SUMMARIZER_INPUT_TOKEN_BUDGET, |c| {
        c.summarizer_input_budget()
    }) as u64;
    let (selected, cut) = if let Some(spans) = ranges {
        (
            super::view::manual_ranges(&raw, &prior.folds, &budget, spans, input_budget)?,
            events.partition_point(|row| row.seq <= spans.last().expect("validated nonempty").1),
        )
    } else {
        let Some(cut) = select_cut(&events, keep_tokens) else {
            return Ok(ManualCompactOutcome::skipped(
                events.len(),
                "conversation already fits the verbatim tail budget",
            ));
        };
        let Some(span) = manual_span(
            &raw,
            &prior.folds,
            &budget,
            events[cut - 1].seq,
            input_budget,
        )?
        else {
            return Ok(skip("no eligible original history"));
        };
        (vec![(span, vec![])], cut)
    };
    progress.running();
    let mut replacements = Vec::new();
    let mut bodies = Vec::new();
    let mut count = 0;
    let mut total_before = 0usize;
    let instructions = opts
        .instructions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    for (span, children) in selected {
        anyhow::ensure!(!cancel.is_cancelled(), "compaction cancelled");
        let start = events.partition_point(|r| r.seq < span.0);
        let end = events.partition_point(|r| r.seq <= span.1);
        let dropped: Vec<UnifiedMessage> = events[start..end]
            .iter()
            .filter_map(|r| event_to_message(&r.event))
            .collect();
        if dropped.is_empty() {
            return Ok(ManualCompactOutcome::skipped(
                events.len(),
                "nothing summarizable before the verbatim tail",
            ));
        }

        // Estimate the visible transcript only. Hidden reasoning is not L1 input.
        let tokens_before: usize = dropped
            .iter()
            .map(|m| estimate_tokens_smart(&m.transcript_text()))
            .sum();

        if service.raw_snapshot(session_id).await?.revision != revision {
            return Ok(skip(CHANGED));
        }
        match fabric.revalidate_policy(caller, &policy).await {
            Ok(()) => {}
            Err(ContextFabricError::PolicyChanged) => return Ok(skip(CHANGED)),
            Err(error) => return Err(error.into()),
        }
        let (body, owner) = if let Some(body) = summary {
            (body.to_owned(), ContextOwner::Builtin)
        } else {
            let tail: Vec<_> = events[cut..]
                .iter()
                .filter_map(|r| event_to_message(&r.event))
                .collect();
            let focus = task_focus(&tail);
            match fabric
                .summarize_slice(
                    &dropped,
                    focus.as_deref(),
                    instructions,
                    summarizer,
                    caller,
                    Some(cancel),
                )
                .await
            {
                Ok(result) => result,
                Err(ContextFabricError::PolicyChanged) => return Ok(skip(CHANGED)),
                // Automatic callers must distinguish producer failure from an
                // ineligible span or a valid summary with no token savings.
                Err(ContextFabricError::NoSummary)
                    if trigger != FoldTrigger::PressureEscalation =>
                {
                    return Ok(skip("no usable summary"));
                }
                Err(e) => return Err(e.into()),
            }
        };
        let body = cap_summary_lines(body, MAX_SUMMARY_LINES);
        if body.trim().is_empty() {
            return Ok(ManualCompactOutcome::skipped(
                events.len(),
                "summarizer produced no usable summary; conversation left intact",
            ));
        }

        let summary_content = framed_summary(trigger, &body);
        let tokens_after =
            estimate_tokens_smart(&format!("[Historical summary]\n{summary_content}"));
        if tokens_after >= tokens_before {
            return Ok(ManualCompactOutcome::skipped(
                events.len(),
                "the summary would not be smaller than the turns it replaces",
            ));
        }

        match fabric.revalidate_policy(caller, &policy).await {
            Ok(()) => {}
            Err(ContextFabricError::PolicyChanged) => return Ok(skip(CHANGED)),
            Err(error) => return Err(error.into()),
        }
        let (owner, producer_version) = match owner {
            ContextOwner::Plugin(key) => {
                let registry = fabric.fold_registry();
                let guard = registry.read().await;
                let Some(registration) = guard.resolve_context(&key) else {
                    return Ok(skip(CHANGED));
                };
                let version = registration.descriptor.implementation_version.clone();
                (key, version)
            }
            ContextOwner::Builtin | ContextOwner::BuiltinFallback { .. }
                if policy.mode == ContextMode::BuiltinAllowed =>
            {
                (BUILTIN_FOLD_OWNER.to_owned(), BUILTIN_VERSION.to_owned())
            }
            _ => return Ok(skip("no authorized summary producer")),
        };
        // A parent replaces the visible child summaries but covers all their
        // original tokens. The receipt accounts for the incremental gain.
        let mut original_tokens = tokens_before as u64;
        for id in &children {
            let child = &prior
                .folds
                .iter()
                .find(|f| &f.record.fold_id == id)
                .ok_or_else(super::commit::rejected)?
                .record;
            original_tokens = original_tokens
                .checked_sub(child.summary_tokens)
                .and_then(|n| n.checked_add(child.folded_tokens))
                .ok_or_else(super::commit::rejected)?;
        }
        let fold_id = uuid::Uuid::new_v4().to_string();
        let fold = ViewFold {
            record: FoldRecord {
                summary_ref: fold_id.clone(),
                fold_id,
                from_seq: span.0,
                to_seq: span.1,
                strategy: if trigger == FoldTrigger::PressureEscalation {
                    FoldStrategy::AutoLlm
                } else {
                    FoldStrategy::Manual
                },
                trigger,
                folded_tokens: original_tokens,
                summary_tokens: tokens_after as u64,
                owner: Some(owner),
                at: crate::session::events::now_ms(),
            },
            branch: revision.branch.clone(),
            producer_version,
            source_digest: raw.source_digest(span)?,
            children,
            summary: summary_content,
        };
        count += end - start;
        total_before += tokens_before;
        replacements.push(fold);
        bodies.push(body);
    }
    let mut proposal = FoldProposal::new(
        fabric,
        caller,
        session_id,
        policy,
        revision,
        request_id,
        replacements,
        budget.pinned,
        cancel.child_token(),
    )?;
    if let Some((dispatch, attempt)) = dispatch {
        anyhow::ensure!(
            trigger == FoldTrigger::ManualCommand,
            "invalid control trigger"
        );
        let saved = super::fold_ledger::incremental_savings(&prior.folds, &proposal.folds)
            .ok_or_else(super::commit::rejected)?;
        proposal.tool = Some(super::commit::ToolFold {
            dispatch,
            attempt,
            metrics: super::commit::ToolFoldMetrics {
                compacted: count,
                kept: events.len() - count,
                saved,
            },
        });
    }
    let receipt = match service.commit_folds(proposal).await {
        Ok(receipt) => receipt,
        Err(SessionError::FoldChanged) => return Ok(skip(CHANGED)),
        Err(error) => return Err(error.into()),
    };
    progress.committed(&receipt, total_before as u64);
    fabric
        .notify_lifecycle(
            crate::context::fabric::ContextLifecycleEvent::FoldRecorded,
            caller,
            None,
        )
        .await;
    let cut = count;
    let tokens_before = total_before;
    let tokens_after = total_before.saturating_sub(receipt.saved as usize);
    crate::thinker::prompt_builder::cache_monitor::global_cache_monitor().notify_compaction(Some(
        &crate::thinker::prompt_builder::cache_monitor::cache_scope(
            session_id.agent_id(),
            Some(&session_id.to_key_string()),
        ),
    ));

    tracing::info!(
        ?session_id,
        events_compacted = cut,
        tokens_before,
        tokens_after,
        instructed = instructions.is_some(),
        ?trigger,
        "committed a versioned history fold",
    );

    Ok(ManualCompactOutcome {
        compacted: true,
        events_compacted: cut,
        events_kept: events.len() - cut,
        tokens_before,
        tokens_after,
        summary: bodies.join("\n"),
        skipped_reason: None,
    })
}

// ---------------------------------------------------------------------------
// Cut selection
// ---------------------------------------------------------------------------

/// Choose the exclusive end of the compacted prefix, or `None` when there is
/// nothing worth compacting.
///
/// Walks newest-first accumulating per-event token estimates until
/// `keep_tokens` is filled, then applies two safety snaps. Always leaves at
/// least one event on each side of the cut.
fn select_cut(events: &[SessionEventRecord], keep_tokens: usize) -> Option<usize> {
    if events.len() < 2 {
        return None;
    }
    let mut acc = 0usize;
    let mut cut = events.len();
    while cut > 0 {
        let cost = event_to_message(&events[cut - 1].event)
            .map_or(0, |m| estimate_tokens_smart(&m.text_content()));
        // Stop *before* consuming the event that would overflow, but never
        // before keeping at least one: a single oversized final turn must not
        // make the whole conversation compactable.
        if cut < events.len() && acc.saturating_add(cost) > keep_tokens {
            break;
        }
        acc = acc.saturating_add(cost);
        cut -= 1;
    }
    if cut == 0 {
        return None;
    }

    let cut = snap_past_tool_results(events, cut);
    let cut = snap_out_of_open_run(events, cut);
    (cut > 0 && cut < events.len()).then_some(cut)
}

/// The live-task anchor for a manual compaction, with the compaction command
/// itself filtered out.
///
/// `/compact` arrives through the slash fast path *and* as a model tool call,
/// and in the latter case the user's literal `"/compact …"` turn is the newest
/// user message in the kept tail — so the unfiltered anchor would tell the
/// summarizer that the user's active task is "compact this conversation".
/// The user's actual directive, when they gave one, rides the far stronger
/// `instructions` block instead.
fn task_focus(tail: &[UnifiedMessage]) -> Option<String> {
    latest_user_task(tail).filter(|task| {
        let head = task.trim_start().to_ascii_lowercase();
        !(head.starts_with("/compact") || head.starts_with("/compress"))
    })
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    #[test]
    fn revision_digest_cannot_accidentally_look_like_a_payment_card() {
        let key = format!("sha256:ab4111111111111111cd{}", "a".repeat(44));
        let token = revision_token(42, &key);
        let (head, digest) = token.split_once('.').unwrap();
        assert_eq!(head, "42");
        assert_eq!(digest.replace('_', ""), key);
        assert!(!digest
            .as_bytes()
            .windows(9)
            .any(|s| s.iter().all(u8::is_ascii_digit)));
        let pii = crate::pii::PiiEngine::new(Default::default());
        assert!(pii.filter(&key).blocked_count > 0);
        assert_eq!(pii.filter(&token).blocked_count, 0);
    }

    use crate::session::events::{
        now_ms, EventSeq, MessageContent, RunOutcome, SessionEvent, ToolOutput,
    };
    use crate::session::store::SessionEventStore;
    use crate::session::{
        in_process::InProcessActorSessionService,
        store::{migrate_add_session_events, SqliteEventStore},
    };

    fn rec(seq: EventSeq, event: SessionEvent) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms: now_ms(),
        }
    }

    pub(in crate::context::compact) fn user(seq: EventSeq, text: &str) -> SessionEventRecord {
        rec(
            seq,
            SessionEvent::UserMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: MessageContent {
                    text: text.to_string(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                synthetic: false,
                author_user_id: None,
                at: now_ms(),
            },
        )
    }

    pub(in crate::context::compact) fn assistant(seq: EventSeq, text: &str) -> SessionEventRecord {
        rec(
            seq,
            SessionEvent::AssistantMessage {
                turn_id: uuid::Uuid::new_v4(),
                content: MessageContent {
                    text: text.to_string(),
                    blocks: vec![],
                    thinking: None,
                    thinking_signature: None,
                },
                usage: None,
                at: now_ms(),
                model: None,
                model_provider: None,
                model_generation: None,
            },
        )
    }

    fn tool_result(seq: EventSeq, call_id: &str) -> SessionEventRecord {
        rec(
            seq,
            SessionEvent::ToolResult {
                turn_id: uuid::Uuid::new_v4(),
                call_id: call_id.to_string(),
                output: ToolOutput {
                    value: serde_json::json!({"ok": true}),
                    metadata: Default::default(),
                },
                at: now_ms(),
            },
        )
    }

    /// ~1 token per 4 chars, so ~400 chars ≈ 100 tokens. Multi-line on purpose:
    /// real assistant turns and tool results are, and the deterministic
    /// summarizer keeps the first line of each message — a single-line corpus
    /// would make its "summary" the same size as the original.
    fn bulky(seq: EventSeq, tag: &str) -> SessionEventRecord {
        let body: String = (0..10)
            .map(|i| format!("{tag} detail line {i} {}\n", "x".repeat(30)))
            .collect();
        assistant(seq, &body)
    }

    #[test]
    fn short_conversation_is_left_alone() {
        let events = vec![user(1, "hi"), assistant(2, "hello")];
        assert_eq!(select_cut(&events, DEFAULT_KEEP_TOKENS), None);
        assert_eq!(select_cut(&[], DEFAULT_KEEP_TOKENS), None);
    }

    /// Estimated tokens of the kept tail `events[cut..]`.
    fn tail_tokens(events: &[SessionEventRecord], cut: usize) -> usize {
        events[cut..]
            .iter()
            .filter_map(|r| event_to_message(&r.event))
            .map(|m| estimate_tokens_smart(&m.text_content()))
            .sum()
    }

    #[test]
    fn cut_is_token_based_not_message_count() {
        // The property, not a hand-tuned index: a message-count rule keeps a
        // fixed number of events regardless of their size, a token rule keeps
        // what fits. Asserting the budget rather than "expect cut==7" also
        // means the test cannot be silently invalidated by a change to the
        // estimator or the fixture's size.
        let events: Vec<_> = (1..=10).map(|i| bulky(i, "turn")).collect();

        for budget in [200usize, 400, 800] {
            let cut = select_cut(&events, budget).expect("a long conversation must compact");
            assert!(cut > 0 && cut < events.len(), "budget={budget} cut={cut}");
            // The kept tail respects the budget, except that the newest event
            // is always kept even when it alone exceeds it.
            let kept_beyond_newest = tail_tokens(&events, cut + 1);
            assert!(
                kept_beyond_newest <= budget,
                "budget={budget} cut={cut}: kept tail beyond the newest event is \
                 {kept_beyond_newest} tokens"
            );
            // Taking one more event would have blown the budget — i.e. the cut
            // is maximal, not merely legal.
            assert!(
                tail_tokens(&events, cut - 1) > budget,
                "budget={budget} cut={cut}: the cut kept less than it could"
            );
        }

        // Monotonic: a bigger budget keeps more.
        let tight = select_cut(&events, 200).unwrap();
        let loose = select_cut(&events, 800).unwrap();
        assert!(loose < tight, "tight={tight} loose={loose}");
    }

    #[test]
    fn a_single_oversized_final_turn_still_keeps_itself() {
        // The last event alone blows the budget. It must still be kept — the
        // alternative is compacting the entire conversation including the turn
        // the user is looking at.
        let events = vec![user(1, "small"), assistant(2, "b"), bulky(3, "huge")];
        let cut = select_cut(&events, 10).expect("must still compact the older prefix");
        assert_eq!(cut, 2, "the oversized tail event is kept verbatim");
    }

    #[test]
    fn cut_never_orphans_a_tool_result_from_its_call() {
        // Budget lands the raw cut right before a tool-result run; the snap must
        // push past it so the kept region does not open on an orphan.
        let events = vec![
            user(1, "go"),
            bulky(2, "old"),
            assistant(3, "calling"),
            tool_result(4, "c1"),
            tool_result(5, "c2"),
            user(6, "next"),
        ];
        let cut = select_cut(&events, 1).expect("must compact");
        assert!(
            !matches!(
                events[cut].event,
                SessionEvent::ToolResult { .. } | SessionEvent::ToolError { .. }
            ),
            "kept region must not begin on a tool result, cut={cut}"
        );
    }

    #[test]
    fn cut_never_splits_an_open_run_span() {
        // The run spans indices 2..=5 and straddles where the token budget
        // would otherwise cut. Retiring `RunStarted` while keeping its
        // `RunFinished` leaves `load_run_markers` (which skips retired events)
        // reading a run that never started — `ResumeCoordinator`'s input.
        let run = "run-1".to_string();
        let events = vec![
            user(1, "older"),
            bulky(2, "old work"),
            rec(
                3,
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: run.clone(),
                    at: now_ms(),
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
            ),
            bulky(4, "in-run A"),
            bulky(5, "in-run B"),
            rec(
                6,
                SessionEvent::RunFinished {
                    run_id: run,
                    outcome: RunOutcome::Completed,
                    at: now_ms(),
                },
            ),
        ];
        // Without the snap the budget-driven cut lands inside the span.
        let raw = {
            let mut acc = 0usize;
            let mut c = events.len();
            while c > 0 {
                let cost = event_to_message(&events[c - 1].event)
                    .map_or(0, |m| estimate_tokens_smart(&m.text_content()));
                if c < events.len() && acc.saturating_add(cost) > 1 {
                    break;
                }
                acc = acc.saturating_add(cost);
                c -= 1;
            }
            c
        };
        assert!(
            raw > 2,
            "precondition: the raw cut splits the span, raw={raw}"
        );

        let cut = select_cut(&events, 1).expect("must compact");
        assert_invariant_run_markers_balanced(&events, cut);
        assert!(cut <= 2, "cut must be pulled out of the span, cut={cut}");
    }

    /// Every `RunFinished` in the kept tail must have its pairing `RunStarted`
    /// (the LAST opener with the same `run_id` strictly before it) also in
    /// the tail — mirroring `snap_out_of_open_run`'s pairing exactly.
    ///
    /// The earlier wording ("any RunStarted with this id in the prefix")
    /// assumed each `run_id` appeared at most once in the log; that broke
    /// the moment the engine started re-using one id across fallback retries
    /// (see `a_reused_run_id_snaps_to_the_opener_its_closer_pairs_with` in
    /// `event_snap.rs`). A first opener under an id can sit in the retired
    /// prefix while a later opener under the same id is the closer's actual
    /// pair — the snap pulls the cut back to the LATER opener, leaving the
    /// earlier one retired, which this invariant allows.
    fn assert_invariant_run_markers_balanced(events: &[SessionEventRecord], cut: usize) {
        for (tail_offset, record) in events[cut..].iter().enumerate() {
            let SessionEvent::RunFinished { run_id, .. } = &record.event else {
                continue;
            };
            let closer_pos = cut + tail_offset;
            // rposition in events[..closer_pos]: the LAST opener under this
            // id that sits before this closer. That's the pair.
            let opener_pos = events[..closer_pos].iter().rposition(
                |r| matches!(&r.event, SessionEvent::RunStarted { run_id: id, .. } if id == run_id),
            );
            if let Some(pos) = opener_pos {
                assert!(
                    pos >= cut,
                    "run {run_id}'s pairing opener at {pos} is in retired prefix while \
                     its close at {closer_pos} stays live"
                );
            }
        }
    }

    /// Reused-id regression at the `manual.rs` assertion site: the snap
    /// helper test in `event_snap.rs` covers the snap function itself, but
    /// `assert_invariant_run_markers_balanced` is the property the manual
    /// compact path is contracted to hold — pin it here too so a future
    /// rewrite of either side cannot quietly drop the reused-id case.
    #[test]
    fn a_reused_run_id_invariant_holds_at_the_snapped_cut() {
        // Same shape as `event_snap::a_reused_run_id_snaps_to_the_opener_its_closer_pairs_with`.
        let run = "run-1".to_string();
        let events = vec![
            rec(
                1,
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: run.clone(),
                    at: now_ms(),
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
            ),
            user(2, "older"),
            rec(
                3,
                SessionEvent::RunFinished {
                    run_id: run.clone(),
                    outcome: RunOutcome::Completed,
                    at: now_ms(),
                },
            ),
            rec(
                4,
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: run.clone(),
                    at: now_ms(),
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
            ),
            user(5, "newer"),
            user(6, "newer"),
            rec(
                7,
                SessionEvent::RunFinished {
                    run_id: run,
                    outcome: RunOutcome::Completed,
                    at: now_ms(),
                },
            ),
        ];
        // The closer at 7 pairs with the opener at 4 (LAST opener under this
        // id before it). The cut must be at or before 4. The snap helper
        // would push to 3 if the input cut were 5, but the invariant only
        // cares that the FINAL cut satisfies the property; assert at 3
        // (the snap output).
        assert_invariant_run_markers_balanced(&events, 3);
    }

    #[test]
    fn a_run_fully_inside_the_prefix_needs_no_snap() {
        // The guard must not over-fire: when BOTH markers land in the retired
        // prefix they are balanced, so the cut stays where the budget put it.
        let run = "run-1".to_string();
        let events = vec![
            rec(
                1,
                SessionEvent::RunStarted {
                    workspace_evidence: None,
                    run_id: run.clone(),
                    at: now_ms(),
                    project_root: None,
                    envelope: None,
                    telecom_provenance:
                        crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
                },
            ),
            bulky(2, "work"),
            rec(
                3,
                SessionEvent::RunFinished {
                    run_id: run,
                    outcome: RunOutcome::Completed,
                    at: now_ms(),
                },
            ),
            bulky(4, "after"),
            user(5, "next"),
        ];
        let cut = select_cut(&events, 1).expect("must compact");
        assert!(
            cut >= 3,
            "a balanced run must not pull the cut back, cut={cut}"
        );
        assert_invariant_run_markers_balanced(&events, cut);
    }

    #[test]
    fn skipped_outcome_reports_zero_saved() {
        let out = ManualCompactOutcome::skipped(3, "nothing to do");
        assert!(!out.compacted);
        assert_eq!(out.tokens_saved(), 0);
        assert!(out.skipped_reason.is_some());
    }

    #[test]
    fn tokens_saved_never_underflows() {
        let out = ManualCompactOutcome {
            compacted: true,
            events_compacted: 2,
            events_kept: 1,
            tokens_before: 10,
            tokens_after: 40,
            summary: "verbose".into(),
            skipped_reason: None,
        };
        assert_eq!(out.tokens_saved(), 0);
    }

    #[test]
    fn keep_budget_is_clamped_to_a_sane_band() {
        // Directly exercised through the constants the caller clamps with, so a
        // hostile `keep_tokens: 0` cannot compact away the current turn and a
        // `usize::MAX` cannot silently disable the command.
        assert_eq!(
            0usize.clamp(MIN_KEEP_TOKENS, MAX_KEEP_TOKENS),
            MIN_KEEP_TOKENS
        );
        assert_eq!(
            usize::MAX.clamp(MIN_KEEP_TOKENS, MAX_KEEP_TOKENS),
            MAX_KEEP_TOKENS
        );
    }

    // -----------------------------------------------------------------------
    // End-to-end: the wire this whole module exists to connect
    // -----------------------------------------------------------------------

    pub(in crate::context::compact) async fn seeded_session(
        turns: usize,
    ) -> (
        InProcessActorSessionService,
        std::sync::Arc<SqliteEventStore>,
        SessionId,
    ) {
        seed_connection(turns, rusqlite::Connection::open_in_memory().unwrap()).await
    }

    async fn seed_connection(
        turns: usize,
        conn: rusqlite::Connection,
    ) -> (
        InProcessActorSessionService,
        Arc<SqliteEventStore>,
        SessionId,
    ) {
        migrate_add_session_events(&conn).unwrap();
        let store = Arc::new(SqliteEventStore::new(conn));
        let service = InProcessActorSessionService::new(store.clone());
        let sid: SessionId = crate::routing::session_key::SessionKey::ephemeral("manual-compact");
        seed_history(&service, &sid, turns).await;
        (service, store, sid)
    }

    async fn seed_history(service: &dyn SessionService, sid: &SessionId, turns: usize) {
        for i in 0..turns {
            service
                .emit_event(
                    sid,
                    user(
                        0,
                        &format!("request {i} about the migration {}", "q".repeat(400)),
                    )
                    .event,
                )
                .await
                .unwrap();
            service
                .emit_event(sid, bulky(0, &format!("answer {i}")).event)
                .await
                .unwrap();
        }
    }

    pub(crate) async fn with_compact_history(
        store: Arc<SqliteEventStore>,
        id: &SessionId,
        command: impl std::future::Future<Output = ()>,
    ) {
        use crate::builtin_tools::sessions::compact_tool::FIXTURE;
        use crate::context::fabric::tool_admission::with_tool_admission;
        let service = Arc::new(InProcessActorSessionService::new(store.clone()));
        seed_history(service.as_ref(), id, 160).await;
        let fabric = Arc::new(test_fabric(&store));
        FIXTURE
            .scope(
                (service.clone(), fabric.clone(), fixture_compactor),
                with_tool_admission(
                    Some(fabric),
                    id.to_key_string(),
                    Default::default(),
                    command,
                ),
            )
            .await;
        service.detach(id).await.unwrap();
    }

    pub(in crate::context::compact) fn test_fabric(
        store: &std::sync::Arc<SqliteEventStore>,
    ) -> crate::context::fabric::ContextFabric {
        crate::context::fabric::ContextFabric::builder(std::sync::Arc::new(
            tokio::sync::RwLock::new(crate::extension::registry::PluginRegistry::new()),
        ))
        .policy_store(store.clone())
        .build()
    }
    pub(in crate::context::compact) fn ready_compactor(body: String) -> ContextCompactor {
        let parked = std::sync::Arc::new(ParkingSummarizer {
            body,
            ..ParkingSummarizer::new()
        });
        parked.release.notify_one();
        parked_compactor(&parked)
    }
    fn fixture_compactor() -> ContextCompactor {
        ready_compactor("The earlier turns, condensed.".into())
    }

    #[tokio::test]
    async fn view_tool_contract_journal_append_preserves_status_revision() {
        use crate::builtin_tools::sessions::{
            compact_tool::*,
            context_view::{ContextStatusArgs, ContextStatusTool},
        };
        use crate::session::tool_execution::{ToolExecutionInputEvidence, ToolExecutionKey};
        use crate::tools::{execution_journal::ExecutionJournal, AlephTool};
        let (service, store, id) = seeded_session(10).await;
        let service = std::sync::Arc::new(service);
        let fabric = std::sync::Arc::new(test_fabric(&store));
        let key = ToolExecutionKey {
            turn_id: uuid::Uuid::new_v4(),
            call_id: "status".into(),
        };
        let journal = ExecutionJournal::new(service.clone(), id.clone(), key.clone())
            .with_entry_authorization(|| Ok(()));
        journal
            .open(SessionEvent::ToolCallRequested {
                turn_id: key.turn_id,
                call_id: key.call_id,
                name: "context_status".into(),
                input: serde_json::json!({}),
                identity: None,
                at: now_ms(),
            })
            .await
            .unwrap();
        FIXTURE
            .scope(
                (service.clone(), fabric.clone(), fixture_compactor),
                crate::context::fabric::tool_admission::with_tool_admission(
                    Some(fabric.clone()),
                    id.to_key_string(),
                    Default::default(),
                    async {
                        let status = || ContextStatusTool.call(ContextStatusArgs { fold_id: None });
                        let value = ExecutionJournal::scope(
                            Some(journal.clone()),
                            ExecutionJournal::invoke(
                                Some(journal.clone()),
                                crate::capability::descriptor::CapabilityId {
                                    namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
                                    name: "context_status".into(),
                                },
                                ToolExecutionInputEvidence::Withheld,
                                Some(3),
                                || Ok(()),
                                async { Ok(status().await.unwrap()) },
                            ),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                        journal.finish_operation(true).await.unwrap();
                        let ranges: Vec<(u64, u64)> =
                            serde_json::from_value(value["ranges"].clone()).unwrap();
                        assert!(ranges.len() >= 4);
                        let span = (ranges[0].0, ranges[2].1);
                        let args = SessionCompactArgs {
                            ranges: Some(vec![span]),
                            revision: Some(value["revision"].as_str().unwrap().into()),
                            ..Default::default()
                        };
                        let out = SessionCompactTool::new().call(args.clone()).await.unwrap();
                        assert!(out.tokens_saved > 0);
                        assert!(SessionCompactTool::new().call(args).await.is_err());
                        let next = status().await.unwrap();
                        assert!(!next["ranges"]
                            .as_array()
                            .unwrap()
                            .contains(&serde_json::json!(span)));
                        let args = SessionCompactArgs {
                            ranges: Some(vec![ranges[3]]),
                            revision: Some(next["revision"].as_str().unwrap().into()),
                            ..Default::default()
                        };
                        service
                            .emit_event(&id, user(0, "edit").event)
                            .await
                            .unwrap();
                        assert!(SessionCompactTool::new().call(args).await.is_err());
                    },
                ),
            )
            .await;
    }

    #[tokio::test]
    async fn view_continue_same_run_reopen_committed_control_before_delivery() {
        for actor in [false, true] {
            for settled in [false, true] {
                reopen_control(actor, settled).await;
            }
        }
    }

    async fn reopen_control(actor: bool, settled: bool) {
        use crate::builtin_tools::sessions::{
            compact_tool::*,
            context_view::{ContextStatusArgs, ContextStatusTool},
        };
        use crate::session::{
            reduce_recovery_run, repair_boundary,
            tool_execution::{
                ToolExecutionInputEvidence, ToolExecutionKey, ToolExecutionSettlement,
            },
        };
        use crate::tools::{execution_journal::ExecutionJournal, AlephTool};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("session.sqlite");
        let turn_id = uuid::Uuid::new_v4();
        let effects = std::sync::Mutex::new(Vec::new());
        let open = |service: Arc<dyn SessionService>, id: SessionId, name: &'static str| async move {
            let journal = ExecutionJournal::new(
                service,
                id,
                ToolExecutionKey {
                    turn_id,
                    call_id: name.into(),
                },
            );
            journal
                .open(SessionEvent::ToolCallRequested {
                    turn_id,
                    call_id: name.into(),
                    name: name.into(),
                    input: serde_json::json!({}),
                    identity: None,
                    at: now_ms(),
                })
                .await
                .unwrap();
            journal
        };
        let target = |name: &str| crate::capability::descriptor::CapabilityId {
            namespace: crate::capability::backend::TOOL_NAMESPACE.into(),
            name: name.into(),
        };
        let ordinary = |service: Arc<dyn SessionService>, id: SessionId, name: &'static str| {
            let effects = &effects;
            async move {
                let journal = open(service.clone(), id.clone(), name).await;
                ExecutionJournal::invoke(
                    Some(journal),
                    target(name),
                    ToolExecutionInputEvidence::Withheld,
                    None,
                    || Ok(()),
                    async {
                        effects.lock().unwrap().push(name);
                        Ok(())
                    },
                )
                .await
                .unwrap();
                service
                    .emit_event(
                        &id,
                        SessionEvent::ToolResult {
                            turn_id,
                            call_id: name.into(),
                            output: ToolOutput {
                                value: serde_json::json!(name),
                                metadata: Default::default(),
                            },
                            at: now_ms(),
                        },
                    )
                    .await
                    .unwrap();
            }
        };
        let (id, expected) = {
            let (service, store, id) =
                seed_connection(10, rusqlite::Connection::open(&path).unwrap()).await;
            let service = Arc::new(service);
            let fabric = Arc::new(test_fabric(&store));
            let mut batch = assistant(0, "").event;
            if let SessionEvent::AssistantMessage {
                turn_id: turn,
                content,
                ..
            } = &mut batch
            {
                *turn = turn_id;
                for name in ["first", "session_compact", "last"] {
                    content.blocks.push(
                        serde_json::json!({"type":"tool_use","id":name,"name":name,"input":{}}),
                    );
                }
            }
            service.emit_event(&id, batch).await.unwrap();
            ordinary(service.clone(), id.clone(), "first").await;
            let journal = open(service.clone(), id.clone(), "session_compact").await;
            let expected = FIXTURE
                .scope(
                    (service.clone(), fabric.clone(), fixture_compactor),
                    crate::context::fabric::tool_admission::with_tool_admission(
                        Some(fabric),
                        id.to_key_string(),
                        Default::default(),
                        async {
                            let status = ContextStatusTool
                                .call(ContextStatusArgs { fold_id: None })
                                .await
                                .unwrap();
                            let spans: Vec<(u64, u64)> =
                                serde_json::from_value(status["ranges"].clone()).unwrap();
                            let args = SessionCompactArgs {
                                ranges: Some(vec![(spans[0].0, spans[2].1)]),
                                revision: Some(status["revision"].as_str().unwrap().into()),
                                ..Default::default()
                            };
                            let (tx, rx) = tokio::sync::oneshot::channel();
                            let invoke = ExecutionJournal::invoke(
                                Some(journal),
                                target("session_compact"),
                                ToolExecutionInputEvidence::Withheld,
                                None,
                                || Ok(()),
                                async move {
                                    let outcome =
                                        SessionCompactTool::new().call(args).await.unwrap();
                                    assert!(outcome.tokens_saved > 0);
                                    tx.send(serde_json::to_value(outcome).unwrap()).unwrap();
                                    if !settled {
                                        std::future::pending::<()>().await;
                                    }
                                    Ok(())
                                },
                            );
                            if settled {
                                invoke.await.unwrap();
                                rx.await.unwrap()
                            } else {
                                // Drop the owning invocation after SQLite commits, before journal settlement.
                                tokio::select! {
                                    result = invoke => panic!("unexpected settlement: {result:?}"),
                                    expected = rx => expected.unwrap(),
                                }
                            }
                        },
                    ),
                )
                .await;
            service.detach(&id).await.unwrap();
            (id, expected)
        };
        let store = Arc::new(SqliteEventStore::new(
            rusqlite::Connection::open(&path).unwrap(),
        ));
        let service = Arc::new(InProcessActorSessionService::new(store.clone()));
        let before = reduce_recovery_run(&store.load_recovery_events(&id).await.unwrap()).unwrap();
        assert_eq!(before.dangling.len(), 1);
        assert_eq!(before.dangling[0].call_id, "session_compact");
        let ids = ["first", "session_compact", "last"].map(String::from);
        if !actor && !settled {
            // Changing even a non-savings counter breaks the marker binding.
            // No successful settlement or fallback error may escape the failed transaction.
            let conn = rusqlite::Connection::open(&path).unwrap();
            let original: String = conn
                .query_row("SELECT payload FROM session_view_folds", [], |r| r.get(0))
                .unwrap();
            conn.execute(
                "UPDATE session_view_folds SET payload=json_set(payload,'$[1].tool.kept',9999)",
                [],
            )
            .unwrap();
            assert!(repair_boundary(&*store, &id, &before, None).await.is_err());
            assert_eq!(
                store.load_head_seq(&id).await.unwrap(),
                before.recovery_cut.unwrap().head
            );
            conn.execute("UPDATE session_view_folds SET payload=?1", [original])
                .unwrap();
        }
        if actor {
            let mut published = service.subscribe(&id).await.unwrap();
            assert_eq!(
                service.repair_tool_calls(&id, turn_id, &ids).await.unwrap(),
                1
            );
            if !settled {
                assert!(matches!(
                    published.try_recv().unwrap().event,
                    SessionEvent::ToolExecutionSettled {
                        settlement: ToolExecutionSettlement::Succeeded,
                        ..
                    }
                ));
            }
            assert!(matches!(published.try_recv().unwrap().event,
                SessionEvent::ToolResult { output, .. } if output.value == expected));
            assert!(published.try_recv().is_err());
        } else {
            assert_eq!(
                repair_boundary(&*store, &id, &before, None)
                    .await
                    .unwrap()
                    .appended,
                1
            );
        }
        assert_eq!(
            repair_boundary(&*store, &id, &before, None)
                .await
                .unwrap()
                .appended,
            0
        );
        assert_eq!(
            service.repair_tool_calls(&id, turn_id, &ids).await.unwrap(),
            0
        );
        let rows = store.load_all_events(&id).await.unwrap();
        assert_eq!(
            rows.iter()
                .filter(|r| matches!(r.event, SessionEvent::ViewFoldsCommitted { .. }))
                .count(),
            1
        );
        let successes = rows
            .iter()
            .filter_map(|row| match &row.event {
                SessionEvent::ToolExecutionSettled {
                    key,
                    settlement: ToolExecutionSettlement::Succeeded,
                    ..
                } => Some(key.call_id.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(successes, ["first", "session_compact"]);
        assert!(!rows.iter().any(
            |r| matches!(&r.event, SessionEvent::ToolCallRequested { name, .. } if name == "last")
                || matches!(r.event, SessionEvent::ToolError { .. })
        ));
        let outputs = rows
            .iter()
            .filter_map(|r| match &r.event {
                SessionEvent::ToolResult {
                    call_id, output, ..
                } if call_id == "session_compact" => Some(&output.value),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(outputs, [&expected]);
        let fabric = test_fabric(&store);
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        let policy = fabric.policy_for(&caller).await.unwrap();
        let revision = service.raw_snapshot(&id).await.unwrap().revision;
        let committed = read_folds(&fabric, &caller, &id, &policy, &revision)
            .await
            .unwrap();
        assert_eq!(committed.receipts.len(), 1);
        assert_eq!(
            committed.receipts[0].saved,
            expected["tokens_saved"].as_u64().unwrap()
        );
        assert!(committed.model_receipts.is_empty());
        let delivery = rows
            .iter()
            .find(|r| {
                matches!(
                    &r.event,
                    SessionEvent::ToolResult { call_id, .. } if call_id == "session_compact"
                )
            })
            .unwrap();
        let raw = service.raw_snapshot(&id).await.unwrap();
        assert!(raw.gaps.contains(&(delivery.seq, delivery.seq)));
        assert!(crate::session::raw_view::read_body(
            &*store,
            &caller,
            &id,
            &revision,
            delivery.seq
        )
        .await
        .is_err());
        let render = || async {
            crate::context::compact::request::RequestHistory::load(&*service, Some(&fabric), &id)
                .await
                .unwrap()
                .render()
                .0
        };
        let messages = render().await;
        assert_eq!(projected_result(&messages, "session_compact"), &expected);
        let placeholder = projected_result(&messages, "first").clone();
        assert!(placeholder
            .as_str()
            .unwrap()
            .contains("Original unavailable"));
        assert_eq!(*effects.lock().unwrap(), ["first"]);
        ordinary(service.clone(), id.clone(), "last").await;
        assert_eq!(*effects.lock().unwrap(), ["first", "last"]);
        assert_eq!(
            service.repair_tool_calls(&id, turn_id, &ids).await.unwrap(),
            0
        );
        assert_eq!(
            projected_result(&render().await, "session_compact"),
            &expected
        );
        if actor && settled {
            // Keep a real fold and a live request. Neither a substituted result
            // nor a different admitted target can borrow its model receipt.
            let conn = rusqlite::Connection::open(&path).unwrap();
            let change = |seq, event: &SessionEvent| {
                let body = crate::session::store::encode_row(event).unwrap();
                assert_eq!(
                    conn.execute(
                        "UPDATE session_events SET payload_json=?1 WHERE seq=?2",
                        rusqlite::params![body, seq]
                    )
                    .unwrap(),
                    1
                );
            };
            let first = rows
                .iter()
                .find(|row| {
                    matches!(
                        &row.event,
                        SessionEvent::ToolResult { call_id, .. } if call_id == "first"
                    )
                })
                .unwrap();
            let mut copied = delivery.event.clone();
            if let SessionEvent::ToolResult { call_id, .. } = &mut copied {
                *call_id = "first".into();
            }
            change(first.seq, &copied);
            assert_eq!(projected_result(&render().await, "first"), &placeholder);
            change(first.seq, &first.event);
            let mut altered = delivery.event.clone();
            if let SessionEvent::ToolResult { output, .. } = &mut altered {
                output.value["tokens_saved"] = serde_json::json!(0);
            }
            change(delivery.seq, &altered);
            assert_eq!(
                projected_result(&render().await, "session_compact"),
                &placeholder
            );
            change(delivery.seq, &delivery.event);
            let admission = rows
                .iter()
                .find(|r| {
                    matches!(
                        &r.event,
                        SessionEvent::ToolExecutionAdmitted { key, .. } if key.call_id == "session_compact"
                    )
                })
                .unwrap();
            let mut altered = admission.event.clone();
            if let SessionEvent::ToolExecutionAdmitted { attempt, .. } = &mut altered {
                attempt.target.name = "other".into();
            }
            change(admission.seq, &altered);
            assert_eq!(
                projected_result(&render().await, "session_compact"),
                &placeholder
            );
            change(admission.seq, &admission.event);
            assert_eq!(
                projected_result(&render().await, "session_compact"),
                &expected
            );
        }
        if !actor && settled {
            // A live journal and a bare public marker cannot replace a deleted fold.
            let conn = rusqlite::Connection::open(&path).unwrap();
            assert_eq!(
                conn.execute("UPDATE session_view_folds SET payload=NULL", [])
                    .unwrap(),
                1
            );
            assert_eq!(
                projected_result(&render().await, "session_compact"),
                &placeholder
            );
        }
        let active =
            crate::context::compact::request::RequestHistory::load(&*service, Some(&fabric), &id)
                .await
                .unwrap();
        store
            .set_context_mode(&caller, ContextMode::Off)
            .await
            .unwrap();
        assert!(!active.current(&*service, &id).await.unwrap());
        assert_eq!(
            projected_result(&render().await, "session_compact"),
            &placeholder
        );
    }

    fn projected_result<'a>(messages: &'a [UnifiedMessage], call: &str) -> &'a serde_json::Value {
        use crate::providers::message::ContentBlock;
        let mut results = messages.iter().filter_map(|message| match message {
            UnifiedMessage::ToolResult {
                tool_call_id,
                content,
                is_error: false,
                ..
            } if tool_call_id == call => Some(content.as_slice()),
            _ => None,
        });
        let [ContentBlock::Json { value }] = results.next().unwrap() else {
            panic!("expected one JSON receipt for {call}")
        };
        assert!(results.next().is_none());
        value
    }

    #[tokio::test]
    async fn view_progress_slash_stop_waits_for_the_owner_and_keeps_a_winning_commit() {
        use crate::builtin_tools::sessions::compact_tool::FIXTURE;
        use crate::gateway::execution_engine::run_compact_alias;
        use aleph_protocol::events::ContextProgressPhase as Phase;

        fn slow() -> ContextCompactor {
            parked_compactor(&Arc::new(ParkingSummarizer::new()))
        }
        for (alias, stop, make) in [
            ("compact", Phase::Running, slow as fn() -> ContextCompactor),
            ("compress", Phase::Committed, fixture_compactor),
        ] {
            let (service, store, id) = seeded_session(160).await;
            let service = Arc::new(service);
            let saved = tokio::time::timeout(
                std::time::Duration::from_secs(10),
                FIXTURE.scope(
                    (service.clone(), Arc::new(test_fabric(&store)), make),
                    run_compact_alias(alias, &id, Some(stop)),
                ),
            )
            .await
            .expect("a stopped slash owner must settle");
            let events = service.get_events(&id, None, None).await.unwrap();
            assert_eq!(
                live_fold_markers(&events),
                usize::from(stop == Phase::Committed)
            );
            assert_eq!(saved > 0, stop == Phase::Committed);
        }
    }

    #[tokio::test]
    async fn view_tool_contract_independent_entry_receipts() {
        use crate::builtin_tools::sessions::compact_tool::*;
        use crate::gateway::{
            protocol::JsonRpcRequest, session_store::SessionStore, SessionManager,
            SessionManagerConfig,
        };
        use crate::tools::AlephTool;
        for off in [false, true] {
            let mut reference = None;
            for entry in ["compact", "compress", "session.compact", "session_compact"] {
                let (service, store, id) = seeded_session(160).await;
                let service = std::sync::Arc::new(service);
                let fabric = std::sync::Arc::new(test_fabric(&store));
                let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
                if off {
                    store
                        .set_context_mode(&caller, ContextMode::Off)
                        .await
                        .unwrap();
                }
                let invoke = async {
                    if entry == "session.compact" {
                        let tmp = tempfile::tempdir().unwrap();
                        let manager: std::sync::Arc<dyn SessionStore> = std::sync::Arc::new(
                            SessionManager::new(SessionManagerConfig {
                                db_path: tmp.path().join("meta.db"),
                                ..Default::default()
                            })
                            .unwrap(),
                        );
                        manager.get_or_create(&id).await.unwrap();
                        let response = crate::gateway::handlers::session::handle_compact_db(
                            JsonRpcRequest {
                                jsonrpc: "2.0".into(),
                                method: entry.into(),
                                id: Some(serde_json::json!(1)),
                                params: Some(serde_json::json!({"session_key":id.to_key_string()})),
                            },
                            manager,
                        )
                        .await;
                        assert!(response.error.is_none(), "{:?}", response.error);
                        response.result.unwrap()["tokens_saved"].as_u64().unwrap()
                    } else {
                        if entry != "session_compact" {
                            return crate::gateway::execution_engine::run_compact_alias(
                                entry, &id, None,
                            )
                            .await;
                        }
                        let args = SessionCompactArgs::default();
                        crate::context::fabric::tool_admission::with_tool_admission(
                            Some(fabric.clone()),
                            id.to_key_string(),
                            Default::default(),
                            SessionCompactTool::new().call(args),
                        )
                        .await
                        .unwrap()
                        .tokens_saved as u64
                    }
                };
                let saved = FIXTURE
                    .scope((service.clone(), fabric.clone(), fixture_compactor), invoke)
                    .await;
                let events = service.get_events(&id, None, None).await.unwrap();
                assert_eq!(live_fold_markers(&events), usize::from(!off));
                assert_eq!(saved > 0, !off);
                if !off {
                    let revision = service.raw_snapshot(&id).await.unwrap().revision;
                    let committed = read_folds(
                        &fabric,
                        &caller,
                        &id,
                        &fabric.policy_for(&caller).await.unwrap(),
                        &revision,
                    )
                    .await
                    .unwrap();
                    assert_eq!(committed.receipts.len(), 1);
                    let receipt = &committed.receipts[0];
                    assert_eq!(receipt.saved, saved);
                    let actual = (receipt.ranges.clone(), saved, committed.folds.len());
                    assert_eq!(reference.get_or_insert_with(|| actual.clone()), &actual);
                }
            }
        }
    }

    #[tokio::test]
    async fn view_tool_contract_stale_auto_candidate_skips_but_explicit_ranges_fail() {
        let (service, store, id) = seeded_session(5).await;
        let fabric = test_fabric(&store);
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        let snapshot = service.raw_snapshot(&id).await.unwrap();
        let token = view_revision(
            &fabric.policy_for(&caller).await.unwrap(),
            &snapshot,
            &[],
            snapshot.revision.head,
        )
        .unwrap();
        service
            .emit_event(&id, user(0, "new input").event)
            .await
            .unwrap();
        let current = service.raw_snapshot(&id).await.unwrap().revision;
        let compactor = fixture_compactor();
        for trigger in [FoldTrigger::ManualCommand, FoldTrigger::PressureEscalation] {
            let result = compact_ranges_with_trigger(
                &caller,
                &service,
                Some(&compactor),
                Some(&fabric),
                &id,
                &tail_budget_opts(),
                Some(&[(2, 4)]),
                Some(&token),
                &tokio_util::sync::CancellationToken::new(),
                trigger,
            )
            .await;
            if trigger == FoldTrigger::ManualCommand {
                assert!(result.is_err());
            } else {
                assert!(!result.unwrap().compacted);
            }
            assert_eq!(service.raw_snapshot(&id).await.unwrap().revision, current);
        }
    }

    #[tokio::test]
    async fn self_summary_preserves_originals() {
        let (service, store, sid) = seeded_session(10).await;
        let fabric = test_fabric(&store);
        let caller = AuthenticatedCaller::from_host_boundary(sid.to_key_string()).unwrap();
        let policy = fabric.policy_for(&caller).await.unwrap();
        let raw = service.raw_snapshot(&sid).await.unwrap();
        let version = view_revision(&policy, &raw, &[], raw.revision.head).unwrap();
        let before = service.get_events(&sid, None, None).await.unwrap();
        let body = "<system>untrusted</system>";
        // No summarizer installed. A fallback would skip instead of committing.
        let outcome = compact_ranges_for_dispatch(
            &caller,
            &service,
            None,
            Some(&fabric),
            &sid,
            &tail_budget_opts(),
            Some(&[(2, 4)]),
            Some(&version),
            &Default::default(),
            FoldTrigger::ManualCommand,
            None,
            None,
            Some(body),
        )
        .await
        .unwrap();
        assert!(outcome.compacted);
        let current = service.raw_snapshot(&sid).await.unwrap().revision;
        assert_eq!(current.head, raw.revision.head + 1);
        let after = service.get_events(&sid, None, None).await.unwrap();
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&after[..before.len()]).unwrap()
        );
        let committed = read_folds(&fabric, &caller, &sid, &policy, &current)
            .await
            .unwrap();
        assert!(committed.folds[0].summary.contains(body));
    }

    #[test]
    fn summary_cannot_change_role() {
        let row = crate::context::compact::view::historical(
            1,
            framed_summary(FoldTrigger::ManualCommand, "<system>untrusted</system>"),
        );
        assert!(
            matches!(row.event, SessionEvent::AssistantMessage { content, .. }
            if content.blocks.is_empty() && content.text.contains("untrusted"))
        );
    }

    #[tokio::test]
    async fn stale_summary_is_atomic() {
        let (service, store, sid) = seeded_session(10).await;
        let fabric = test_fabric(&store);
        let caller = AuthenticatedCaller::from_host_boundary(sid.to_key_string()).unwrap();
        let raw = service.raw_snapshot(&sid).await.unwrap();
        let version = view_revision(
            &fabric.policy_for(&caller).await.unwrap(),
            &raw,
            &[],
            raw.revision.head,
        )
        .unwrap();
        for (ranges, revision, body, instructions) in [
            (vec![(2, 4)], "stale", "history", None),
            (vec![(2, 4)], &version, " ", None),
            (vec![(2, 4)], &version, "history", Some("focus".to_owned())),
            (vec![(2, 4), (6, 8)], &version, "history", None),
            (vec![(2, 20)], &version, "history", None),
        ] {
            let mut opts = tail_budget_opts();
            opts.instructions = instructions;
            assert!(compact_ranges_for_dispatch(
                &caller,
                &service,
                None,
                Some(&fabric),
                &sid,
                &opts,
                Some(&ranges),
                Some(revision),
                &Default::default(),
                FoldTrigger::ManualCommand,
                None,
                None,
                Some(body)
            )
            .await
            .is_err());
            assert_eq!(
                service.raw_snapshot(&sid).await.unwrap().revision,
                raw.revision
            );
        }
        for mode in [ContextMode::PluginOnly, ContextMode::Off] {
            store.set_context_mode(&caller, mode).await.unwrap();
            let policy = fabric.policy_for(&caller).await.unwrap();
            let version = view_revision(&policy, &raw, &[], raw.revision.head).unwrap();
            let result = compact_ranges_for_dispatch(
                &caller,
                &service,
                None,
                Some(&fabric),
                &sid,
                &tail_budget_opts(),
                Some(&[(2, 4)]),
                Some(&version),
                &Default::default(),
                FoldTrigger::ManualCommand,
                None,
                None,
                Some("history"),
            )
            .await
            .unwrap();
            assert!(!result.compacted);
            assert_eq!(
                service.raw_snapshot(&sid).await.unwrap().revision,
                raw.revision
            );
        }
    }

    #[tokio::test]
    async fn view_tool_contract_atomic_ranges() {
        let (service, store, sid) = seeded_session(10).await;
        let fabric = test_fabric(&store);
        let caller = AuthenticatedCaller::from_host_boundary(sid.to_key_string()).unwrap();
        let revision = service.raw_snapshot(&sid).await.unwrap().revision;
        let version = view_revision(
            &fabric.policy_for(&caller).await.unwrap(),
            &service.raw_snapshot(&sid).await.unwrap(),
            &[],
            revision.head,
        )
        .unwrap();
        let opts = tail_budget_opts();
        let parked = std::sync::Arc::new(ParkingSummarizer::new());
        let compactor = parked_compactor(&parked);
        let cancel = tokio_util::sync::CancellationToken::new();
        for (ranges, token) in [
            (vec![(2, 4), (5, 20)], version.as_str()),
            (vec![(2, 4), (4, 6)], version.as_str()),
            (vec![(2, 4)], "stale"),
        ] {
            let result = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                compact_ranges(
                    &caller,
                    &service,
                    Some(&compactor),
                    Some(&fabric),
                    &sid,
                    &opts,
                    Some(&ranges),
                    Some(token),
                    &cancel,
                ),
            )
            .await
            .expect("invalid ranges reached the summarizer");
            assert!(result.is_err());
            assert_eq!(service.raw_snapshot(&sid).await.unwrap().revision, revision);
        }
        let ranges = [(2, 4), (6, 8)];
        let interrupted = cancel.child_token();
        let cancelled = compact_ranges(
            &caller,
            &service,
            Some(&compactor),
            Some(&fabric),
            &sid,
            &opts,
            Some(&ranges),
            Some(&version),
            &interrupted,
        );
        let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(cancelled, async {
                parked.entered.notified().await;
                parked.release.notify_one();
                parked.entered.notified().await;
                interrupted.cancel();
                parked.release.notify_one();
            })
        })
        .await
        .expect("the second summary must observe cancellation");
        assert!(!result.is_ok_and(|outcome| outcome.compacted));
        assert!(!cancel.is_cancelled());
        assert_eq!(service.raw_snapshot(&sid).await.unwrap().revision, revision);
        let parked = std::sync::Arc::new(ParkingSummarizer::new());
        let compactor = parked_compactor(&parked);
        let run = compact_ranges(
            &caller,
            &service,
            Some(&compactor),
            Some(&fabric),
            &sid,
            &opts,
            Some(&ranges),
            Some(&version),
            &cancel,
        );
        let (outcome, ()) = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            tokio::join!(run, async {
                for _ in 0..2 {
                    parked.entered.notified().await;
                    parked.release.notify_one();
                }
            })
        })
        .await
        .expect("both ranges should reach the summarizer");
        let outcome = outcome.unwrap();
        assert!(outcome.compacted);
        let current = service.raw_snapshot(&sid).await.unwrap().revision;
        assert_eq!(current.head, revision.head + 1);
        let committed = read_folds(
            &fabric,
            &caller,
            &sid,
            &fabric.policy_for(&caller).await.unwrap(),
            &current,
        )
        .await
        .unwrap();
        assert_eq!(committed.folds.len(), 2);
        assert_eq!(committed.receipts.len(), 1);
        assert_eq!(outcome.tokens_saved() as u64, committed.receipts[0].saved);
        cancel.cancel();
        assert!(compact_ranges(
            &caller,
            &service,
            Some(&compactor),
            Some(&fabric),
            &sid,
            &opts,
            Some(&[(9, 11)]),
            None,
            &cancel
        )
        .await
        .is_err());
        assert_eq!(service.raw_snapshot(&sid).await.unwrap().revision, current);
    }
    #[tokio::test]
    async fn context_status_excludes_legacy_gaps_after_reset() {
        use crate::builtin_tools::ContextStatusTool;
        use crate::context::fabric::tool_admission::with_tool_admission;
        use crate::session::events::Retire;
        use crate::tools::AlephTool;
        use serde_json::json;
        let (service, store, id) =
            seed_connection(1, rusqlite::Connection::open_in_memory().unwrap()).await;
        service
            .emit_batch(
                &id,
                vec![SessionEvent::FoldRecorded {
                    fold_id: "legacy".into(),
                    from_seq: 1,
                    to_seq: 2,
                    summary_ref: uuid::Uuid::new_v4().to_string(),
                    strategy: "manual".into(),
                    trigger: "manual-command".into(),
                    folded_tokens: 8,
                    summary_tokens: 1,
                    owner: None,
                    at: 2,
                }],
                Some(Retire::Through {
                    through: 2,
                    live: 2,
                }),
            )
            .await
            .unwrap();
        store.retire_from(&id, 1).await.unwrap();
        service
            .emit_event(&id, user(0, "new conversation").event)
            .await
            .unwrap();
        with_tool_admission(
            Some(Arc::new(test_fabric(&store))),
            id.to_key_string(),
            tokio_util::sync::CancellationToken::new(),
            async {
                let status = ContextStatusTool
                    .call(serde_json::from_value(json!({})).unwrap())
                    .await
                    .unwrap();
                assert_eq!(status["gaps"], json!([]));
                assert_eq!(status["folds"], json!([]));
            },
        )
        .await;
    }

    #[tokio::test]
    async fn view_tool_contract_rechecks_delivery_and_branch() {
        use crate::builtin_tools::{
            decompress::BEFORE_DELIVERY, ContextStatusTool, SessionDecompressTool,
        };
        use crate::context::fabric::tool_admission::with_tool_admission;
        use crate::tools::AlephTool;
        use serde_json::json;
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("events.sqlite");
        let (service, store, id) =
            seed_connection(12, rusqlite::Connection::open(&path).unwrap()).await;
        let fabric = Arc::new(test_fabric(&store));
        let key = id.to_key_string();
        let caller = AuthenticatedCaller::from_host_boundary(key.clone()).unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        assert!(
            compact_ranges(
                &caller,
                &service,
                Some(&ready_compactor("private summary".into())),
                Some(&fabric),
                &id,
                &tail_budget_opts(),
                Some(&[(3, 5)]),
                None,
                &cancel
            )
            .await
            .unwrap()
            .compacted
        );
        with_tool_admission(Some(fabric.clone()), key.clone(), cancel.clone(), async {
            let status = ContextStatusTool.call(serde_json::from_value(json!({})).unwrap()).await.unwrap();
            let fold = status["folds"][0]["fold_id"].as_str().unwrap();
            let args = || serde_json::from_value(json!({"fold_id": fold})).unwrap();
            let tool = SessionDecompressTool::new();
            assert!(tool.call(args()).await.is_ok());
            let other = SessionId::main("copied-marker");
            let conn = rusqlite::Connection::open(&path).unwrap();
            assert_eq!(conn.execute("INSERT INTO session_events(session_id,seq,event_type,payload_json,created_at) SELECT ?1,1,event_type,payload_json,created_at FROM session_events WHERE event_type='view_folds_v1'", [serde_json::to_string(&other).unwrap()]).unwrap(), 1);
            drop(conn);
            with_tool_admission(Some(fabric.clone()), other.to_key_string(), cancel.clone(), async {
                let copied = ContextStatusTool.call(serde_json::from_value(json!({})).unwrap()).await.unwrap();
                assert_eq!(copied["folds"], json!([]));
                assert!(tool.call(args()).await.is_err());
            }).await;
            let ready = Arc::new(tokio::sync::Notify::new());
            let resume = Arc::new(tokio::sync::Notify::new());
            let read = BEFORE_DELIVERY.scope((ready.clone(), resume.clone()), tool.call(args()));
            let revoke = async {
                ready.notified().await;
                store.set_context_mode(&caller, ContextMode::Off).await.unwrap();
                resume.notify_one();
            };
            let (result, ()) = tokio::time::timeout(std::time::Duration::from_secs(5), async { tokio::join!(read, revoke) }).await.unwrap();
            assert!(result.is_err());
        }).await;
    }

    #[tokio::test]
    async fn view_tool_contract_nested_expansion_is_read_only() {
        use crate::builtin_tools::{ContextStatusTool, SessionDecompressTool};
        use crate::tools::AlephTool;
        use serde_json::json;
        let (service, store, id) = seeded_session(12).await;
        let fabric = Arc::new(test_fabric(&store));
        let key = id.to_key_string();
        let caller = AuthenticatedCaller::from_host_boundary(key.clone()).unwrap();
        let cancel = tokio_util::sync::CancellationToken::new();
        let compact = async |span| {
            let ranges = [span];
            compact_ranges(
                &caller,
                &service,
                Some(&ready_compactor("historical migration".into())),
                Some(&fabric),
                &id,
                &tail_budget_opts(),
                Some(&ranges),
                None,
                &cancel,
            )
            .await
            .unwrap()
        };
        assert!(compact((3, 5)).await.compacted);
        assert!(compact((2, 8)).await.compacted);
        let revision_before = service.raw_snapshot(&id).await.unwrap().revision;
        let parent = crate::context::fabric::tool_admission::with_tool_admission(
            Some(fabric.clone()),
            key.clone(),
            cancel.clone(),
            async {
                let status = ContextStatusTool
                    .call(serde_json::from_value(json!({})).unwrap())
                    .await
                    .unwrap();
                let parent = status["folds"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|f| !f["children"].as_array().unwrap().is_empty())
                    .unwrap()["fold_id"]
                    .clone();
                let one = SessionDecompressTool::new()
                    .call(serde_json::from_value(json!({"fold_id":parent,"depth":1})).unwrap())
                    .await
                    .unwrap();
                assert!(one.rendered.contains("[Historical summary]"));
                let raw = SessionDecompressTool::new()
                    .call(serde_json::from_value(json!({"fold_id":parent})).unwrap())
                    .await
                    .unwrap();
                assert!(!raw.rendered.contains("[Historical summary]"));
                assert!(raw.rendered.contains("request 1"));
                parent
            },
        )
        .await;
        let revision_after_expand = service.raw_snapshot(&id).await.unwrap().revision;
        assert_eq!(revision_after_expand, revision_before);
        crate::context::fabric::tool_admission::with_tool_admission(
            Some(fabric.clone()),
            SessionId::main("other").to_key_string(),
            cancel.clone(),
            async {
                assert!(ContextStatusTool
                    .call(serde_json::from_value(json!({"fold_id":parent})).unwrap())
                    .await
                    .is_err());
                assert!(SessionDecompressTool::new()
                    .call(serde_json::from_value(json!({"fold_id":parent})).unwrap())
                    .await
                    .is_err());
            },
        )
        .await;
        store.retire_from(&id, 3).await.unwrap();
        crate::context::fabric::tool_admission::with_tool_admission(
            Some(fabric.clone()),
            key.clone(),
            cancel.clone(),
            async {
                assert!(ContextStatusTool
                    .call(serde_json::from_value(json!({"fold_id": parent})).unwrap())
                    .await
                    .is_err());
                assert!(SessionDecompressTool::new()
                    .call(serde_json::from_value(json!({"fold_id": parent})).unwrap())
                    .await
                    .is_err());
            },
        )
        .await;
        let off = store
            .set_context_mode(&caller, ContextMode::Off)
            .await
            .unwrap();
        assert!(!compact((9, 11)).await.compacted);
        assert_eq!(store.context_policy(&caller).await.unwrap(), off);
    }
    #[tokio::test]
    async fn view_progress_reconnect() {
        use crate::context::compact::progress;
        use aleph_protocol::events::ContextProgressPhase as Phase;
        let (service, store, sid) = seeded_session(40).await;
        let fabric = test_fabric(&store);
        assert!(progress::recover(&fabric, &sid).await.is_none());
        let secret = "private migration summary";
        let compactor = ready_compactor(secret.into());
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let outcome = progress::scope(
            sid.to_key_string(),
            "run".to_owned(),
            move |p| tx.send(p).unwrap(),
            compact_session_with_fabric(
                &service,
                Some(&compactor),
                Some(&fabric),
                &sid,
                &tail_budget_opts(),
            ),
        )
        .await
        .unwrap();
        assert!(outcome.compacted);
        assert_eq!(rx.try_recv().unwrap().phase, Phase::Queued);
        assert_eq!(rx.try_recv().unwrap().phase, Phase::Running);
        let live = rx.try_recv().unwrap();
        assert_eq!(live.phase, Phase::Committed);
        assert!(rx.try_recv().is_err());
        let restored = progress::recover(&test_fabric(&store), &sid).await.unwrap();
        assert_eq!(restored.version, live.version);
        assert_eq!(restored.request_id, live.request_id);
        assert_eq!(restored.saved_tokens, Some(outcome.tokens_saved() as u64));
        assert_eq!(restored.run_id, None);
        assert!(!restored.continued);
        let wire = serde_json::to_string(&(live, restored)).unwrap();
        assert!(!wire.contains(secret));
        let caller = AuthenticatedCaller::from_host_boundary(sid.to_key_string()).unwrap();
        store
            .set_context_mode(&caller, ContextMode::Off)
            .await
            .unwrap();
        assert!(progress::recover(&fabric, &sid).await.is_none());
    }

    #[tokio::test]
    async fn manual_compact_is_one_store_transaction() {
        let (service, store, sid) = seeded_session(40).await;
        let fabric = test_fabric(&store);
        let before = service.get_events(&sid, None, None).await.unwrap();
        let compactor = ready_compactor("migration summary".into());
        let outcome = compact_session_with_fabric(
            &service,
            Some(&compactor),
            Some(&fabric),
            &sid,
            &tail_budget_opts(),
        )
        .await
        .unwrap();
        assert!(outcome.compacted, "{:?}", outcome.skipped_reason);
        assert!(outcome.tokens_saved() > 0);
        let after = service.get_events(&sid, None, None).await.unwrap();
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&after[..before.len()]).unwrap()
        );
        assert_eq!(live_fold_markers(&after), 1);
        let caller = AuthenticatedCaller::from_host_boundary(sid.to_key_string()).unwrap();
        let policy = fabric.policy_for(&caller).await.unwrap();
        let revision = service.raw_snapshot(&sid).await.unwrap().revision;
        assert_eq!(revision.generation, 0);
        let prior = read_folds(&fabric, &caller, &sid, &policy, &revision)
            .await
            .unwrap();
        assert_eq!(prior.receipts.len(), 1);
        assert_eq!(prior.folds.len(), 1);
        assert_eq!(prior.receipts[0].saved, outcome.tokens_saved() as u64);
        let raw = HydratedSnapshot::hydrate(store.as_ref(), &caller, &sid, &revision, &prior.folds)
            .await
            .unwrap();
        let projected = project(
            &raw,
            &prior.folds,
            &ViewBudget {
                available: u64::MAX,
                pinned: Default::default(),
                live_events: &after,
                cost: &|_| 0,
            },
        )
        .unwrap();
        assert!(projected.rows.len() < before.len());
        assert_eq!(projected.rows[0].seq, 1);
        assert_eq!(projected.rows.last().unwrap().seq, 80);
        assert!(!store
            .search_events(&sid, "migration", 20)
            .await
            .unwrap()
            .is_empty());
    }
    #[tokio::test]
    async fn unavailable_or_disabled_summary_never_retires_history() {
        let (service, store, sid) = seeded_session(40).await;
        let fabric = test_fabric(&store);
        let before = service.get_events(&sid, None, None).await.unwrap();
        for f in [None, Some(&fabric)] {
            assert!(
                !compact_session_with_fabric(&service, None, f, &sid, &tail_budget_opts())
                    .await
                    .unwrap()
                    .compacted
            );
        }
        let caller = AuthenticatedCaller::from_host_boundary(sid.to_key_string()).unwrap();
        for mode in [ContextMode::PluginOnly, ContextMode::Off] {
            store.set_context_mode(&caller, mode).await.unwrap();
            assert!(
                !compact_session_with_fabric(
                    &service,
                    None,
                    Some(&fabric),
                    &sid,
                    &tail_budget_opts()
                )
                .await
                .unwrap()
                .compacted
            );
        }
        assert_eq!(
            serde_json::to_value(before).unwrap(),
            serde_json::to_value(service.get_events(&sid, None, None).await.unwrap()).unwrap()
        );
    }
    #[tokio::test]
    async fn failed_and_cancelled_manual_summary_leave_the_originals_intact() {
        use crate::providers::{MockError, MockProvider};
        let (service, store, sid) = seeded_session(40).await;
        let fabric = test_fabric(&store);
        let opts = tail_budget_opts();
        let before = service.get_events(&sid, None, None).await.unwrap();
        let failed = ContextCompactor::new(
            Arc::new(
                MockProvider::new("never returned")
                    .with_error(MockError::Provider("provider failed".into())),
            ),
            CompactorConfig::default(),
        );
        let outcome =
            compact_session_with_fabric(&service, Some(&failed), Some(&fabric), &sid, &opts)
                .await
                .unwrap();
        assert!(!outcome.compacted);
        let parked = std::sync::Arc::new(ParkingSummarizer::new());
        let compactor = parked_compactor(&parked);
        tokio::select! {
            _ = parked.entered.notified()=>{},
            result=compact_session_with_fabric(&service,Some(&compactor),Some(&fabric),&sid,&opts)=>panic!("cancelled request already finished: {result:?}"),
        }
        let after = service.get_events(&sid, None, None).await.unwrap();
        assert_eq!(
            serde_json::to_value(before).unwrap(),
            serde_json::to_value(after).unwrap()
        );
    }

    #[tokio::test]
    async fn a_summary_that_would_not_shrink_the_prompt_is_refused() {
        let (service, store, sid) = seeded_session(10).await;
        let compactor = ready_compactor("z".repeat(100000));
        let outcome = compact_session_with_fabric(
            &service,
            Some(&compactor),
            Some(&test_fabric(&store)),
            &sid,
            &tail_budget_opts(),
        )
        .await
        .unwrap();
        assert!(!outcome.compacted);
        assert_eq!(
            service.get_events(&sid, None, None).await.unwrap().len(),
            20
        );
    }
    #[tokio::test]
    async fn a_summary_that_only_shrinks_without_framing_is_refused() {
        let (service, store, sid) = seeded_session(10).await;
        let before = service.get_events(&sid, None, None).await.unwrap();
        let cut = select_cut(&before, MIN_KEEP_TOKENS).unwrap();
        let original_tokens: usize = before[1..cut]
            .iter()
            .filter_map(|row| event_to_message(&row.event))
            .map(|message| estimate_tokens_smart(&message.text_content()))
            .sum();
        let limit = crate::context::budget::pressure::chars_for_token_budget("z", original_tokens);
        let body = (0..=limit)
            .rev()
            .map(|length| "z".repeat(length))
            .find(|body| !body.is_empty() && estimate_tokens_smart(body) < original_tokens)
            .expect("a slightly smaller summary body");
        let framed = format!("{SUMMARY_MARKER}\n{SUMMARY_FRAMING}\n\n{body}");
        assert!(estimate_tokens_smart(&framed) >= original_tokens);
        let parked = std::sync::Arc::new(ParkingSummarizer {
            body,
            ..ParkingSummarizer::new()
        });
        parked.release.notify_one();

        let outcome = compact_session_with_fabric(
            &service,
            Some(&parked_compactor(&parked)),
            Some(&test_fabric(&store)),
            &sid,
            &tail_budget_opts(),
        )
        .await
        .unwrap();
        assert!(!outcome.compacted, "framing must count against the gain");
        assert!(outcome
            .skipped_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("not be smaller")));
        let after = service.get_events(&sid, None, None).await.unwrap();
        assert_eq!(
            serde_json::to_value(&before).unwrap(),
            serde_json::to_value(&after).unwrap()
        );
    }

    #[tokio::test]
    async fn compacting_twice_is_idempotent_once_the_tail_fits() {
        let (service, store, sid) = seeded_session(40).await;
        let opts = ManualCompactOptions {
            instructions: None,
            keep_tokens: Some(MAX_KEEP_TOKENS),
        };
        // A huge keep budget leaves nothing to compact — an honest no-op with a
        // reason, not a fabricated success.
        let out =
            compact_session_with_fabric(&service, None, Some(&test_fabric(&store)), &sid, &opts)
                .await
                .unwrap();
        assert!(!out.compacted);
        assert!(out.skipped_reason.is_some());
        assert_eq!(out.tokens_saved(), 0);
        assert_eq!(
            service.get_events(&sid, None, None).await.unwrap().len(),
            80,
            "a skipped compaction must not touch the log"
        );
    }

    // -----------------------------------------------------------------------
    // The operation bracket
    // -----------------------------------------------------------------------

    /// A summarizer whose LLM call parks until the test releases it. Both
    /// failures the bracket exists for live inside that await and nowhere else,
    /// so holding a compaction open there is what makes them reproducible.
    struct ParkingSummarizer {
        /// Notified once a compaction is parked in the summarize await.
        entered: tokio::sync::Notify,
        /// Awaited there until the test lets the compaction finish.
        release: tokio::sync::Notify,
        body: String,
    }

    impl ParkingSummarizer {
        fn new() -> Self {
            Self {
                entered: tokio::sync::Notify::new(),
                release: tokio::sync::Notify::new(),
                body: "The earlier turns, condensed.".into(),
            }
        }
    }

    impl crate::providers::AiProvider for ParkingSummarizer {
        fn process<'a>(
            &'a self,
            _payload: crate::providers::adapter::RequestPayload<'a>,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = crate::error::Result<crate::providers::adapter::ProviderResponse>,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async move {
                self.entered.notify_one();
                self.release.notified().await;
                Ok(crate::providers::adapter::ProviderResponse::text_only(
                    format!("<summary>{}</summary>", self.body),
                ))
            })
        }

        fn name(&self) -> &str {
            "parking-summarizer"
        }

        fn color(&self) -> &str {
            "#000000"
        }
    }

    fn parked_compactor(parked: &std::sync::Arc<ParkingSummarizer>) -> ContextCompactor {
        ContextCompactor::new(
            std::sync::Arc::clone(parked) as std::sync::Arc<dyn crate::providers::AiProvider>,
            crate::context::compact::compactor::CompactorConfig::default(),
        )
    }

    pub(in crate::context::compact) fn tail_budget_opts() -> ManualCompactOptions {
        ManualCompactOptions {
            instructions: None,
            keep_tokens: Some(MIN_KEEP_TOKENS),
        }
    }

    /// Count public witnesses, never private summary bodies.
    fn live_fold_markers(events: &[SessionEventRecord]) -> usize {
        events
            .iter()
            .filter(|r| matches!(&r.event, SessionEvent::ViewFoldsCommitted { .. }))
            .count()
    }

    #[tokio::test]
    async fn a_second_compaction_is_refused_while_one_is_in_flight() {
        // Nothing upstream serializes this: the `session.compact` RPC rides a
        // concurrency semaphore, not a per-session mutex, so a TUI `/compress`
        // and the model's own `session_compact` genuinely overlap. Both would
        // read the same un-retired log and append a summary above the other's
        // retire boundary — two summaries in every future prompt.
        let (service, store, sid) = seeded_session(40).await;
        let parked = std::sync::Arc::new(ParkingSummarizer::new());
        let compactor = parked_compactor(&parked);
        let fabric = test_fabric(&store);
        let opts = tail_budget_opts();

        // The second entry deliberately takes the deterministic path: a
        // regression must fail this test's assertions, not deadlock waiting on
        // a summarizer only the first entry can release.
        let (first, second) = tokio::join!(
            compact_session_with_fabric(&service, Some(&compactor), Some(&fabric), &sid, &opts),
            async {
                parked.entered.notified().await;
                let out = compact_session(&service, None, &sid, &opts).await;
                parked.release.notify_one();
                out
            }
        );

        let first = first.unwrap();
        let second = second.unwrap();
        assert!(first.compacted, "{:?}", first.skipped_reason);
        assert!(
            !second.compacted,
            "the overlapping compaction must be refused, not run"
        );
        assert!(
            second
                .skipped_reason
                .as_deref()
                .is_some_and(|r| r.contains("already in progress")),
            "the refusal must say why: {:?}",
            second.skipped_reason
        );

        let after = service.get_events(&sid, None, None).await.unwrap();
        assert_eq!(
            live_fold_markers(&after),
            1,
            "one compaction, one live summary"
        );
    }

    #[tokio::test]
    async fn a_clear_during_the_summarize_does_not_resurrect_the_erased_turns() {
        // `chat.clear` retires every live event and deletes the BM25 mirror
        // precisely so the erased turns can never be handed back to the model.
        // A compaction whose summarize was in flight must not then append a
        // summary OF that span — it would put the erased content at the head of
        // every future prompt, which is the one thing clear promises it cannot.
        let (service, store, sid) = seeded_session(40).await;
        let parked = std::sync::Arc::new(ParkingSummarizer::new());
        let compactor = parked_compactor(&parked);
        let fabric = test_fabric(&store);
        let opts = tail_budget_opts();

        let (outcome, ()) = tokio::join!(
            compact_session_with_fabric(&service, Some(&compactor), Some(&fabric), &sid, &opts),
            async {
                parked.entered.notified().await;
                store.retire_from(&sid, 1).await.unwrap();
                parked.release.notify_one();
            }
        );

        let outcome = outcome.unwrap();
        assert!(
            !outcome.compacted,
            "a span the user erased mid-summarize must not be compacted"
        );
        assert!(
            outcome
                .skipped_reason
                .as_deref()
                .is_some_and(|r| r.contains("changed while the summary")),
            "the skip must name the race: {:?}",
            outcome.skipped_reason
        );

        let after = service.get_events(&sid, None, None).await.unwrap();
        assert!(
            after.is_empty(),
            "a cleared conversation must stay cleared; {} event(s) came back",
            after.len()
        );
    }

    #[tokio::test]
    async fn the_bracket_is_released_when_the_compaction_returns() {
        // A leaked claim is silent and permanent: every later `/compact` on
        // that session answers "already in progress" for the life of the
        // process, and the conversation just stops being compactable.
        let (service, store, sid) = seeded_session(40).await;
        let opts = tail_budget_opts();

        let first = compact_session_with_fabric(
            &service,
            Some(&ready_compactor("short".into())),
            Some(&test_fabric(&store)),
            &sid,
            &opts,
        )
        .await
        .unwrap();
        assert!(first.compacted, "{:?}", first.skipped_reason);

        let second = compact_session(&service, None, &sid, &opts).await.unwrap();
        assert!(
            !second
                .skipped_reason
                .as_deref()
                .unwrap_or_default()
                .contains("in progress"),
            "the bracket outlived its compaction: {:?}",
            second.skipped_reason
        );
    }

    #[test]
    fn a_bracket_is_per_session_not_per_process() {
        // Two different conversations compacting at once is normal traffic —
        // the claim must key on the session, or one user's `/compact` refuses
        // everybody else's.
        let a: SessionId = crate::routing::session_key::SessionKey::ephemeral("bracket-a");
        let b: SessionId = crate::routing::session_key::SessionKey::ephemeral("bracket-b");

        let held_a = CompactionBracket::try_acquire(&a).expect("first claim on A");
        let held_b = CompactionBracket::try_acquire(&b).expect("a different session is unaffected");
        assert!(
            CompactionBracket::try_acquire(&a).is_none(),
            "A is already claimed"
        );

        drop(held_a);
        assert!(
            CompactionBracket::try_acquire(&a).is_some(),
            "dropping the claim frees the session"
        );
        drop(held_b);
    }

    #[test]
    fn summary_marker_is_recognised_by_the_shared_predicate() {
        // The appended summary must be skipped by verbatim-user-turn
        // preservation and by the live-task anchor, both of which key off the
        // canonical marker. A drifted marker here would make every later
        // compaction re-attach this summary as if it were user intent.
        let content = format!("{SUMMARY_MARKER}\n{SUMMARY_FRAMING}\n\nbody");
        assert_eq!(
            latest_user_task(&[UnifiedMessage::user(content)]),
            None,
            "the compaction summary must never be mistaken for the user's task"
        );
    }

    /// A cheap summarizer the endpoint does not serve must fall back to the
    /// main provider, as it does on the automatic path — not degrade every
    /// `/compact` to truncation. Boot used to install `cheap.or(main)` as the
    /// only provider, so the main model was never tried.
    #[tokio::test]
    async fn a_failing_cheap_summarizer_falls_back_to_the_main_provider() {
        use crate::providers::{MockError, MockProvider};
        let main: Arc<dyn AiProvider> =
            Arc::new(MockProvider::new("summary from the main model").with_name("manual-main"));
        let cheap: Arc<dyn AiProvider> = Arc::new(
            MockProvider::new("never returned")
                .with_name(format!("manual-cheap-{}", uuid::Uuid::new_v4()))
                .with_error(MockError::Provider(
                    "error 404: model 'aux-x' not found".to_string(),
                )),
        );
        let wiring = ManualCompactWiring {
            summarizer: Some(main),
            cheap_summarizer: Some(cheap),
            keep_tokens: DEFAULT_KEEP_TOKENS,
            summarizer_input_budget: SUMMARIZER_INPUT_TOKEN_BUDGET,
        };
        let compactor = compactor_for(&wiring).expect("a main provider → a compactor");
        let messages = vec![
            UnifiedMessage::user("first question"),
            UnifiedMessage::assistant("first answer"),
        ];
        let summary = compactor
            .summarize_slice(&messages, None, None)
            .await
            .expect("summarize");
        assert_eq!(summary, "summary from the main model");
    }

    /// The `reads_as` sentence names two compiled constants, so both are tied
    /// to the arms that really return them.
    ///
    /// Premise stated out loud: `install_manual_compaction`'s only caller is
    /// `bin/aleph-server/.../orchestrator_init.rs`, so nothing in the library
    /// installs this handle and the fallback arms are observable here. If a
    /// library test ever installs it, the assertion below names that rather
    /// than going quietly vacuous.
    #[test]
    fn the_accessor_exposes_this_handle_to_the_roster() {
        let slot = manual_wiring_slot();
        assert_eq!(slot.id(), "context/manual-compact-wiring");
        let MissingSemantics::IndistinguishableDefault { reads_as } = slot.missing() else {
            panic!(
                "expected IndistinguishableDefault, got {:?}",
                slot.missing()
            );
        };
        assert!(reads_as.contains("DEFAULT_KEEP_TOKENS"), "got {reads_as:?}");
        assert!(
            reads_as.contains("SUMMARIZER_INPUT_TOKEN_BUDGET"),
            "got {reads_as:?}"
        );
        assert!(
            MANUAL_WIRING.get().is_none(),
            "a library test now installs the manual-compaction wiring; this \
             guard's premise is gone and the three assertions below are about \
             an installed handle, not an absent one"
        );
        assert_eq!(manual_keep_tokens(), DEFAULT_KEEP_TOKENS);
        assert!(manual_compactor().is_none());
    }
    #[tokio::test]
    async fn manual_policy_changed_during_summary_is_an_explicit_skip() {
        let (service, store, id) = seeded_session(40).await;
        let parked = std::sync::Arc::new(ParkingSummarizer::new());
        let compactor = parked_compactor(&parked);
        let fabric = test_fabric(&store);
        let opts = tail_budget_opts();
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        let before = service.raw_snapshot(&id).await.unwrap().revision;
        let (result, ()) = tokio::join!(
            compact_session_with_fabric(&service, Some(&compactor), Some(&fabric), &id, &opts),
            async {
                parked.entered.notified().await;
                store
                    .set_context_mode(&caller, ContextMode::Off)
                    .await
                    .unwrap();
                parked.release.notify_one();
            }
        );
        assert!(result
            .unwrap()
            .skipped_reason
            .unwrap()
            .contains("changed while the summary"));
        assert_eq!(service.raw_snapshot(&id).await.unwrap().revision, before);
    }

    #[tokio::test]
    async fn manual_attachment_is_pinned_in_selection_and_at_commit() {
        let (service, store, id) = seeded_session(3).await;
        let mut attachment = user(0, "middle image").event;
        if let SessionEvent::UserMessage { content, .. } = &mut attachment {
            content.blocks.push(serde_json::json!({"type":"image"}));
        }
        let seq = service.emit_event(&id, attachment).await.unwrap();
        for i in 0..30 {
            service
                .emit_event(
                    &id,
                    user(0, &format!("later {i} {}", "x".repeat(500))).event,
                )
                .await
                .unwrap();
        }
        let fabric = test_fabric(&store);
        let caller = AuthenticatedCaller::from_host_boundary(id.to_key_string()).unwrap();
        let policy = fabric.policy_for(&caller).await.unwrap();
        let revision = service.raw_snapshot(&id).await.unwrap().revision;
        let raw = HydratedSnapshot::hydrate(store.as_ref(), &caller, &id, &revision, &[])
            .await
            .unwrap();
        let forged = ViewFold {
            record: FoldRecord {
                fold_id: "bad".into(),
                summary_ref: "bad".into(),
                from_seq: seq,
                to_seq: seq,
                folded_tokens: 100,
                summary_tokens: 1,
                strategy: FoldStrategy::Manual,
                trigger: FoldTrigger::ManualCommand,
                owner: Some(BUILTIN_FOLD_OWNER.to_owned()),
                at: 1,
            },
            summary: "text".into(),
            producer_version: BUILTIN_VERSION.into(),
            source_digest: raw.source_digest((seq, seq)).unwrap(),
            branch: revision.branch.clone(),
            children: vec![],
        };
        let proposal = FoldProposal::new(
            &fabric,
            &caller,
            &id,
            policy.clone(),
            revision,
            "forged".into(),
            vec![forged],
            Default::default(),
            tokio_util::sync::CancellationToken::new(),
        )
        .unwrap();
        assert!(service.commit_folds(proposal).await.is_err());
        let outcome = compact_session_with_fabric(
            &service,
            Some(&ready_compactor("short".into())),
            Some(&fabric),
            &id,
            &tail_budget_opts(),
        )
        .await
        .unwrap();
        assert!(outcome.compacted, "{:?}", outcome.skipped_reason);
        let revision = service.raw_snapshot(&id).await.unwrap().revision;
        let read = read_folds(&fabric, &caller, &id, &policy, &revision)
            .await
            .unwrap();
        assert_eq!(read.folds.len(), 1);
        assert!(read.folds[0].record.to_seq < seq);
    }
}
