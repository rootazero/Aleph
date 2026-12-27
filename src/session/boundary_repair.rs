//! Crash-boundary repair — the one place a dangling tool call gets answered.
//!
//! A run that died between `ToolCallRequested` and its receipt leaves a
//! `tool_use` block with no `tool_result`. `harness::agent::prompt` drops such
//! an orphan from the replay, so the model stops seeing that the call ever
//! happened — while its side effects may still be on disk. A missing row reads
//! as "there was no value"; this module makes the log say the true thing
//! instead.
//!
//! # Why it lives here and not in the resume coordinator
//!
//! It used to live in `gateway::resume_coordinator`, which made it a boot-scan
//! private: `ProjectionReconciler`, the sub-agent recovery path and the doctor
//! check all needed the same sentences and could not reach them without
//! pulling in a coordinator, a semaphore and an execution adapter. The repair
//! is a pure derivation over a [`RunReduction`] plus two store calls; nothing
//! about it is a gateway concern.
//!
//! # Idempotence
//!
//! [`repair_boundary`] answers the requests its argument reduction names.
//! For tracked requests, SQLite rechecks the execution classification and
//! absence of a deliverable in the same transaction as the repair. A stale
//! classification refuses repair so the caller can re-read the recovery snapshot.
//! Legacy repairs rely on their caller's session claim.

use crate::session::events::{now_ms, ParkReason, RunOutcome, SessionEvent};
use crate::session::reduction::{
    reduce_recovery_run, DanglingCall, DanglingProvenance, RunProgress, RunReduction,
};
use crate::session::service::{SessionError, SessionId};
use crate::session::store::{RepairWrite, SessionEventStore};
use crate::session::tool_execution::{ToolExecutionSettlement, ToolExecutionState};
use crate::tools::descriptor::{ReplayPolicy, ToolCallIdentity, ToolDescriptorLookup};

/// One extra true sentence the caller wants every repaired call to carry.
///
/// The crash boundary is the only place a resumed run can be told something
/// about *itself* before it reads its first token, so a resume that had to
/// degrade — a pinned model that no longer exists, a `project_root` that is
/// gone — says so here rather than nowhere. Deliberately a sentence and not a
/// code: the consumer is the model, and R7 leaves the judgement to it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DegradeNote {
    pub sentence: String,
}

impl DegradeNote {
    #[must_use]
    pub fn new(sentence: impl Into<String>) -> Self {
        Self {
            sentence: sentence.into(),
        }
    }
}

/// What [`repair_boundary`] actually wrote.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RepairReport {
    /// Tool calls answered by this repair.
    pub appended: usize,
    /// Event rows written, including any missing fold settlement.
    pub appended_rows: usize,
    pub deferred: usize,
}

/// The instruction every arm ends with. Shared so the arms cannot drift apart
/// on the one point that tells the model what to *do*.
const VERIFY_CLOSE: &str = "Verify the current state. Never retry an uncertain operation under a new key. A new operation requires the user's explicit acknowledgement of duplicate effects.";

/// The sentence a dangling call is answered with.
///
/// Deliberately **not** a safety-level classifier. `ToolSafetyLevel` exists and
/// could sort read-only calls from destructive ones, but deciding "is this safe
/// to redo?" from a tool name and its arguments is exactly the reasoning R7
/// reserves for the model. State the fact; let it judge.
///
/// Four arms because there are four true sentences (the parked and the
/// unknown arms each carry two provenance leads). The third one is the reason
/// `denied` is a field on [`crate::session::reduction::DanglingCall`] rather
/// than a detail of the approval path: a call the approval gate refused **did
/// not run**, so telling it "this may have completed and its side effects have
/// already landed" is a fabrication, and the model's most likely reaction to
/// that fabrication is to go looking for state that does not exist. The
/// fourth (§6.1) is the same fact from the other side of the gate: a call the
/// log shows still **parked** — on a confirm card, on the sandbox's
/// capability card, on a hook's card — never ran either, and it says what it
/// was waiting for. A [`ParkReason::Clarification`] park is the one exception
/// inside that arm: the stamp is written only after the question was
/// delivered, so the call did run as far as showing the question — what is
/// missing is the answer, and the sentence says that instead. Told, not
/// redelivered (U4): the model decides whether to ask again.
///
/// `denied` wins over `parked` — the reducer never sets both, and if a log
/// ever did the denied sentence is the one that names a decision a person
/// made.
#[must_use]
pub fn boundary_repair_text(
    tool: &str,
    provenance: DanglingProvenance,
    denied: bool,
    parked: Option<ParkReason>,
    degrade: Option<&DegradeNote>,
) -> String {
    let body = if denied {
        format!(
            "NOT EXECUTED — this `{tool}` call was denied by the approval gate and did not \
             run, and no result was ever recorded for it. Nothing it would have done has \
             happened: no file writes, no commands, no network calls, no change to external \
             state. {VERIFY_CLOSE}"
        )
    } else if let Some(reason) = parked {
        // Provenance still decides the lead, as it does for the unknown-outcome
        // arms: an older parked dangle was left by a run that ended, not by
        // this restart, and the sentence must not say otherwise.
        let ended = match provenance {
            DanglingProvenance::ThisRestart => "the server restarted",
            DanglingProvenance::EarlierRun => "an earlier run in this session ended",
            DanglingProvenance::RunAborted => "the run stopped",
        };
        match reason {
            // The question reached the person (the stamp is written after
            // delivery is proven); the answer is what never landed. "Never
            // ran", "nothing it would have done has happened" and "the gate"
            // would all be false here.
            ParkReason::Clarification => format!(
                "NOT ANSWERED — this `{tool}` call delivered its question, but no answer was \
                 recorded before {ended}; {reason} is still missing. If you still need the \
                 answer, ask again. {VERIFY_CLOSE}"
            ),
            ParkReason::Approval | ParkReason::PreHook => format!(
                "NOT EXECUTED — this `{tool}` call never ran: {ended} while it was still \
                 waiting for {reason}. Nothing it would have done has happened: no file \
                 writes, no commands, no network calls, no change to external state. If you \
                 still need it, call it again — it will go through the gate again. \
                 {VERIFY_CLOSE}"
            ),
        }
    } else {
        let lead = match provenance {
            DanglingProvenance::ThisRestart => format!(
                "the server restarted after this `{tool}` call was dispatched but before its \
                 result was recorded"
            ),
            DanglingProvenance::EarlierRun => format!(
                "an earlier run in this session ended without recording the result of this \
                 `{tool}` call"
            ),
            DanglingProvenance::RunAborted => {
                format!("the run stopped before the result of this `{tool}` call was recorded")
            }
        };
        format!(
            "OUTCOME UNKNOWN — {lead}. This is NOT a report that the call failed: it may have \
             completed, and any side effects it has (file writes, commands, network calls, \
             external state) have already landed. {VERIFY_CLOSE}"
        )
    };
    let mut body = body;
    if let Some(note) = degrade {
        body.reserve(1 + note.sentence.len());
        body.push(' ');
        body.push_str(&note.sentence);
    }
    body
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ReplayDecision {
    /// Stored and current capabilities both prove `Safe` at the same schema
    /// version and replay-contract fingerprint, so the dangling call may be
    /// auto-replayed once a later phase ships an executor. Phase 2A classifies
    /// only: eligibility never executes a Tool, appends a replay result, or
    /// alters external state.
    AutoReplayEligible,
    /// The descriptor is absent, Unsafe, or cannot be proven Safe because the
    /// event does not persist the call-time descriptor snapshot, because the
    /// stored and current contracts disagree, or because the current descriptor
    /// no longer resolves.
    VerifyOnly,
}

/// Fail-closed replay eligibility: `AutoReplayEligible` requires **all** of
///
/// * a stored call-time identity, and
/// * a current descriptor that still resolves for `tool`, and
/// * stored and current policy both exactly `Safe`, and
/// * equal schema versions, and
/// * a stored and current replay-contract fingerprint that are both present and equal, proving the same audited implementation contract.
///
/// Every other shape — missing identity, missing descriptor, either policy
/// `Unsafe`, a missing or drifted fingerprint, or a schema-version mismatch —
/// is `VerifyOnly`. `Safe` is never inferred from a tool name, source, or
/// idempotence flag.
///
/// `revision` is deliberately **not** compared here: it is a process-local
/// TOCTOU guard, not a durable generation, and comparing it across a restart
/// would wrongly reject an unchanged contract. The later permit path, derived
/// from one immutable registry snapshot, re-checks revision equality where
/// applicable.
fn replay_decision(
    tool: &str,
    stored: Option<&ToolCallIdentity>,
    lookup: Option<&dyn ToolDescriptorLookup>,
) -> ReplayDecision {
    let Some(stored) = stored else {
        return ReplayDecision::VerifyOnly;
    };
    let Some(current) = lookup.and_then(|registry| registry.tool_call_identity(tool)) else {
        return ReplayDecision::VerifyOnly;
    };
    if stored.replay_policy != ReplayPolicy::Safe
        || current.replay_policy != ReplayPolicy::Safe
        || stored.schema_version != current.schema_version
        || stored.replay_contract_fingerprint.is_none()
        || stored.replay_contract_fingerprint != current.replay_contract_fingerprint
    {
        return ReplayDecision::VerifyOnly;
    }
    ReplayDecision::AutoReplayEligible
}

/// Descriptor-aware recovery text. The call-time descriptor identity is
/// compared against the current descriptor's identity, so eligibility is a
/// fail-closed classification: `AutoReplayEligible` only when the stored and
/// current contracts both prove `Safe` at the same schema version and
/// replay-contract fingerprint. Phase 2A does not act on eligibility — both
/// arms emit the same unknown-outcome sentence — and never infers replay
/// safety from a tool name, source, or idempotence flag.
#[must_use]
pub fn boundary_repair_text_with_policy(
    tool: &str,
    identity: Option<&ToolCallIdentity>,
    provenance: DanglingProvenance,
    denied: bool,
    parked: Option<ParkReason>,
    degrade: Option<&DegradeNote>,
    lookup: Option<&dyn ToolDescriptorLookup>,
) -> String {
    match replay_decision(tool, identity, lookup) {
        // Phase 2A classifies only: even a proven-eligible call gets the same
        // synthetic unknown-outcome `ToolError`. No Tool runs from here, and
        // `AutoReplayEligible` deliberately does not alter the sentence.
        ReplayDecision::AutoReplayEligible | ReplayDecision::VerifyOnly => {
            boundary_repair_text(tool, provenance, denied, parked, degrade)
        }
    }
}

///
/// **Both provenances get an event.** Leaving the older ones unanswered is not
/// the cheaper option: `build_prompt` drops an orphan `tool_use` whose result
/// never arrives, so the model stops seeing that the call ever happened — while
/// its side effects may still be on disk.
///
/// The answer is shaped as `ToolError` because there is no result to hand back:
/// a synthetic `ToolResult` would make an invented payload indistinguishable
/// from the tool's real output.
///
/// `degrade` rides on the **first** repair only. It is one fact about the
/// resume, not one fact per call, and repeating it N times would read to the
/// model as N separate degradations.
#[must_use]
pub fn repairs_for(reduction: &RunReduction, degrade: Option<&DegradeNote>) -> Vec<SessionEvent> {
    repairs_for_with_policy(reduction, degrade, None)
}

/// Descriptor-aware variant of [`repairs_for`].
#[must_use]
pub fn repairs_for_with_policy(
    reduction: &RunReduction,
    degrade: Option<&DegradeNote>,
    lookup: Option<&dyn ToolDescriptorLookup>,
) -> Vec<SessionEvent> {
    let at = now_ms();
    reduction
        .dangling
        .iter()
        .enumerate()
        .map(|(i, call)| repair_event(call, if i == 0 { degrade } else { None }, lookup, at))
        .collect()
}

/// Reconstruct the public counters without reopening private summary text.
pub(crate) fn compact_result(
    key: &crate::session::tool_execution::ToolExecutionKey,
    metrics: crate::context::compact::commit::ToolFoldMetrics,
    at: i64,
) -> Result<SessionEvent, SessionError> {
    let result = crate::builtin_tools::sessions::compact_tool::compacted_output(
        metrics.compacted,
        metrics.kept,
        usize::try_from(metrics.saved).map_err(|_| crate::context::compact::commit::rejected())?,
    );
    Ok(SessionEvent::ToolResult {
        turn_id: key.turn_id,
        call_id: key.call_id.clone(),
        output: crate::session::events::ToolOutput {
            value: serde_json::to_value(result)?,
            metadata: Default::default(),
        },
        at,
    })
}

/// Fallback when the store has no committed control receipt.
pub(crate) fn repair_event(
    call: &DanglingCall,
    degrade: Option<&DegradeNote>,
    lookup: Option<&dyn ToolDescriptorLookup>,
    at: i64,
) -> SessionEvent {
    SessionEvent::ToolError {
        turn_id: call.turn_id,
        call_id: call.call_id.clone(),
        error: recovery_text(call, degrade, lookup),
        delivery_unavailable: true,
        at,
    }
}

fn recovery_text(
    call: &DanglingCall,
    degrade: Option<&DegradeNote>,
    lookup: Option<&dyn ToolDescriptorLookup>,
) -> String {
    let tool = &call.tool_name;
    let mut body = match call.execution {
        ToolExecutionState::Legacy => return boundary_repair_text_with_policy(
            tool, call.identity.as_ref(), call.provenance, call.denied, call.parked, degrade, lookup,
        ),
        ToolExecutionState::Unadmitted
            if call.denied || matches!(call.parked, Some(ParkReason::Approval | ParkReason::PreHook)) =>
        {
            return boundary_repair_text(tool, call.provenance, call.denied, call.parked, degrade);
        }
        ToolExecutionState::Unadmitted => format!(
            "NOT EXECUTED — this `{tool}` call did not cross the protected dispatch boundary. It has no recorded result."
        ),
        ToolExecutionState::Unknown | ToolExecutionState::Settled(ToolExecutionSettlement::OutcomeUnknown) => {
            return boundary_repair_text(tool, call.provenance, false, None, degrade);
        }
        ToolExecutionState::Settled(settlement) => settlement_without_output(tool, settlement)
            .expect("unknown outcomes use the provenance-aware repair"),
    };
    if let Some(note) = degrade {
        body.push(' ');
        body.push_str(&note.sentence);
    }
    body
}

/// Render an observed settlement when the consumer cannot recover the output.
pub(crate) fn settlement_without_output(
    tool: &str,
    settlement: ToolExecutionSettlement,
) -> Option<String> {
    let status = match settlement {
        ToolExecutionSettlement::Succeeded => "the execution owner observed success",
        ToolExecutionSettlement::ReadOnlyFailed => "the read-only handler reported failure",
        ToolExecutionSettlement::Failed => {
            "the execution owner observed failure; side effects may have landed"
        }
        ToolExecutionSettlement::AuthorizationRefusedBeforeEntry => {
            "authorization was refused before the handler was entered"
        }
        ToolExecutionSettlement::Cancelled => {
            "the execution owner observed cancellation; side effects may have landed"
        }
        ToolExecutionSettlement::OutcomeUnknown => return None,
    };
    Some(format!("SETTLEMENT RECORDED — {status} for this `{tool}` call. The deliverable output is unavailable. {VERIFY_CLOSE}"))
}

/// Answer each dangling call. The conditional store can recover a committed fold.
///
/// # Errors
///
/// Propagates the store's own errors. A failed `load_head_seq` is never
/// defaulted to `1`: a transient read failure is indistinguishable from an
/// empty session, and guessing `1` for a non-empty session would overwrite its
/// first event.
pub async fn repair_boundary(
    store: &dyn SessionEventStore,
    session: &SessionId,
    reduction: &RunReduction,
    degrade: Option<&DegradeNote>,
) -> Result<RepairReport, SessionError> {
    repair_boundary_with_policy(store, session, reduction, degrade, None).await
}

/// Descriptor-aware variant of [`repair_boundary`]. Legacy requests use
/// the existing replay policy and tracked requests use their execution facts.
pub async fn repair_boundary_with_policy(
    store: &dyn SessionEventStore,
    session: &SessionId,
    reduction: &RunReduction,
    degrade: Option<&DegradeNote>,
    lookup: Option<&dyn ToolDescriptorLookup>,
) -> Result<RepairReport, SessionError> {
    let repairs = repairs_for_with_policy(reduction, degrade, lookup);
    if repairs.is_empty() {
        // A degrade note with nothing to attach it to is the caller's problem
        // to place (`SystemMessage`), not this function's to invent a carrier
        // for. Saying so here rather than silently dropping it.
        return Ok(RepairReport::default());
    }
    let mut report = RepairReport::default();
    let generation = reduction.recovery_cut.map(|cut| cut.retirement_generation);
    for (call, event) in reduction.dangling.iter().zip(repairs) {
        let rows = match store
            .append_tool_execution_repair(
                session,
                call.seq,
                generation,
                call.execution,
                &event,
                now_ms(),
            )
            .await?
        {
            RepairWrite::Appended(_) => 1,
            RepairWrite::RecoveredFold(rows) => rows.len(),
            RepairWrite::AlreadyAnswered => continue,
            RepairWrite::Deferred => {
                report.deferred += 1;
                continue;
            }
        };
        report.appended += 1;
        report.appended_rows += rows;
    }
    Ok(report)
}

/// How many characters of the crashed run's last assistant message
/// [`repair_and_close_abandoned`] hands back. Long enough to be evidence, short
/// enough that the caller's own budget still governs the final text.
const LAST_ASSISTANT_CHARS: usize = 1000;

/// What [`repair_and_close_abandoned`] wrote, plus what the crashed run had
/// managed to produce.
///
/// `progress` and `last_assistant` are handed back rather than rendered here on
/// purpose: the owner that called this is the one with a vocabulary for its own
/// domain (a team task's "previous attempt", a cron tick's "missed run"), and a
/// sentence written here would be that vocabulary in the wrong module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbandonReport {
    /// Synthetic `ToolError`s appended for the dangling calls.
    pub appended: usize,
    /// Calls whose live replay reservation prevents closing this run.
    pub deferred: usize,
    /// `run_id` of the marker this call closed, or `None` when the log had no
    /// open run left to close.
    pub closed_run_id: Option<String>,
    /// The crashed run's counters, from the same reduction the repair used.
    pub progress: RunProgress,
    /// Text of the last non-empty assistant message in the log, truncated to
    /// `LAST_ASSISTANT_CHARS`. `None` when the run never said anything.
    pub last_assistant: Option<String>,
}

/// Repair the crash boundary of a session whose **owner** is about to decide
/// what happens to its work next, and close the run the crash left open.
///
/// The two writes are one act. A session handed back to its own scheduler (the
/// team dispatcher's `reclaim_orphaned`, the resume scan's delegated arm) gets
/// a *fresh* run from that scheduler, so the dangling calls of the dead one
/// have to be answered before the replay reaches a model, and the marker has to
/// be closed by whoever took the decision away from the generic scan —
/// otherwise the log says a run is open forever and every later boot
/// re-classifies the session `Interrupted`.
///
/// Repair first, closer second: the synthetic `ToolError`s belong *inside* the
/// run they answer for.
///
/// Idempotent for the same reason [`repair_boundary`] is — it re-reads the log,
/// and a session whose tail is already a `RunFinished` has no open run and no
/// dangling call, so a second call appends nothing.
///
/// # Errors
///
/// Propagates the store's errors, and refuses a log the reducer refuses: a
/// closer whose `run_id` came out of a slice nobody could read would name the
/// wrong run, and inventing one is worse than leaving the marker open.
pub async fn repair_and_close_abandoned(
    store: &dyn SessionEventStore,
    session: &SessionId,
) -> Result<AbandonReport, SessionError> {
    repair_abandoned_attempt(store, session, None)
        .await
        .map(|report| report.expect("unrestricted repair always returns a report"))
}

/// A task session can be reused. Check the dispatch before appending any
/// synthetic event, using the same snapshot as the recovery reduction.
pub(crate) async fn repair_abandoned_attempt(
    store: &dyn SessionEventStore,
    session: &SessionId,
    expected: Option<&str>,
) -> Result<Option<AbandonReport>, SessionError> {
    let events = store.load_recovery_events(session).await?;
    let reduction = reduce_recovery_run(&events).map_err(|c| SessionError::Other(c.to_string()))?;
    if let Some(id) = expected {
        if reduction.open_run.as_ref().map(|run| run.run_id.as_str()) != Some(id) {
            return Ok(None);
        }
    }
    let repaired = repair_boundary(store, session, &reduction, None).await?;

    let mut closed_run_id = None;
    if let Some(open) = reduction
        .open_run
        .as_ref()
        .filter(|_| repaired.deferred == 0)
    {
        let run_id = open.run_id.clone();
        let ev = SessionEvent::RunFinished {
            run_id: run_id.clone(),
            outcome: RunOutcome::Abandoned,
            at: now_ms(),
        };
        let seq = store.load_head_seq(session).await?.saturating_add(1);
        store.append(session, seq, &ev, now_ms()).await?;
        closed_run_id = Some(run_id);
    }

    let last_assistant = events
        .events
        .iter()
        .rev()
        .take_while(|record| !matches!(record.event, SessionEvent::RunStarted { .. }))
        .find_map(|record| match &record.event {
            SessionEvent::AssistantMessage { content, .. } if !content.text.trim().is_empty() => {
                Some(content.text.chars().take(LAST_ASSISTANT_CHARS).collect())
            }
            _ => None,
        });

    Ok(Some(AbandonReport {
        appended: repaired.appended,
        deferred: repaired.deferred,
        closed_run_id,
        progress: reduction.progress,
        last_assistant,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::events::{
        EventSeq, ParkReason, SessionEvent, SessionEventRecord, ToolOutput, TurnId,
    };
    use crate::session::reduction::reduce_run;

    fn rec(seq: EventSeq, event: SessionEvent, created_at_ms: i64) -> SessionEventRecord {
        SessionEventRecord {
            seq,
            event,
            created_at_ms,
        }
    }

    fn run_started(at: i64) -> SessionEvent {
        SessionEvent::RunStarted {
            workspace_evidence: None,
            run_id: format!("run-{at}"),
            at,
            project_root: None,
            envelope: None,
            telecom_provenance:
                crate::gateway::telecom::persisted_marker::PersistedTelecomMarker::Ordinary,
        }
    }

    fn tool_requested(call_id: &str) -> SessionEvent {
        SessionEvent::ToolCallRequested {
            identity: None,
            turn_id: TurnId::new_v4(),
            call_id: call_id.to_string(),
            name: "bash_exec".to_string(),
            input: serde_json::json!({}),
            at: 0,
        }
    }

    fn tool_denied(call_id: &str) -> SessionEvent {
        SessionEvent::ToolCallDenied {
            turn_id: TurnId::new_v4(),
            call_id: call_id.to_string(),
            reason: "operator said no".to_string(),
            at: 0,
        }
    }

    fn tool_result(call_id: &str) -> SessionEvent {
        SessionEvent::ToolResult {
            turn_id: TurnId::new_v4(),
            call_id: call_id.to_string(),
            output: ToolOutput {
                value: serde_json::json!("ok"),
                metadata: Default::default(),
            },
            at: 0,
        }
    }

    fn tool_requested_with_identity(call_id: &str, identity: ToolCallIdentity) -> SessionEvent {
        SessionEvent::ToolCallRequested {
            identity: Some(identity),
            turn_id: TurnId::new_v4(),
            call_id: call_id.to_string(),
            name: "bash_exec".to_string(),
            input: serde_json::json!({}),
            at: 0,
        }
    }

    fn identity(policy: ReplayPolicy, revision: u64) -> ToolCallIdentity {
        ToolCallIdentity {
            schema_version: crate::tools::descriptor::SCHEMA_VERSION,
            revision,
            replay_policy: policy,
            replay_contract_fingerprint: (policy == ReplayPolicy::Safe).then(|| {
                crate::tools::descriptor::ReplayContractFingerprint::parse(&format!(
                    "v1:{}",
                    "0a".repeat(crate::tools::descriptor::REPLAY_CONTRACT_DIGEST_LEN),
                ))
                .unwrap()
            }),
        }
    }

    struct TestDescriptorLookup {
        identity: Option<ToolCallIdentity>,
    }

    impl ToolDescriptorLookup for TestDescriptorLookup {
        fn tool_call_identity(&self, _name: &str) -> Option<ToolCallIdentity> {
            self.identity
        }
    }

    #[test]
    fn missing_identity_keeps_unknown_outcome_repair() {
        let text = boundary_repair_text_with_policy(
            "arbitrary_tool",
            None,
            DanglingProvenance::ThisRestart,
            false,
            None,
            None,
            None,
        );
        assert!(text.contains("OUTCOME UNKNOWN"));
        assert!(text.contains(VERIFY_CLOSE));
    }

    #[test]
    fn unsafely_stored_identity_never_auto_replays() {
        let stored = identity(ReplayPolicy::Unsafe, 1);
        let lookup = TestDescriptorLookup {
            identity: Some(identity(ReplayPolicy::Safe, 1)),
        };
        let text = boundary_repair_text_with_policy(
            "arbitrary_tool",
            Some(&stored),
            DanglingProvenance::ThisRestart,
            false,
            None,
            None,
            Some(&lookup),
        );
        assert!(text.contains("OUTCOME UNKNOWN"));
        assert!(text.contains(VERIFY_CLOSE));
    }

    #[test]
    fn missing_current_descriptor_keeps_verify_only() {
        let stored = identity(ReplayPolicy::Safe, 1);
        let text = boundary_repair_text_with_policy(
            "another_tool",
            Some(&stored),
            DanglingProvenance::EarlierRun,
            false,
            None,
            None,
            None,
        );
        assert!(text.contains("OUTCOME UNKNOWN"));
        assert!(text.contains(VERIFY_CLOSE));
    }

    /// Dual `Safe` at the same schema version and replay-contract fingerprint
    /// is the *only* shape that classifies `AutoReplayEligible`; every drift
    /// is fail-closed. A revision bump alone does not change eligibility —
    /// revision is a process-local TOCTOU guard deferred to the permit path.
    #[test]
    fn eligibility_requires_dual_safe_and_matching_schema_and_fingerprint() {
        let stored = identity(ReplayPolicy::Safe, 3);
        let matching = TestDescriptorLookup {
            identity: Some(identity(ReplayPolicy::Safe, 3)),
        };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&matching)),
            ReplayDecision::AutoReplayEligible
        );

        let stored_unsafe = identity(ReplayPolicy::Unsafe, 3);
        assert_eq!(
            replay_decision("t", Some(&stored_unsafe), Some(&matching)),
            ReplayDecision::VerifyOnly,
            "a stored Unsafe contract can never replay"
        );

        let current_unsafe = TestDescriptorLookup {
            identity: Some(identity(ReplayPolicy::Unsafe, 3)),
        };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&current_unsafe)),
            ReplayDecision::VerifyOnly,
            "a current Unsafe contract can never replay"
        );

        let revision_drift = TestDescriptorLookup {
            identity: Some(identity(ReplayPolicy::Safe, 4)),
        };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&revision_drift)),
            ReplayDecision::AutoReplayEligible,
            "a revision bump is a process-local TOCTOU guard, not a durable \
             generation, so cross-restart eligibility ignores it"
        );

        let mut schema_drifted = identity(ReplayPolicy::Safe, 3);
        schema_drifted.schema_version += 1;
        let schema_drift = TestDescriptorLookup {
            identity: Some(schema_drifted),
        };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&schema_drift)),
            ReplayDecision::VerifyOnly,
            "a schema-version mismatch is a different contract"
        );

        assert_eq!(
            replay_decision("t", None, Some(&matching)),
            ReplayDecision::VerifyOnly,
            "a legacy row with no stored identity can never replay"
        );
        let fingerprint_drift = TestDescriptorLookup {
            identity: Some(ToolCallIdentity {
                replay_contract_fingerprint:
                    crate::tools::descriptor::ReplayContractFingerprint::parse(&format!(
                        "v1:{}",
                        "0b".repeat(crate::tools::descriptor::REPLAY_CONTRACT_DIGEST_LEN),
                    ))
                    .ok(),
                ..identity(ReplayPolicy::Safe, 3)
            }),
        };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&fingerprint_drift)),
            ReplayDecision::VerifyOnly,
            "a changed implementation contract fingerprint is not replayable"
        );

        let missing_fingerprint = TestDescriptorLookup {
            identity: Some(ToolCallIdentity {
                replay_contract_fingerprint: None,
                ..identity(ReplayPolicy::Safe, 3)
            }),
        };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&missing_fingerprint)),
            ReplayDecision::VerifyOnly,
            "Safe without a stable implementation contract is fail-closed"
        );

        // A legacy row whose stored identity predates the fingerprint must stay
        // VerifyOnly even when the current descriptor is Safe with a valid
        // token: the stored side proves what actually ran, and it cannot.
        let stored_missing_fingerprint = ToolCallIdentity {
            replay_contract_fingerprint: None,
            ..identity(ReplayPolicy::Safe, 3)
        };
        assert_eq!(
            replay_decision("t", Some(&stored_missing_fingerprint), Some(&matching)),
            ReplayDecision::VerifyOnly,
            "a legacy row with no stored fingerprint can never replay"
        );

        assert_eq!(
            replay_decision("t", Some(&stored), None),
            ReplayDecision::VerifyOnly,
            "an absent lookup can never replay"
        );

        let resolves_nothing = TestDescriptorLookup { identity: None };
        assert_eq!(
            replay_decision("t", Some(&stored), Some(&resolves_nothing)),
            ReplayDecision::VerifyOnly,
            "a name that no longer resolves is unknown, never allow-all"
        );
    }

    /// Purity: an eligible call is still answered by the same synthetic
    /// unknown-outcome `ToolError`. Phase 2A classification never executes a
    /// Tool nor appends a replayed `ToolResult`.
    #[test]
    fn eligible_call_is_still_answered_with_verify_only_text_and_no_tool_runs() {
        let events = vec![
            rec(1, run_started(10), 10),
            rec(
                2,
                tool_requested_with_identity("c1", identity(ReplayPolicy::Safe, 5)),
                20,
            ),
        ];
        let reduction = reduce_run(&events).expect("legal log");
        assert_eq!(reduction.dangling.len(), 1);
        let lookup = TestDescriptorLookup {
            identity: Some(identity(ReplayPolicy::Safe, 5)),
        };
        assert_eq!(
            replay_decision(
                "bash_exec",
                reduction.dangling[0].identity.as_ref(),
                Some(&lookup)
            ),
            ReplayDecision::AutoReplayEligible
        );
        let repairs = repairs_for_with_policy(&reduction, None, Some(&lookup));
        assert_eq!(repairs.len(), 1, "the eligible call is still repaired");
        assert!(
            matches!(&repairs[0], SessionEvent::ToolError { error, .. } if error.contains("OUTCOME UNKNOWN")),
            "Phase 2A writes the same verify-only sentence, got: {:?}",
            repairs[0]
        );
        assert!(
            !repairs
                .iter()
                .any(|e| matches!(e, SessionEvent::ToolResult { .. })),
            "eligibility must not append a replayed ToolResult in Phase 2A"
        );
    }

    /// rather than bytes: `!contains("failed")` gets hit by the text's own
    /// negation sentence, which is how the first version of this guard went red
    /// for the wrong reason.
    fn assert_shared_points(text: &str, tool: &str) {
        assert!(
            text.contains(tool),
            "must name the tool so the model knows what to verify, got: {text}"
        );
        assert!(
            text.contains(VERIFY_CLOSE),
            "must tell the model to check state before repeating, got: {text}"
        );
    }

    #[test]
    fn the_four_arms_are_four_different_sentences() {
        let restart = boundary_repair_text(
            "bash_exec",
            DanglingProvenance::ThisRestart,
            false,
            None,
            None,
        );
        let earlier = boundary_repair_text(
            "bash_exec",
            DanglingProvenance::EarlierRun,
            false,
            None,
            None,
        );
        let denied = boundary_repair_text(
            "bash_exec",
            DanglingProvenance::ThisRestart,
            true,
            None,
            None,
        );

        for text in [&restart, &earlier, &denied] {
            assert_shared_points(text, "bash_exec");
        }

        assert!(restart.contains("OUTCOME UNKNOWN"));
        assert!(restart.contains("NOT a report that the call failed"));
        assert!(restart.contains("side effects"));
        assert!(restart.contains("the server restarted"));

        assert!(earlier.contains("an earlier run in this session"));
        assert!(
            !earlier.contains("the server restarted"),
            "an older dangle must not be blamed on this restart: {earlier}"
        );

        assert!(
            denied.contains("did not run"),
            "a denied call must be told it did not run: {denied}"
        );
        assert!(
            !denied.contains("may have completed"),
            "a denied call never ran; claiming it may have is the fabrication this \
             arm exists to prevent: {denied}"
        );
        assert!(
            denied.contains("no file writes"),
            "a denied call must deny the side effects, not merely omit them: {denied}"
        );

        assert_ne!(restart, earlier);
        assert_ne!(restart, denied);
        assert_ne!(earlier, denied);

        // The fourth arm (§6.1): a call parked at a gate never ran. Like the
        // denied arm it must deny the side effects outright, and it must name
        // what the call was waiting for — that clause is `ParkReason`'s
        // `Display`, so the reasons read as different waits.
        let parked = boundary_repair_text(
            "bash_exec",
            DanglingProvenance::ThisRestart,
            false,
            Some(ParkReason::Approval),
            None,
        );
        assert_shared_points(&parked, "bash_exec");
        assert!(
            parked.contains("never ran") && parked.contains("operator approval"),
            "{parked}"
        );
        assert!(
            !parked.contains("may have completed") && parked.contains("no file writes"),
            "{parked}"
        );
        assert!(
            !parked.contains("OUTCOME UNKNOWN"),
            "a parked call's outcome is known — it never ran: {parked}"
        );
        // The clarification wait is the exception inside the arm: the question
        // was delivered, so "never ran" would be false; the answer is missing.
        let unanswered = boundary_repair_text(
            "ask_user",
            DanglingProvenance::ThisRestart,
            false,
            Some(ParkReason::Clarification),
            None,
        );
        assert_shared_points(&unanswered, "ask_user");
        assert!(
            unanswered.contains("delivered its question")
                && unanswered.contains("no answer was recorded")
                && unanswered.contains("ask again"),
            "{unanswered}"
        );
        for false_claim in [
            "never ran",
            "Nothing it would have done",
            "the gate",
            "OUTCOME UNKNOWN",
        ] {
            assert!(
                !unanswered.contains(false_claim),
                "a delivered question must not be told `{false_claim}`: {unanswered}"
            );
        }
        // Distinct sentences, arm by arm (and the two parked bodies apart).
        for (a, b) in [
            (&parked, &denied),
            (&parked, &restart),
            (&parked, &earlier),
            (&unanswered, &parked),
            (&unanswered, &denied),
            (&unanswered, &restart),
        ] {
            assert_ne!(a, b);
        }
        // Every reason reads its own clause; only the two "never ran" reasons
        // say so; no `EarlierRun` parked dangle is blamed on this restart.
        for reason in ParkReason::ALL {
            let text = boundary_repair_text(
                "t",
                DanglingProvenance::EarlierRun,
                false,
                Some(reason),
                None,
            );
            assert!(text.contains(&reason.to_string()), "{reason:?}: {text}");
            assert_eq!(
                text.contains("never ran"),
                !matches!(reason, ParkReason::Clarification),
                "{reason:?}: {text}"
            );
            assert!(
                !text.contains("the server restarted"),
                "an older parked dangle must not be blamed on this restart: {text}"
            );
        }
    }

    /// The reducer marks the call parked; `repairs_for` reads it and picks the
    /// fourth arm. Asserted through the real reduction so the seam between
    /// `DanglingCall::parked` and the text is the thing under test.
    #[test]
    fn a_parked_dangling_call_is_answered_with_the_parked_arm() {
        let events = vec![
            rec(1, run_started(10), 10),
            rec(2, tool_requested("c1"), 20),
            rec(
                3,
                SessionEvent::ToolCallParked {
                    turn_id: TurnId::new_v4(),
                    call_id: "c1".to_string(),
                    reason: ParkReason::Approval,
                },
                30,
            ),
        ];
        let reduction = reduce_run(&events).expect("legal log");
        let repairs = repairs_for(&reduction, None);
        assert_eq!(repairs.len(), 1, "a parked call is still unanswered");
        let SessionEvent::ToolError { error, .. } = &repairs[0] else {
            panic!("expected ToolError, got {:?}", repairs[0]);
        };
        assert!(error.contains("never ran"), "got: {error}");
        assert!(error.contains("operator approval"), "got: {error}");
        assert!(!error.contains("OUTCOME UNKNOWN"), "got: {error}");
    }

    #[test]
    fn a_denied_dangling_call_is_answered_with_the_denied_arm() {
        let events = vec![
            rec(1, run_started(10), 10),
            rec(2, tool_requested("c1"), 20),
            rec(3, tool_denied("c1"), 30),
        ];
        let reduction = reduce_run(&events).expect("legal log");
        let repairs = repairs_for(&reduction, None);
        assert_eq!(repairs.len(), 1, "a denied call is still unanswered");
        let SessionEvent::ToolError { error, .. } = &repairs[0] else {
            panic!("expected ToolError, got {:?}", repairs[0]);
        };
        assert!(error.contains("did not run"), "got: {error}");
        assert!(!error.contains("OUTCOME UNKNOWN"), "got: {error}");
    }

    #[test]
    fn repairs_speak_a_different_sentence_per_provenance() {
        let events = vec![
            rec(1, run_started(10), 10),
            rec(2, tool_requested("c1"), 20),
            rec(3, run_started(30), 30),
            rec(4, tool_requested("c2"), 40),
        ];
        let repairs = repairs_for(&reduce_run(&events).expect("legal log"), None);
        assert_eq!(repairs.len(), 2, "BOTH provenances get a repair event");
        let mut texts = Vec::new();
        for ev in &repairs {
            let SessionEvent::ToolError { call_id, error, .. } = ev else {
                panic!("expected ToolError, got {ev:?}");
            };
            assert_shared_points(error, "bash_exec");
            texts.push((call_id.clone(), error.clone()));
        }
        assert_eq!(texts[0].0, "c1");
        assert!(texts[0].1.contains("an earlier run in this session"));
        assert_eq!(texts[1].0, "c2");
        assert!(texts[1].1.contains("the server restarted"));
    }

    #[test]
    fn repairs_are_empty_when_every_call_is_answered() {
        let events = vec![
            rec(1, run_started(10), 10),
            rec(2, tool_requested("c1"), 20),
            rec(3, tool_result("c1"), 30),
        ];
        assert!(repairs_for(&reduce_run(&events).expect("legal log"), None).is_empty());
    }

    #[test]
    fn the_degrade_note_rides_on_the_first_repair_only() {
        let events = vec![
            rec(1, run_started(10), 10),
            rec(2, tool_requested("c1"), 20),
            rec(3, tool_requested("c2"), 30),
        ];
        let note = DegradeNote::new("This session resumes on m-new; m-old was retired.");
        let repairs = repairs_for(&reduce_run(&events).expect("legal log"), Some(&note));
        assert_eq!(repairs.len(), 2);
        let text = |ev: &SessionEvent| match ev {
            SessionEvent::ToolError { error, .. } => error.clone(),
            other => panic!("expected ToolError, got {other:?}"),
        };
        assert!(
            text(&repairs[0]).contains("resumes on m-new"),
            "the first repair carries the degrade sentence"
        );
        assert!(
            !text(&repairs[1]).contains("resumes on m-new"),
            "one degradation is one fact, not one per dangling call"
        );
    }

    #[tokio::test]
    async fn repairing_twice_over_a_re_read_log_appends_nothing_the_second_time() {
        let store: std::sync::Arc<dyn SessionEventStore> =
            std::sync::Arc::new(crate::session::store::SqliteEventStore::new({
                let conn = rusqlite::Connection::open_in_memory().expect("sqlite");
                crate::session::store::migrate_add_session_events(&conn).expect("migrate");
                conn
            }));
        let sid: SessionId =
            crate::routing::session_key::SessionKey::ephemeral("boundary-repair-idempotence");
        for (seq, ev) in [(1, run_started(10)), (2, tool_requested("c1"))] {
            store.append(&sid, seq, &ev, 10).await.expect("append");
        }

        let first = {
            let events = store.load_all_events(&sid).await.expect("load");
            let reduction = reduce_run(&events).expect("legal log");
            repair_boundary(store.as_ref(), &sid, &reduction, None)
                .await
                .expect("repair")
        };
        assert_eq!(first.appended, 1);

        let second = {
            let events = store.load_all_events(&sid).await.expect("load");
            let reduction = reduce_run(&events).expect("legal log");
            repair_boundary(store.as_ref(), &sid, &reduction, None)
                .await
                .expect("repair")
        };
        assert_eq!(
            second.appended, 0,
            "the re-read log has no dangling call left to answer"
        );
    }

    fn assistant(text: &str) -> SessionEvent {
        SessionEvent::AssistantMessage {
            turn_id: TurnId::new_v4(),
            content: crate::session::events::MessageContent {
                text: text.to_string(),
                blocks: vec![],
                thinking: None,
                thinking_signature: None,
            },
            usage: None,
            at: 20,
            model: None,
            model_provider: None,
            model_generation: None,
        }
    }

    fn abandon_store() -> (std::sync::Arc<dyn SessionEventStore>, SessionId) {
        let store: std::sync::Arc<dyn SessionEventStore> =
            std::sync::Arc::new(crate::session::store::SqliteEventStore::new({
                let conn = rusqlite::Connection::open_in_memory().expect("sqlite");
                crate::session::store::migrate_add_session_events(&conn).expect("migrate");
                conn
            }));
        let sid: SessionId = crate::routing::session_key::SessionKey::ephemeral(format!(
            "abandon-{}",
            uuid::Uuid::new_v4()
        ));
        (store, sid)
    }

    async fn seed(
        store: &std::sync::Arc<dyn SessionEventStore>,
        sid: &SessionId,
        evs: &[SessionEvent],
    ) {
        for (i, ev) in evs.iter().enumerate() {
            store
                .append(sid, (i + 1) as EventSeq, ev, 10 * (i as i64 + 1))
                .await
                .expect("append");
        }
    }

    /// The hand-back writes BOTH halves: the dangling call is answered and the
    /// run marker is closed. RED with either half removed — an owner that
    /// re-dispatches a step whose log still says a run is open re-classifies
    /// `Interrupted` on every later boot, and one that replays an unanswered
    /// `tool_use` shows the model a call that silently never happened.
    #[tokio::test]
    async fn handing_a_session_back_answers_the_call_and_closes_the_run() {
        let (store, sid) = abandon_store();
        seed(
            &store,
            &sid,
            &[
                run_started(10),
                assistant("halfway through"),
                tool_requested("c1"),
            ],
        )
        .await;

        let report = repair_and_close_abandoned(store.as_ref(), &sid)
            .await
            .expect("legal log");
        assert_eq!(report.appended, 1, "the one dangling call is answered");
        assert_eq!(
            report.closed_run_id.as_deref(),
            Some("run-10"),
            "the closer names the run that was actually open, not a minted id"
        );
        assert_eq!(report.progress.tool_calls_dispatched, 1);
        assert_eq!(report.progress.tool_calls_answered, 0);
        assert_eq!(report.last_assistant.as_deref(), Some("halfway through"));

        let events = store.load_all_events(&sid).await.expect("load");
        assert!(
            matches!(events[3].event, SessionEvent::ToolError { .. }),
            "the repair lands INSIDE the run it answers for, before the closer"
        );
        assert!(
            matches!(
                &events[4].event,
                SessionEvent::RunFinished { outcome, .. } if *outcome == RunOutcome::Abandoned
            ),
            "the marker is closed as Abandoned, not Cancelled — nobody cut this run"
        );
    }

    /// Idempotent over a re-read log: the second hand-back has no dangling call
    /// to answer and no open run to close. Without this the boot scan would
    /// append one closer per boot forever.
    #[tokio::test]
    async fn a_second_hand_back_over_the_same_session_writes_nothing() {
        let (store, sid) = abandon_store();
        seed(&store, &sid, &[run_started(10), tool_requested("c1")]).await;

        repair_and_close_abandoned(store.as_ref(), &sid)
            .await
            .expect("first");
        let before = store.load_all_events(&sid).await.expect("load").len();

        let second = repair_and_close_abandoned(store.as_ref(), &sid)
            .await
            .expect("second");
        assert_eq!(second.appended, 0);
        assert_eq!(second.closed_run_id, None);
        assert_eq!(
            store.load_all_events(&sid).await.expect("load").len(),
            before,
            "nothing at all was appended the second time"
        );
    }

    /// A run that ran to a clean finish is not touched: no dangling call to
    /// answer, no open marker to close. The hand-back arm reaches sessions the
    /// scan already called `Interrupted`, but the on-demand face can reach any
    /// session, and a closer appended to a finished run would be the
    /// `FinishWithoutStart` this round exists to stop producing.
    #[tokio::test]
    async fn a_cleanly_finished_run_is_left_exactly_as_it_is() {
        let (store, sid) = abandon_store();
        seed(
            &store,
            &sid,
            &[
                run_started(10),
                tool_requested("c1"),
                tool_result("c1"),
                SessionEvent::RunFinished {
                    run_id: "run-10".to_string(),
                    outcome: RunOutcome::Completed,
                    at: 40,
                },
            ],
        )
        .await;

        let report = repair_and_close_abandoned(store.as_ref(), &sid)
            .await
            .expect("legal log");
        assert_eq!(report.appended, 0);
        assert_eq!(report.closed_run_id, None);
        assert_eq!(
            store.load_all_events(&sid).await.expect("load").len(),
            4,
            "nothing was appended to a session that finished properly"
        );
    }
}
